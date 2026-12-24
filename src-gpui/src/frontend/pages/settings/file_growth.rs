//! Opt-in folder selection, bounded alerts and live watcher status.
use super::super::section_rail::SectionCard;
use super::*;
use crate::app_command::{AppCommand, RequestMeta};
use crate::frontend::backend::settings_edit::Held;
use crate::frontend::widgets::ButtonExt;
use crate::platform::file_picker::Pick;
use argus_app::file_growth::{Config, MAX_FOLDERS, RootStatus};
use std::path::PathBuf;

const LIMITS: [u64; 14] = [
    0, 1, 5, 10, 20, 50, 100, 250, 500, 1024, 2048, 4096, 8192, 16384,
];

fn threshold_choices(value: u64) -> Vec<u64> {
    let mut choices = LIMITS.to_vec();
    if !choices.contains(&value) {
        choices.push(value);
        choices.sort_unstable();
    }
    choices
}

fn status_key(status: RootStatus) -> &'static str {
    match status {
        RootStatus::Disabled => "settings.fileGrowth.statusDisabled",
        RootStatus::Starting => "settings.fileGrowth.statusStarting",
        RootStatus::Watching => "settings.fileGrowth.statusWatching",
        RootStatus::Incomplete => "settings.fileGrowth.statusIncomplete",
        RootStatus::Unavailable => "settings.fileGrowth.statusUnavailable",
    }
}

impl Desktop {
    // Build the next config from the held settings as its queued edit is sent,
    // so a quickly selected second folder does not undo the first.
    fn edit_file_growth(
        &mut self,
        change: impl FnOnce(&mut Config) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_settings(
            Box::new(move |settings| {
                let mut config = settings.file_growth.clone();
                change(&mut config);
                if config == settings.file_growth {
                    Err(Held::Same)
                } else {
                    Ok(AppCommand::SetFileGrowthConfig(config))
                }
            }),
            window,
            cx,
        );
    }

