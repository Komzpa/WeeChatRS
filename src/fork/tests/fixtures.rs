use serde_json::{json, Value};

use crate::relay::{backend::BackendEvent, models::WeeChatResponse};
use crate::ui::app::WeeChatApp;

pub fn app() -> WeeChatApp {
    WeeChatApp::new(&eframe::CreationContext::_new_kittest(
        egui::Context::default(),
    ))
}

pub fn dispatch(app: &mut WeeChatApp, conn: &str, json: Value) {
    app.handle_event(
        conn,
        BackendEvent::_WeeChat(serde_json::from_value::<WeeChatResponse>(json).unwrap()),
    );
}

pub fn buffers(app: &mut WeeChatApp, conn: &str, buffers: Vec<Value>) {
    dispatch(
        app,
        conn,
        json!({"request_id": "_list_buffers", "code": 200, "body": buffers}),
    );
}

pub fn snapshot(app: &mut WeeChatApp, conn: &str, id: i64, lines: Vec<Value>) {
    dispatch(
        app,
        conn,
        json!({"request_id": format!("_buffer_lines:{id}"), "code": 200, "body": lines}),
    );
}

pub fn event(app: &mut WeeChatApp, conn: &str, name: &str, id: i64, body: Value) {
    dispatch(
        app,
        conn,
        json!({"event_name": name, "buffer_id": id, "body": body}),
    );
}

pub fn matrix_room(id: i64) -> Value {
    json!({
        "id": id, "number": id, "name": "matrix.home.#room:example.org", "short_name": "#room",
        "title": "Room topic", "hidden": false, "nicklist": true, "input_multiline": true,
        "local_variables": {
            "plugin": "matrix", "type": "channel", "server": "home", "nick": "my.nick",
            "room_id": "!room:example.org", "alias": "#room:example.org", "matrix_upload_v1": "1",
            "matrix_predecessor_room_id": "!old:example.org", "matrix_replacement_room_id": "!new:example.org",
            "matrix_avatar_mxc": "mxc://example.org/room-avatar",
            "matrix_members_v1": json!([
                {"user_id": "@alice:example.org", "display_name": "Alice 😊", "nick": "alice",
                 "membership": "join", "role": "moderator", "power_level": 50,
                 "avatar_mxc": "mxc://example.org/alice-avatar"},
                {"user_id": "@", "display_name": "Bad identity", "nick": "bad",
                 "membership": "join", "role": "member"},
                {"user_id": "@bob:example.org", "display_name": "Bad avatar", "nick": "bob",
                 "membership": "join", "role": "member", "avatar_mxc": "https://example.org/avatar"}
            ]).to_string(),
            "matrix_mentions": json!([
                {"user_id": "@alice:example.org", "display_name": "alice"},
                {"user_id": "invalid", "display_name": "Invalid"}
            ]).to_string()
        }
    })
}

pub fn live_matrix_room(id: i64) -> Value {
    let mut room = matrix_room(id);
    room["local_variables"]["matrix_replacement_room_id"] = json!("");
    room
}

pub fn matrix_thread(id: i64) -> Value {
    json!({
        "id": id, "number": id, "name": "matrix.home.room.thread.root", "short_name": "thread root",
        "nicklist": false, "input_multiline": true,
        "local_variables": {
            "plugin": "matrix", "server": "home", "nick": "my.nick",
            "room_id": "!room:example.org", "thread_root": "$root:example.org",
            "matrix_continuation_source_room_id": "!old:example.org",
            "matrix_continuation_source_thread_root": "$old:example.org", "matrix_upload_v1": "1"
        }
    })
}

pub fn irc_channel(id: i64) -> Value {
    json!({
        "id": id, "number": id, "name": "irc.libera.#channel", "short_name": "#channel",
        "title": "IRC topic", "hidden": false, "nicklist": true,
        "local_variables": {"plugin": "irc", "type": "channel", "server": "libera", "nick": "my-nick"}
    })
}

pub fn line(id: i64, message: &str, tags: Value) -> Value {
    json!({
        "id": id, "date": "2026-12-10T08:00:00Z", "displayed": true, "highlight": false,
        "notify_level": 1, "prefix": "alice", "message": message, "tags": tags
    })
}

pub fn matrix_backlog_line(id: i64, message: &str, tags: Value) -> Value {
    let mut row = line(id, message, tags);
    row["notify_level"] = json!(-1);
    row
}

pub fn reply_tags() -> Value {
    json!([
        "notify_message",
        "matrix_id_$reply:example.org",
        "matrix_sender_@alice:example.org",
        "nick_alice",
        "self_msg",
        "matrix_reply",
        "matrix_reply_header",
        "matrix_reply_sender_hex_416c69636520f09f988a",
        "matrix_reply_id_$quoted:example.org"
    ])
}

pub fn media_tags(mxc: &str) -> Value {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

    json!([
        "matrix_id_$image:example.org",
        "matrix_media",
        "matrix_media_kind_image",
        format!(
            "matrix_media_name_{}",
            URL_SAFE_NO_PAD.encode("photo 😊.png")
        ),
        format!("matrix_media_uri_{}", URL_SAFE_NO_PAD.encode(mxc))
    ])
}
