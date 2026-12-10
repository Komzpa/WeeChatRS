use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use crate::ui::app::AppSettings;

#[derive(Default)]
pub(crate) struct SettingsRecovery {
    notice: Option<String>,
    dismissed: bool,
}

pub(crate) fn read_settings(
    cc: &eframe::CreationContext<'_>,
    storage: &dyn eframe::Storage,
    recovery: &mut SettingsRecovery,
) -> AppSettings {
    let Some(raw) = storage.get_string(eframe::APP_KEY) else {
        return AppSettings::default();
    };
    if let Ok(settings) = ron::from_str(&raw) {
        return settings;
    }

    let backup = settings_dir(cc)
        .ok_or_else(|| io::Error::other("Settings directory is unavailable"))
        .and_then(|dir| {
            let timestamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.9fZ");
            write_backup(&dir, &timestamp.to_string(), &raw)
        });
    let backup_status = match backup {
        Ok(path) => format!("Backup: {}", path.display()),
        Err(error) => format!("Could not write a backup: {error}"),
    };
    log::warn!("Could not read stored app settings. Saving is disabled. {backup_status}");
    *recovery = SettingsRecovery {
        notice: Some(format!("Settings could not be read. Settings will not be saved this session.\n\n{backup_status}")),
        dismissed: false,
    };
    AppSettings::default()
}

fn settings_dir(cc: &eframe::CreationContext<'_>) -> Option<PathBuf> {
    #[cfg(test)]
    {
        return cc
            .egui_ctx
            .data(|data| data.get_temp(egui::Id::unique("test-settings-dir")));
    }
    #[cfg(not(test))]
    {
        let _ = cc;
        eframe::storage_dir(&crate::app_id())
    }
}

#[cfg(test)]
pub(crate) fn set_test_settings_dir(ctx: &egui::Context, dir: PathBuf) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique("test-settings-dir"), dir));
}

fn write_backup(dir: &Path, timestamp: &str, raw: &str) -> io::Result<PathBuf> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    for suffix in 0..=u32::MAX {
        let path = dir.join(format!("app.ron.unreadable-{timestamp}-{suffix}"));
        match options.open(&path) {
            Ok(mut file) => {
                if let Err(error) = file
                    .write_all(raw.as_bytes())
                    .and_then(|()| file.sync_all())
                {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(error);
                }
                return Ok(path);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Backup names are exhausted",
    ))
}

impl SettingsRecovery {
    pub(crate) fn saving_disabled(&self) -> bool {
        self.notice.is_some()
    }

    pub(crate) fn show(&mut self, ctx: &egui::Context) {
        let Some(notice) = self.notice.as_ref().filter(|_| !self.dismissed) else {
            return;
        };
        egui::Window::new("Settings could not be read")
            .id(egui::Id::unique("settings-recovery-notice"))
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .order(egui::Order::Foreground)
            .default_width(400.0)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.add(egui::Label::new(notice).selectable(true).wrap());
                if ui.button("Dismiss").clicked() {
                    self.dismissed = true;
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backup_collision_preserves_both_raw_values() {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let first = write_backup(dir.path(), "20261210T000000Z", "first").unwrap();
        let second = write_backup(dir.path(), "20261210T000000Z", "second").unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read_to_string(first).unwrap(), "first");
        assert_eq!(fs::read_to_string(second).unwrap(), "second");
    }
}