    fn pick_growth_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.options.fixture.is_some() {
            return;
        }
        let dialog = rfd::FileDialog::new().set_title(label("settings.fileGrowth.addFolder"));
        let Some(picker) =
            self.start_picker(window, cx, "file-growth-add-folder", dialog, Pick::Folder)
        else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = picker.choose().await else {
                return;
            };
            drop(picker);
            let _ = this.update_in(cx, |this, window, cx| {
                this.edit_file_growth(
                    move |config| {
                        if config.folders.len() < MAX_FOLDERS && !config.folders.contains(&path) {
                            config.folders.push(path);
                        }
                    },
                    window,
                    cx,
                );
            });
        })
        .detach();
    }

    fn growth_threshold(&self, growth: bool, cx: &mut Context<Self>) -> SectionCard {
        let config = &self.held.settings.file_growth;
        let current = if growth {
            config.max_growth_mib
        } else {
            config.max_size_mib
        };
        let choices = threshold_choices(current);
        let selected = choices.iter().position(|v| *v == current);
        let key = if growth {
            "settings.fileGrowth.growthLimit"
        } else {
            "settings.fileGrowth.sizeLimit"
        };
        let id = if growth {
            "file-growth-rate"
        } else {
            "file-growth-size"
        };
        let select = self.select(
            id,
            label(key),
            choices
                .iter()
                .map(|value| {
                    if *value == 0 {
                        label("settings.fileGrowth.limitOff")
                    } else {
                        format!("{value} MiB")
                    }
                })
                .collect(),
            selected,
            false,
            move |this, index, window, cx| {
                let value = choices[index];
                this.edit_file_growth(
                    move |config| {
                        if growth {
                            config.max_growth_mib = value;
                        } else {
                            config.max_size_mib = value;
                        }
                        if config.max_size_mib == 0 && config.max_growth_mib == 0 {
                            config.enabled = false;
                        }
                    },
                    window,
                    cx,
                );
            },
            cx,
        );
        let title = label(key);
        SectionCard::new(
            self.setting(
                id,
                self.glyph("HistoryIcon"),
                title.clone(),
                None,
                None,
                vec![select],
            ),
            [title],
        )
    }

    pub(super) fn file_growth_cards(
        &mut self,
        cards: &mut Vec<SectionCard>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let config = self.held.settings.file_growth.clone();
        let report = self
            .held
            .file_growth
            .get()
            .filter(|report| report.enabled == config.enabled)
            .cloned();
        let p = self.nav.palette;
        let title = label("settings.fileGrowth.title");
        let desc = label("settings.fileGrowth.desc");
        let can_enable =
            !config.folders.is_empty() && (config.max_size_mib != 0 || config.max_growth_mib != 0);
        let switch = self.toggle(
            "fileGrowth",
            title.clone(),
            config.enabled,
            !config.enabled && !can_enable,
            |this, enabled, window, cx| {
                this.edit_file_growth(move |config| config.enabled = enabled, window, cx)
            },
            window,
            cx,
        );
        cards.push(SectionCard::new(
            self.setting(
                "fileGrowth",
                self.glyph("HistoryIcon"),
                title.clone(),
                Some(desc.clone().into_any_element()),
                None,
                vec![switch],
            ),
            [title, desc],
        ));

        let mut folders = div().flex().flex_col().gap(px(8.));
        if config.folders.is_empty() {
            folders = folders.child(
                div()
                    .text_color(p.muted)
                    .child(label("settings.fileGrowth.noFolders")),
            );
        }
        for (index, path) in config.folders.iter().enumerate() {
            let remove_path: PathBuf = path.clone();
            let display = path.to_string_lossy().into_owned();
            let root = report
                .as_ref()
                .and_then(|report| report.roots.iter().find(|root| root.path == display));
            let status = if !config.enabled {
                RootStatus::Disabled
            } else {
                root.map_or(RootStatus::Starting, |root| root.status)
            };
            let remove = self
                .btn_small(
                    format!("file-growth-remove-{index}"),
                    label("settings.fileGrowth.remove"),
                    None,
                    Tone::Plain,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    let path = remove_path.clone();
                    this.edit_file_growth(
                        move |config| {
                            config.folders.retain(|candidate| candidate != &path);
                            if config.folders.is_empty() {
                                config.enabled = false;
                            }
                        },
                        window,
                        cx,
                    );
                }));
            folders = folders.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(display))
                    .child(
                        div()
                            .text_color(
                                if matches!(
                                    status,
                                    RootStatus::Unavailable | RootStatus::Incomplete
                                ) {
                                    p.danger
                                } else {
                                    p.muted
                                },
                            )
                            .child(label(status_key(status))),
                    )
                    .child(remove),
            );
        }
        let add = self
            .btn(
                "file-growth-add-folder",
                label("settings.fileGrowth.addFolder"),
                None,
                Tone::Plain,
            )
            .inert(config.folders.len() >= MAX_FOLDERS)
            .on_click(cx.listener(|this, _, window, cx| this.pick_growth_folder(window, cx)))
            .into_any_element();
        let folder_title = label("settings.fileGrowth.folders");
        cards.push(SectionCard::new(
            self.setting_card(
                "fileGrowthFolders",
                self.glyph("HistoryIcon"),
                folder_title.clone(),
                None,
                None,
                vec![add],
                Some(folders.into_any_element()),
            ),
            [folder_title],
        ));
        cards.push(self.growth_threshold(false, cx));
        cards.push(self.growth_threshold(true, cx));

        let mut alerts = div().flex().flex_col().gap(px(10.));
        let some_alerts = report
            .as_ref()
            .is_some_and(|report| !report.alerts.is_empty());
        if let Some(report) = &report {
            if report.notifications_lost != 0 || report.alerts_dropped != 0 {
                alerts = alerts.child(
                    div()
                        .text_color(p.danger)
                        .child(label("settings.fileGrowth.coverageWarning")),
                );
            }
            for alert in report.alerts.iter().rev() {
                let path = alert.path.clone();
                let open_path = path.clone();
                let lockers_path = path.clone();
                let reveal = self
                    .btn_small(
                        format!("file-growth-open-{}", alert.sequence),
                        label("settings.fileGrowth.openFolder"),
                        None,
                        Tone::Plain,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request(
                            AppCommand::RevealInExplorer {
                                path: open_path.clone(),
                            },
                            None,
                            RequestMeta::default(),
                            window,
                            cx,
                        );
                    }));
                let lockers = self
                    .btn_small(
                        format!("file-growth-lockers-{}", alert.sequence),
                        label("settings.fileGrowth.findLockers"),
                        None,
                        Tone::Plain,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.accept_file_paths(vec![lockers_path.clone()], window, cx)
                    }));
                let status = match (alert.size_alert, alert.growth_alert) {
                    (true, true) => "settings.fileGrowth.bothExceeded",
                    (true, false) => "settings.fileGrowth.sizeExceeded",
                    _ => "settings.fileGrowth.growthExceeded",
                };
                alerts = alerts.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(div().text_color(p.danger).child(label(status)))
                        .child(div().child(path))
                        .child(div().text_color(p.muted).child(tr!(
                            "settings.fileGrowth.alertValues",
                            size = alert.size_bytes.div_ceil(1024 * 1024),
                            growth = alert.growth_bytes.div_ceil(1024 * 1024),
                            time =
                                super::short_time(alert.observed_at_ms.min(i64::MAX as u64) as i64)
                        )))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(8.))
                                .child(reveal)
                                .child(lockers),
                        ),
                );
            }
        }
        if !some_alerts {
            alerts = alerts.child(
                div()
                    .text_color(p.muted)
                    .child(label("settings.fileGrowth.noAlerts")),
            );
        }
        let clear = self
            .btn(
                "file-growth-clear",
                label("settings.fileGrowth.clearAlerts"),
                None,
                Tone::Plain,
            )
            .inert(!some_alerts)
            .on_click(cx.listener(|this, _, window, cx| {
                this.request(
                    AppCommand::ClearFileGrowthAlerts,
                    None,
                    RequestMeta::default(),
                    window,
                    cx,
                )
            }))
            .into_any_element();
        let title = label("settings.fileGrowth.alerts");
        let desc = label("settings.fileGrowth.lockersHint");
        cards.push(SectionCard::new(
            self.setting_card(
                "fileGrowthAlerts",
                self.glyph("HistoryIcon"),
                title.clone(),
                Some(desc.clone().into_any_element()),
                None,
                vec![clear],
                Some(alerts.into_any_element()),
            ),
            [title, desc],
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::{status_key, threshold_choices};
    use argus_app::file_growth::RootStatus;

    #[test]
    fn threshold_choices_keep_custom_saved_values() {
        let values = threshold_choices(123);
        assert!(values.contains(&123));
        assert!(values.contains(&0));
        assert!(values.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn incomplete_coverage_is_not_reported_as_watching() {
        assert_ne!(
            status_key(RootStatus::Incomplete),
            status_key(RootStatus::Watching)
        );
        assert_ne!(
            status_key(RootStatus::Unavailable),
            status_key(RootStatus::Watching)
        );
    }
}
