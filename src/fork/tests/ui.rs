use std::sync::{atomic::{AtomicU64, Ordering}, Arc, Mutex};

use serde_json::json;

use crate::fork::{matrix::upload::{RelayBatch, RelaySession}, session::SavedReadMarker};
use crate::relay::backend::BackendClient;
use crate::ui::app::{AppSettings, BackendType, ConnectionHandle, WeeChatApp};

use super::fixtures::*;

#[derive(Default)]
pub(crate) struct MemoryStorage(pub(crate) Option<String>);

impl eframe::Storage for MemoryStorage {
    fn get_string(&self, key: &str) -> Option<String> {
        assert_eq!(key, eframe::APP_KEY);
        self.0.clone()
    }

    fn set_string(&mut self, key: &str, value: String) {
        assert_eq!(key, eframe::APP_KEY);
        self.0 = Some(value);
    }

    fn remove_string(&mut self, key: &str) {
        assert_eq!(key, eframe::APP_KEY);
        self.0 = None;
    }

    fn flush(&mut self) {}
}

// Required fields shared by pristine upstream and the old fork. Synthetic RON
// fixtures go through eframe's storage reader, just as settings on disk do.
pub(crate) const SETTINGS_FIELDS: &str = r#"
    show_filtered_lines: true, colored_nicks: true,
    theme: (name: "Fixture", ansi: [], background: None, foreground: None),
    font_size: 19.0, show_timestamps: true, show_buffers: true,
    show_nicklist: false, auto_reconnect: false, show_titlebar: false,
    show_server_headers: true, show_inline_images: false, show_link_previews: false,
    opacity: 1.0, update_check: false,
"#;

const LEGACY_FIELDS: &str = r#"
    use_monospace: false,
    read_markers: {"relay/matrix.home.room": (line_id: "42", timestamp_nanos: 123)},
    last_chat_buffer_name: Some("relay/matrix.home.room"),
    cleared_buffer_names: ["relay/matrix.home.room"],
"#;

pub(crate) fn load(storage: &MemoryStorage) -> WeeChatApp {
    let mut context = eframe::CreationContext::_new_kittest(egui::Context::default());
    context.storage = Some(storage);
    WeeChatApp::new(&context)
}

#[test]
fn app_settings_import_legacy_fork_fields_and_round_trip_through_eframe() {
    let upstream = MemoryStorage(Some(format!("({SETTINGS_FIELDS})")));
    let upstream_app = load(&upstream);
    assert_eq!(upstream_app.font_size, 19.0);
    assert!(upstream_app.fork.session.legacy_imported);
    assert!(upstream_app.fork.session.read_markers.is_empty());
    assert!(upstream_app.fork.session.last_chat_buffer_name.is_none());

    let mut old = MemoryStorage(Some(format!("({SETTINGS_FIELDS}{LEGACY_FIELDS})")));
    let mut app = load(&old);
    assert_eq!(app.font_size, 19.0);
    let imported = app.fork.session.clone();
    assert!(imported.legacy_imported);
    assert_eq!(imported.last_chat_buffer_name.as_deref(), Some("relay/matrix.home.room"));
    assert_eq!(
        imported.read_markers["relay/matrix.home.room"],
        SavedReadMarker { line_id: "42".into(), timestamp_nanos: 123, event_id: None, fingerprint: None, occurrence: None, seen_day: Some(crate::fork::session::today()) }
    );
    assert!(app.cleared_buffer_ids.is_empty());

    eframe::App::save(&mut app, &mut old);
    let saved_ron = old.0.as_deref().unwrap();
    for field in ["read_markers:", "last_chat_buffer_name:"] {
        let written = saved_ron.match_indices(field).filter(|&(index, _)| {
            saved_ron[..index].trim_end().ends_with(['(', ','])
        }).count();
        assert_eq!(written, 1, "{field} should appear only inside fork");
    }
    assert!(!saved_ron.contains("cleared_buffer_names:"));
    let saved: AppSettings = eframe::get_value(&old, eframe::APP_KEY).unwrap();
    assert_eq!(saved.fork, imported);
    assert_eq!(load(&old).fork.session, imported);

    let stale_fields = r#"read_markers: {"relay/stale": (line_id: "99", timestamp_nanos: 456)},
                         last_chat_buffer_name: Some("relay/stale"),"#;
    let reintroduced = MemoryStorage(Some(format!(
        "({stale_fields}{}", saved_ron.strip_prefix('(').unwrap()
    )));
    assert_eq!(load(&reintroduced).fork.session, imported);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    Snapshot(String, usize, String),
    Send(String, String),
    Complete(String, String, usize),
    Selection(String, usize),
    MarkRead(String),
}

