use serde_json::{json, Value};

use crate::fork::tests::{
    fixtures::*,
    ui::{load, MemoryStorage, SETTINGS_FIELDS},
};
use crate::ui::app::WeeChatApp;

const ROOM: &str = "matrix.home.#room:example.org";
const SAVED: &str = "relay/matrix.home.#room:example.org";

fn from_legacy() -> WeeChatApp {
    load(&MemoryStorage(Some(format!(
        r#"({SETTINGS_FIELDS}last_chat_buffer_name: Some("{SAVED}"),)"#
    ))))
}

fn service() -> Value {
    json!({
        "id": 1, "number": 1, "name": "core.weechat", "short_name": "weechat",
        "type": "formatted", "local_variables": {"name": "weechat", "plugin": "core"}
    })
}

fn other(id: i64) -> Value {
    let mut buffer = matrix_room(id);
    buffer["name"] = json!("matrix.home.#other:example.org");
    buffer["local_variables"]["room_id"] = json!("!other:example.org");
    buffer
}

#[test]
fn last_chat_restore_prefers_the_exact_visible_room_over_service_buffers() {
    let mut app = from_legacy();
    let mut hidden = matrix_room(2);
    hidden["hidden"] = json!(true);
    let mut thread = matrix_thread(3);
    thread["name"] = json!(ROOM);
    buffers(
        &mut app,
        "relay",
        vec![service(), hidden, thread, other(4), matrix_room(5)],
    );
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/5"));
    assert_eq!(
        app.fork.session.last_chat_buffer_name.as_deref(),
        Some(SAVED)
    );
    assert!(app.fork.selection_restore.pending.is_none());
}

#[test]
fn last_chat_restore_falls_back_when_the_saved_room_disappeared() {
    let mut app = from_legacy();
    buffers(&mut app, "relay", vec![service(), other(4)]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/4"));
    assert!(app.fork.selection_restore.pending.is_none());
    let mut storage = MemoryStorage::default();
    eframe::App::save(&mut app, &mut storage);
    assert_eq!(
        load(&storage).fork.selection_restore.pending.as_deref(),
        Some(SAVED)
    );
}

#[test]
fn delayed_discovery_replaces_interim_chat_unless_the_user_selected_it() {
    for manual in [false, true] {
        let mut app = from_legacy();
        buffers(
            &mut app,
            "second",
            vec![service(), matrix_room(5), irc_channel(6)],
        );
        assert_eq!(app.selected_buffer_id.as_deref(), Some("second/5"));
        assert_eq!(app.fork.selection_restore.pending.as_deref(), Some(SAVED));
        if manual {
            app.select_buffer("second/6".into());
        }
        buffers(&mut app, "relay", vec![other(4), matrix_room(5)]);
        if manual {
            assert_eq!(app.selected_buffer_id.as_deref(), Some("second/6"));
            assert_eq!(
                app.fork.session.last_chat_buffer_name.as_deref(),
                Some("second/irc.libera.#channel")
            );
        } else {
            assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/5"));
            assert_eq!(
                app.fork.session.last_chat_buffer_name.as_deref(),
                Some(SAVED)
            );
        }
        assert!(app.fork.selection_restore.pending.is_none());
    }
}

#[test]
fn a_present_fork_settings_object_takes_precedence_over_legacy_fields() {
    let app = load(&MemoryStorage(Some(format!(
        r#"({SETTINGS_FIELDS}fork: (), read_markers: {{"{SAVED}": (line_id: "2", timestamp_nanos: 42)}},
            last_chat_buffer_name: Some("{SAVED}"),)"#
    ))));
    assert_eq!(app.font_size, 19.0);
    assert!(app.fork.session.legacy_imported);
    assert!(app.fork.session.last_chat_buffer_name.is_none());
    assert!(app.fork.session.read_markers.is_empty());
}

#[test]
fn unhidden_remembered_room_keeps_the_interim_chat_after_the_first_list() {
    let mut app = from_legacy();
    let mut hidden = matrix_room(5);
    hidden["hidden"] = json!(true);
    buffers(&mut app, "relay", vec![service(), other(4), hidden]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/4"));

    event(&mut app, "relay", "buffer_unhidden", 5, Value::Null);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/4"));
    assert!(app.fork.selection_restore.pending.is_none());
}
