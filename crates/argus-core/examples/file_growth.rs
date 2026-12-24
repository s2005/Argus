//! Bounded diagnostic for the directory watcher, using only metadata.
//! cargo run -p argus-core --example file_growth -- <folder> <max-size-MiB> <growth-MiB-per-minute> [seconds]

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use argus_core::file_growth::{FolderMonitor, Limits, Update};
    use std::{
        path::PathBuf,
        time::{Duration, Instant},
    };

    fn show(update: Update, budget: &mut usize, incomplete: &mut bool, suppressed: &mut usize) {
        if update.incomplete != *incomplete && *budget > 0 {
            eprintln!("Watch coverage incomplete: {}", update.incomplete);
            *budget -= 1;
        }
        *incomplete = update.incomplete;
        *suppressed = suppressed.saturating_add(update.alerts_dropped);
        if update.notifications_lost && *budget > 0 {
            eprintln!("Directory notification buffer lost; rescan needed");
            *budget -= 1;
        }
        for alert in update.alerts {
            if *budget == 0 {
                *suppressed = suppressed.saturating_add(1);
                continue;
            }
            *budget -= 1;
            println!(
                "{} — size {} B, growth {} B; size alert {}, growth alert {}",
                alert.path.display(),
                alert.observation.size_bytes,
                alert.observation.growth_bytes,
                alert.observation.size_alert,
                alert.observation.growth_alert
            );
        }
    }

    let mut args = std::env::args_os().skip(1);
    let root = PathBuf::from(args.next().ok_or("expected folder")?);
    let mib = |argument: Option<std::ffi::OsString>| -> Result<u64, Box<dyn std::error::Error>> {
        let n: u64 = argument
            .ok_or("expected threshold in MiB")?
            .to_str()
            .ok_or("invalid threshold")?
            .parse()?;
        n.checked_mul(1024 * 1024)
            .ok_or("threshold too large".into())
    };
    let limits = Limits {
        max_size_bytes: mib(args.next())?,
        max_growth_bytes: mib(args.next())?,
    };
    let seconds: u64 = match args.next() {
        Some(s) => s.to_str().ok_or("invalid duration")?.parse()?,
        None => 60,
    };
    if !(1..=600).contains(&seconds) || args.next().is_some() {
        return Err("duration must be 1–600 seconds".into());
    }
    let (mut monitor, initial) = FolderMonitor::open(&root, limits)?;
    let mut budget = 256;
    let mut incomplete = false;
    let mut suppressed = 0;
    show(initial, &mut budget, &mut incomplete, &mut suppressed);
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        let update = monitor.poll(Duration::from_millis(250))?;
        show(update, &mut budget, &mut incomplete, &mut suppressed);
    }
    println!("Suppressed alerts: {suppressed}; incomplete coverage: {incomplete}");
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Live directory notifications require Windows.");
}