type Batches = Arc<Mutex<Vec<RelayBatch>>>;

struct Capture(Arc<Mutex<Vec<Request>>>, bool, Option<(Batches, Arc<AtomicU64>)>, RelaySession);

// A relay client in the normal connection slot with no transport or background task.
impl BackendClient for Capture {
    fn connect(&mut self) {}
    fn disconnect(&mut self) {}
    fn send_message(&self, buffer_id: &str, text: &str) {
        self.0
            .lock()
            .unwrap()
            .push(Request::Send(buffer_id.into(), text.into()));
    }
    fn matrix_input_session(&self) -> Option<u64> {
        self.2.as_ref().map_or_else(|| self.3.current(true).or(Some(1)), |(_, session)| Some(session.load(Ordering::Relaxed)))
    }
    fn relay_event_session(&self) -> Option<&RelaySession> { Some(&self.3) }
    fn queue_matrix_input(&self, batch: RelayBatch) -> bool {
        if let Some((batches, _)) = &self.2 {
            batches.lock().unwrap().push(batch);
        } else {
            if let Some(ack) = &batch.ack {
                ack.resolve(Ok(()));
            }
            for command in batch.commands {
                self.send_message(&batch.buffer_id.to_string(), &command);
            }
            let _ = batch.sent.send(Ok(()));
        }
        true
    }
    fn fetch_lines(&self, id: &str, count: usize) {
        if self.1 {
            self.0.lock().unwrap().push(Request::Selection(id.into(), count));
        }
    }
    fn fetch_tagged_lines(&self, buffer_id: &str, count: usize, tag: &str) {
        self.0.lock().unwrap().push(Request::Snapshot(buffer_id.into(), count, tag.into()));
    }
    fn fetch_nicks(&self, _: &str) {}
    fn mark_read(&self, id: &str) {
        if self.1 {
            self.0.lock().unwrap().push(Request::MarkRead(id.into()));
        }
    }
    fn is_connected(&self) -> bool {
        true
    }
    fn supports_completion(&self) -> bool {
        true
    }
    fn complete(&self, buffer_id: &str, text: &str, position: usize, _: &str) {
        self.0
            .lock()
            .unwrap()
            .push(Request::Complete(buffer_id.into(), text.into(), position));
    }
}

pub(crate) fn capture_relay(app: WeeChatApp) -> (WeeChatApp, Arc<Mutex<Vec<Request>>>) {
    install_capture(app, false, None)
}

pub(crate) fn capture_relay_details(app: WeeChatApp) -> (WeeChatApp, Arc<Mutex<Vec<Request>>>) {
    install_capture(app, true, None)
}

pub(crate) fn capture_relay_with_session(
    app: WeeChatApp,
) -> (WeeChatApp, Arc<Mutex<Vec<Request>>>, Arc<AtomicU64>) {
    let session = Arc::new(AtomicU64::new(1));
    let (app, requests) = install_capture(app, false, Some((Batches::default(), session.clone())));
    (app, requests, session)
}

pub(super) fn capture_matrix_batches(app: WeeChatApp) -> (WeeChatApp, Batches, Arc<AtomicU64>) {
    let batches = Batches::default();
    let session = Arc::new(AtomicU64::new(1));
    let (app, _) = install_capture(app, false, Some((batches.clone(), session.clone())));
    (app, batches, session)
}

