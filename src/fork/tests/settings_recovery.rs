use eframe::App as _;

use crate::ui::app::{AppSettings, ConnectionProfile, WeeChatApp};

use super::ui::MemoryStorage;

fn profile() -> ConnectionProfile {
    ConnectionProfile {
        label: "Saved relay".into(),
        host: "relay.example.org".into(),
        port: "9443".into(),
        auto_connect: false,
        save_password: true,
        ..Default::default()
    }
}

fn stored_profile() -> MemoryStorage {
    let mut storage = MemoryStorage::default();
    let settings = AppSettings {
        connections: vec![profile()],
        ..Default::default()
    };
    eframe::set_value(&mut storage, eframe::APP_KEY, &settings);
    storage
}

#[test]
fn malformed_legacy_marker_drops_only_that_entry_and_keeps_profiles_after_save() {
    let mut storage = stored_profile();
    let with_legacy = storage.0.as_ref().unwrap().replacen(
        "fork:(read_markers:{},last_chat_buffer_name:None,legacy_imported:false),",
        r#"read_markers:{"relay/valid":(line_id:"42",timestamp_nanos:123),"relay/broken":(line_id:"99",timestamp_nanos:"invalid")},"#,
        1,
    );
    assert!(
        with_legacy.contains("relay/broken"),
        "fixture must inject the invalid legacy marker"
    );
    storage.0 = Some(with_legacy);
    let mut app = super::ui::load(&storage);
    app.save(&mut storage);
    let saved = super::ui::load(&storage);
    assert!(
        saved.profiles == [profile()],
        "saved relay profile was lost"
    );
    assert_eq!(saved.fork.session.read_markers.len(), 1);
    assert_eq!(saved.fork.session.read_markers["relay/valid"].line_id, "42");
}

#[test]
fn unreadable_upstream_settings_survive_frames_and_explicit_save() {
    let mut storage = stored_profile();
    let raw = storage
        .0
        .as_ref()
        .unwrap()
        .replacen("font_size:", "font_size:invalid,", 1);
    // Keep the injected value syntactically valid RON, with a type mismatch.
    let raw = raw.replace(
        "font_size:invalid,",
        "font_size:\"invalid\",unused_font_size:",
    );
    assert!(raw.contains("font_size:\"invalid\""));
    storage.0 = Some(raw.clone());
    let ctx = egui::Context::default();
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let settings_file = dir.path().join("app.ron");
    let original_file = ron::to_string(&std::collections::HashMap::from([(
        eframe::APP_KEY,
        raw.as_str(),
    )]))
    .unwrap();
    std::fs::write(&settings_file, &original_file).unwrap();
    crate::fork::session::set_test_settings_dir(&ctx, dir.path().to_path_buf());
    let mut cc = eframe::CreationContext::_new_kittest(ctx.clone());
    cc.storage = Some(&storage);
    let mut app = WeeChatApp::new(&cc);
    app.update_check = false;
    let mut frame = eframe::Frame::_new_kittest();
    for _ in 0..4 {
        ctx.run_ui(Default::default(), |ui| app.ui(ui, &mut frame))
            .drop_without_applying_deltas();
        assert_eq!(storage.0.as_deref(), Some(raw.as_str()));
        app.save(&mut storage);
    }
    app.save(&mut storage);
    assert!(
        storage.0.as_deref() == Some(raw.as_str()),
        "the original app value changed on save"
    );
    assert_eq!(
        std::fs::read_to_string(&settings_file).unwrap(),
        original_file
    );
    let backups: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path != &settings_file)
        .collect();
    assert_eq!(backups.len(), 1);
    let backup = &backups[0];
    assert!(backup
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("app.ron.unreadable-"));
    assert_eq!(std::fs::read_to_string(backup).unwrap(), raw);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            backup.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn legacy_window_size_and_app_recovery_can_share_storage() {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let path = dir.path().join("app.ron");
    let healthy = stored_profile().0.unwrap();

    for raw in [r#"(font_size:"invalid")"#.to_owned(), healthy.clone()] {
        let mut storage = WindowAndApp(std::collections::HashMap::from([
            (eframe::APP_KEY.to_owned(), raw.clone()),
            (
                "window".to_owned(),
                "(inner_size_points:Some((x:1180.0,y:840.0)))".to_owned(),
            ),
        ]));
        let original_file = ron::to_string(&storage.0).unwrap();
        std::fs::write(&path, &original_file).unwrap();
        let size = crate::fork::ui::window_size::legacy_size(&path);
        assert_eq!(size, Some([1180.0, 840.0]));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original_file);

        let ctx = egui::Context::default();
        crate::fork::session::set_test_settings_dir(&ctx, dir.path().to_path_buf());
        let mut cc = eframe::CreationContext::_new_kittest(ctx);
        cc.storage = Some(&storage);
        let mut app = WeeChatApp::new(&cc);
        app.font_size = 26.0;
        app.save(&mut storage);
        if raw == healthy {
            let saved: AppSettings = eframe::get_value(&storage, eframe::APP_KEY).unwrap();
            assert!(saved.connections == [profile()]);
            assert_eq!(saved.font_size, 26.0);
        } else {
            assert_eq!(storage.0[eframe::APP_KEY], raw);
        }
        assert_eq!(
            storage.0["window"],
            "(inner_size_points:Some((x:1180.0,y:840.0)))"
        );
    }
}

struct WindowAndApp(std::collections::HashMap<String, String>);

impl eframe::Storage for WindowAndApp {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.to_owned(), value);
    }

    fn remove_string(&mut self, key: &str) {
        self.0.remove(key);
    }

    fn flush(&mut self) {}
}
