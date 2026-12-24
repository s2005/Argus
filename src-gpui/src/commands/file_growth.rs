//! Host adapter for opt-in file-size monitoring. File discovery and polling
//! happen in the app worker, never on a GUI or sampling thread.

use argus_app::file_growth::{Config, Report, RootReport, RootStatus};
use argus_core::{os_message, tr};

use crate::native_runtime::Host;
use crate::settings::SettingsView;

pub fn set_file_growth_config(app: &Host, config: Config) -> Result<SettingsView, String> {
    config
        .limits()
        .map_err(|_| tr!("settings.fileGrowth.invalid"))?;
    #[cfg(windows)]
    {
        let service = app
            .app()
            .file_growth
            .as_ref()
            .ok_or_else(|| tr!("settings.fileGrowth.unavailable"))?;
        // Persist first, so a save failure never secretly starts a monitor.
        app.settings()
            .update(|settings| settings.file_growth = config.clone())
            .map_err(|error| os_message::io_error(&error))?;
        service
            .configure(config)
            .map_err(|_| tr!("settings.fileGrowth.invalid"))?;
        Ok(super::settings::settings_view(app))
    }
    #[cfg(not(windows))]
    {
        let _ = (app, config);
        Err(tr!("settings.fileGrowth.unavailable"))
    }
}

pub fn file_growth_status(app: &Host) -> Report {
    let configured = app.settings().get().file_growth;
    #[cfg(windows)]
    if let Some(service) = &app.app().file_growth {
        let report = service.report();
        if report.enabled == configured.enabled {
            return report;
        }
    }
    // An invalid saved configuration or a failed worker startup is not a
    // successfully running monitor. Preserve visibility of the affected roots.
    Report {
        enabled: configured.enabled,
        roots: configured
            .folders
            .iter()
            .map(|path| RootReport {
                path: path.to_string_lossy().into_owned(),
                status: if configured.enabled {
                    RootStatus::Unavailable
                } else {
                    RootStatus::Disabled
                },
                error_code: None,
            })
            .collect(),
        ..Report::default()
    }
}

pub fn clear_file_growth_alerts(app: &Host) -> Result<Report, String> {
    #[cfg(windows)]
    if let Some(service) = &app.app().file_growth {
        service.clear_alerts();
        return Ok(service.report());
    }
    let _ = app;
    Err(tr!("settings.fileGrowth.unavailable"))
}