fn install_capture(mut app: WeeChatApp, details: bool, batches: Option<(Batches, Arc<AtomicU64>)>) -> (WeeChatApp, Arc<Mutex<Vec<Request>>>) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    app.connections.push(ConnectionHandle {
        prefix: "relay".into(),
        label: "Relay".into(),
        backend_type: BackendType::WeeChat,
        client: Box::new(Capture(requests.clone(), details, batches, RelaySession::default())),
        status: "Connected".into(),
        is_connecting: false,
        connecting_pending: false,
        auth_error: None,
        auto_reconnect: false,
        connection_log: Default::default(),
        znc_reply: None,
        server_status: Default::default(),
        lag: Default::default(),
        link_lag: Default::default(),
        relay_api: None,
        ssh_tunnel: None,
    });
    app.handle_event("relay", crate::relay::backend::BackendEvent::_WeeChatSocket(1));
    (app, requests)
}

pub(super) fn irc_capture(app: WeeChatApp) -> (WeeChatApp, Arc<Mutex<Vec<Request>>>) {
    let (mut app, requests) = capture_relay(app);
    buffers(&mut app, "relay", vec![irc_channel(7)]);
    (app, requests)
}

#[test]
fn irc_relay_send_passes_composer_hook_and_preserves_local_echo() {
    let (mut app, requests) = irc_capture(app());
    let context = egui::Context::default();
    app.input_text = "/jo".into();
    app.perform_completion(&context, egui::Id::unique("irc-relay-test-input"));
    app.input_text = "hello".into();
    app.send_current_message();
    assert_eq!(
        *requests.lock().unwrap(),
        [
            Request::Complete("7".into(), "/jo".into(), 3),
            Request::Send("7".into(), "hello".into())
        ]
    );
    let lines = &app.buffer_by_id("relay/7").unwrap().messages;
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].plain_prefix, "my-nick");
    assert_eq!(lines[0].plain_message, "hello");
    assert!(app.input_text.is_empty());

    event(
        &mut app,
        "relay",
        "buffer_line_added",
        7,
        line(
            17,
            "hello",
            json!(["self_msg", "irc_privmsg", "nick_my-nick"]),
        ),
    );
    let lines = &app.buffer_by_id("relay/7").unwrap().messages;
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].id, "17");
    assert!(app.fork.matrix.line("relay/7", "17").is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn irc_relay_noop_seams_keep_the_row_jump_and_keyboard_send() {
    let context = egui::Context::default();
    let (mut app, requests) = irc_capture(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(context.clone()),
    ));
    app.update_check = false;
    app.show_inline_images = false;
    app.show_link_previews = false;
    snapshot(&mut app, "relay", 7, vec![line(77, "retained IRC transcript", json!(["irc_privmsg"]))]);
    app.show_line("relay/7".into(), "77".into());

    let mut frame = eframe::Frame::_new_kittest();
    let mut render = |app: &mut WeeChatApp, key| {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 900.0))),
            ..Default::default()
        };
        if let Some(key) = key {
            input.events.push(egui::Event::Key {
                key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
            });
        }
        let mut output = context.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
        output.textures_delta.clear();
        output
    };

    fn shape_contains(shape: &egui::Shape, text: &str) -> bool {
        match shape {
            egui::Shape::Text(shape) => shape.galley.text().contains(text),
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| shape_contains(shape, text)),
            _ => false,
        }
    }
    let first = render(&mut app, None);
    assert!(first.shapes.iter().any(|shape| shape_contains(&shape.shape, "retained IRC transcript")));
    assert!(app.jump_to_line.as_ref().is_some_and(|(_, _, scrolled)| *scrolled));

    app.input_text = "/jo".into();
    render(&mut app, None); // A focused frame installs TextEdit's focus lock.
    render(&mut app, Some(egui::Key::Tab));
    app.input_text = "sent by Enter".into();
    render(&mut app, Some(egui::Key::Enter));
    assert_eq!(*requests.lock().unwrap(), [
        Request::Complete("7".into(), "/jo".into(), 3),
        Request::Send("7".into(), "sent by Enter".into()),
    ]);
}
