//! Decode the bounded FILE_NOTIFY_INFORMATION buffer without aligned casts.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
    Modified,
    RenamedFrom,
    RenamedTo,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    pub kind: ChangeKind,
    pub relative_name: Vec<u16>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidChanges;

pub fn decode_changes(mut bytes: &[u8]) -> Result<Vec<Change>, InvalidChanges> {
    let mut changes = Vec::new();
    loop {
        let word = |offset: usize| -> Result<u32, InvalidChanges> {
            let raw = bytes.get(offset..offset + 4).ok_or(InvalidChanges)?;
            Ok(u32::from_le_bytes(
                raw.try_into().map_err(|_| InvalidChanges)?,
            ))
        };
        let next = word(0)? as usize;
        let kind = match word(4)? {
            1 => ChangeKind::Added,
            2 => ChangeKind::Removed,
            3 => ChangeKind::Modified,
            4 => ChangeKind::RenamedFrom,
            5 => ChangeKind::RenamedTo,
            _ => return Err(InvalidChanges),
        };
        let len = word(8)? as usize;
        let end = 12usize.checked_add(len).ok_or(InvalidChanges)?;
        if len == 0 || !len.is_multiple_of(2) || end > bytes.len() {
            return Err(InvalidChanges);
        }
        if next != 0 && (next < end || !next.is_multiple_of(4) || next >= bytes.len()) {
            return Err(InvalidChanges);
        }
        let relative_name = bytes[12..end]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect::<Vec<_>>();
        if relative_name.contains(&0) {
            return Err(InvalidChanges);
        }
        changes.push(Change {
            kind,
            relative_name,
        });
        if next == 0 {
            return Ok(changes);
        }
        bytes = &bytes[next..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(action: u32, name: &str, last: bool) -> Vec<u8> {
        let encoded: Vec<_> = name.encode_utf16().collect();
        let raw_len = 12 + encoded.len() * 2;
        let len = raw_len.next_multiple_of(4);
        let mut bytes = vec![0; len];
        bytes[..4].copy_from_slice(&(if last { 0 } else { len as u32 }).to_le_bytes());
        bytes[4..8].copy_from_slice(&action.to_le_bytes());
        bytes[8..12].copy_from_slice(&((encoded.len() * 2) as u32).to_le_bytes());
        for (i, code_unit) in encoded.iter().enumerate() {
            bytes[12 + i * 2..14 + i * 2].copy_from_slice(&code_unit.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn decodes_multiple_events_in_order_and_preserves_unicode() {
        let mut bytes = record(1, "ćwiczenia\\ошибка.log", false);
        bytes.extend(record(3, "ćwiczenia\\ошибка.log", false));
        bytes.extend(record(4, "old.log", false));
        bytes.extend(record(5, "new.log", true));
        let events = decode_changes(&bytes).unwrap();
        assert_eq!(
            events.iter().map(|event| event.kind).collect::<Vec<_>>(),
            vec![
                ChangeKind::Added,
                ChangeKind::Modified,
                ChangeKind::RenamedFrom,
                ChangeKind::RenamedTo
            ]
        );
        assert_eq!(
            String::from_utf16(&events[0].relative_name).unwrap(),
            "ćwiczenia\\ошибка.log"
        );
    }

    #[test]
    fn empty_buffer_requires_rescan() {
        assert!(decode_changes(&[]).is_err());
    }

    #[test]
    fn rejects_invalid_lengths_offsets_and_actions() {
        for (range, value) in [
            (0..4, 4),
            (0..4, 99999),
            (4..8, 99),
            (8..12, 3),
            (8..12, u32::MAX),
        ] {
            let mut bytes = record(1, "file.log", false);
            bytes.extend(record(2, "file.log", true));
            bytes[range].copy_from_slice(&value.to_le_bytes());
            assert!(decode_changes(&bytes).is_err());
        }
        assert!(decode_changes(&record(1, "file.log", false)).is_err());
        assert!(decode_changes(&record(1, "file.log", true)[..11]).is_err());
    }
}
