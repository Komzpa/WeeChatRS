use serde_json::{json, Value};

use crate::fork::matrix::{
    keys::{EventKey, RoomKey, ThreadKey},
    meta::{HistoryState, MediaKind, ReplyKind},
};
use crate::relay::backend::BackendEvent;
use crate::ui::app::MAX_STORED_LINES;

use super::fixtures::*;

const CONN: &str = "relay";
const ROOM: &str = "relay/7";

#[test]
fn matrix_buffer_contract_and_lookup_follow_only_the_affected_buffer() {
    let mut app = app();
    buffers(&mut app, CONN, vec![matrix_room(7), matrix_thread(8)]);
    buffers(&mut app, "another", vec![matrix_room(7), matrix_thread(8)]);
    let room_key = RoomKey {
        conn: CONN.into(),
        account: "home".into(),
        own_mxid: None,
        room_id: "!room:example.org".into(),
    };
    let thread_key = ThreadKey {
        conn: CONN.into(),
        account: "home".into(),
        own_mxid: None,
        room_id: room_key.room_id.clone(),
        thread_root: "$root:example.org".into(),
    };

    let matrix = &app.fork.matrix;
    assert_eq!(matrix.room_buffer(&room_key), Some(ROOM));
    assert_eq!(matrix.thread_buffer(&thread_key), Some("relay/8"));
    let room = matrix.buffer(ROOM).unwrap();
    assert_eq!(room.room_key(&room_key.conn), Some(room_key.clone()));
    assert_eq!(room.server.as_deref(), Some("home"));
    assert_eq!(room.own_nick.as_deref(), Some("my.nick"));
    assert_eq!(room.alias.as_deref(), Some("#room:example.org"));
    assert_eq!(
        room.predecessor_room_id.as_deref(),
        Some("!old:example.org")
    );
    assert_eq!(
        room.replacement_room_id.as_deref(),
        Some("!new:example.org")
    );
    assert_eq!(
        room.avatar_mxc.as_deref(),
        Some("mxc://example.org/room-avatar")
    );
    assert!(room.upload_v1);
    assert_eq!(room.members.len(), 1);
    assert_eq!(room.members[0].power_level, Some(50));
    assert_eq!(
        room.members[0].avatar_mxc.as_deref(),
        Some("mxc://example.org/alice-avatar")
    );
    assert_eq!(room.mentions.len(), 1);
    assert_eq!(room.mentions[0].user_id, "@alice:example.org");
    let thread = matrix.buffer("relay/8").unwrap().clone();
    assert_eq!(
        thread.thread_key(&thread_key.conn),
        Some(thread_key.clone())
    );
    assert_eq!(
        thread.continuation_source_room_id.as_deref(),
        Some("!old:example.org")
    );
    assert_eq!(
        thread.continuation_source_thread_root.as_deref(),
        Some("$old:example.org")
    );

    let mut updated = matrix_room(7);
    updated["local_variables"]["alias"] = json!("#info:example.org");
    dispatch(
        &mut app,
        CONN,
        json!({"request_id": "_buffer_info:7", "code": 200, "body": updated}),
    );
    assert_eq!(
        app.fork.matrix.buffer(ROOM).unwrap().alias.as_deref(),
        Some("#info:example.org")
    );
    // Restore the same value as the initial list, even though the intervening GET changed it.
    event(&mut app, CONN, "buffer_localvar_changed", 7, matrix_room(7));
    assert_eq!(
        app.fork.matrix.buffer(ROOM).unwrap().alias.as_deref(),
        Some("#room:example.org")
    );
    assert_eq!(app.fork.matrix.buffer("relay/8"), Some(&thread));
    assert_eq!(app.fork.matrix.buffer("another/8"), Some(&thread));

    let mut malformed = matrix_thread(8);
    malformed["local_variables"]["thread_root"] = json!("$");
    event(&mut app, CONN, "buffer_localvar_changed", 8, malformed);
    assert!(app.fork.matrix.thread_buffer(&thread_key).is_none());
    assert_eq!(app.fork.matrix.room_buffer(&room_key), Some(ROOM));


}

#[test]
fn matrix_lines_have_identical_metadata_on_snapshot_add_and_change() {
    let mut app = app();
    // Real replay path for a line that beats the first list.
    let csv = reply_tags()
        .as_array()
        .unwrap()
        .iter()
        .map(|tag| tag.as_str().unwrap())
        .collect::<Vec<_>>()
        .join(", ");
    event(
        &mut app,
        CONN,
        "buffer_line_added",
        8,
        line(1, "Reply to Alice:", json!(csv)),
    );
    buffers(&mut app, CONN, vec![matrix_room(7), matrix_thread(8)]);
    snapshot(
        &mut app,
        CONN,
        7,
        vec![line(1, "Reply to Alice:", reply_tags())],
    );
    let expected = app.fork.matrix.line(ROOM, "1").unwrap().clone();
    assert_eq!(app.fork.matrix.line("relay/8", "1"), Some(&expected));
    event(
        &mut app,
        CONN,
        "buffer_line_data_changed",
        7,
        line(2, "Reply to Alice:", reply_tags()),
    );
    assert_eq!(app.fork.matrix.line(ROOM, "2"), Some(&expected));
    assert_eq!(expected.event_id.as_deref(), Some("$reply:example.org"));
    assert_eq!(expected.sender.as_deref(), Some("@alice:example.org"));
    assert_eq!(expected.nick.as_deref(), Some("alice"));
    assert!(expected.self_msg);
    let reply = expected.reply.as_ref().unwrap();
    assert_eq!(reply.kind, ReplyKind::Header);
    assert_eq!(reply.event_id.as_deref(), Some("$quoted:example.org"));
    assert_eq!(reply.sender.as_deref(), Some("Alice 😊"));
    let key = EventKey {
        conn: CONN.into(),
        account: "home".into(),
        own_mxid: None,
        event_id: "$reply:example.org".into(),
    };
    assert_eq!(app.fork.matrix.event_lines(&key).count(), 3);

    event(
        &mut app,
        CONN,
        "buffer_line_data_changed",
        7,
        json!({
            "id": 1, "message": "edited", "displayed": false
        }),
    );
    event(
        &mut app,
        CONN,
        "buffer_line_data_changed",
        7,
        json!({"id": 1, "message": "edited again"}),
    );
    let changed = &app.buffer_by_id(ROOM).unwrap().messages[0];
    assert_eq!(changed.prefix, "alice");
    assert_eq!(changed.message, "edited again");
    assert!(!changed.displayed);
    assert_eq!(app.fork.matrix.line(ROOM, "1"), Some(&expected));

    event(
        &mut app,
        CONN,
        "buffer_line_data_changed",
        7,
        json!({"id": 1, "tags": []}),
    );
    assert!(app.fork.matrix.line(ROOM, "1").is_none());
    assert_eq!(app.fork.matrix.event_lines(&key).count(), 2);
}

#[test]
fn matrix_reply_media_redaction_and_history_wire_contract() {
    let (mut app, _) = super::ui::capture_relay(app());
    buffers(&mut app, CONN, vec![matrix_room(7)]);
    let quote = json!([
        "matrix_id_$reply:example.org",
        "matrix_reply",
        "matrix_reply_quote",
        "matrix_reply_id_$quoted:example.org"
    ]);
    let inline = json!(["matrix_reply", "matrix_reply_id_$quoted:example.org"]);
    let legacy = json!(["matrix_reply"]);
    snapshot(
        &mut app,
        CONN,
        7,
        vec![
            line(1, "quoted body", quote),
            line(2, "> Alice: inline body", inline),
            line(3, "Reply to $quoted:example.org:", legacy.clone()),
            line(
                4,
                "Reply to $quoted:example.org: accidental body",
                legacy.clone(),
            ),
            line(5, "ordinary message with legacy reply tag", legacy),
            line(6, "photo", media_tags("mxc://example.org/media")),
            line(7, "invalid media", media_tags("https://example.org/media")),
            line(
                8,
                "redacted",
                json!([
                    "matrix_redacted",
                    "matrix_media",
                    "matrix_media_kind_image",
                    "matrix_id_$"
                ]),
            ),
            line(
                9,
                "matrix_history_page added=0 exhausted=0 state=busy",
                json!(["matrix_history_page", "matrix_smart_filter"]),
            ),
            line(
                10,
                "matrix_history_page added=2 exhausted=1",
                json!(["matrix_client_does_not_know_this"]),
            ),
            line(
                11,
                "encrypted",
                json!(["matrix_media", "matrix_media_kind_file"]),
            ),
        ],
    );
    let read = |id| app.fork.matrix.line(ROOM, id).unwrap();
    assert_eq!(read("1").reply.as_ref().unwrap().kind, ReplyKind::Quote);
    assert_eq!(read("2").reply.as_ref().unwrap().kind, ReplyKind::Inline);
    assert_eq!(
        read("3").reply.as_ref().unwrap().event_id.as_deref(),
        Some("$quoted:example.org")
    );
    assert!(read("4").reply.is_none());
    assert!(read("5").reply.is_none());
    let media = read("6").media.as_ref().unwrap();
    assert_eq!(media.kind, MediaKind::Image);
    assert_eq!(media.name, "photo 😊.png");
    assert_eq!(media.mxc_uri.as_deref(), Some("mxc://example.org/media"));
    assert!(read("7").media.as_ref().unwrap().mxc_uri.is_none());
    assert!(read("8").redacted);
    assert!(read("8").event_id.is_none());
    assert!(read("8").media.is_none());
    let history = read("9").history_page.as_ref().unwrap();
    assert_eq!(
        (history.added, history.exhausted, &history.state),
        (0, false, &HistoryState::Busy)
    );
    assert!(app.fork.matrix.line(ROOM, "10").is_none());
    let messages = &app.buffer_by_id(ROOM).unwrap().messages;
    assert!(messages.iter().all(|line| line.id != "9"));
    assert!(messages.iter().any(|line| line.id == "10" && line.displayed));
    assert_eq!(read("11").media.as_ref().unwrap().kind, MediaKind::File);
    assert!(read("11").media.as_ref().unwrap().mxc_uri.is_none());

    event(
        &mut app,
        CONN,
        "buffer_line_data_changed",
        7,
        json!({
            "id": 9, "message": "matrix_history_page added=2 exhausted=1"
        }),
    );
    let history = app
        .fork
        .matrix
        .line(ROOM, "9")
        .unwrap()
        .history_page
        .as_ref()
        .unwrap();
    assert_eq!(
        (history.added, history.exhausted, &history.state),
        (2, true, &HistoryState::Page)
    );
}

#[test]
fn matrix_lifecycle_follows_buffer_snapshots_close_clear_and_reconnect() {
    let mut app = app();
    let tagged = line(1, "hello", json!(["matrix_id_$event"]));
    buffers(&mut app, CONN, vec![matrix_room(7), matrix_thread(8)]);
    buffers(&mut app, "another", vec![matrix_room(7)]);
    snapshot(&mut app, CONN, 7, vec![tagged.clone()]);
    snapshot(&mut app, CONN, 8, vec![tagged.clone()]);
    snapshot(&mut app, "another", 7, vec![tagged.clone()]);
    event(&mut app, CONN, "buffer_line_removed", 7, json!({"id": 1}));
    assert!(app.fork.matrix.line(ROOM, "1").is_none());
    assert!(app.fork.matrix.line("relay/8", "1").is_some());

    event(&mut app, CONN, "buffer_cleared", 8, Value::Null);
    assert!(app.fork.matrix.line("relay/8", "1").is_none());
    assert!(app.fork.matrix.buffer("relay/8").is_some());
    event(&mut app, CONN, "buffer_closed", 8, Value::Null);
    assert!(app.fork.matrix.buffer("relay/8").is_none());

    snapshot(&mut app, CONN, 7, vec![tagged.clone()]);
    snapshot(&mut app, CONN, 7, vec![]);
    assert!(app.fork.matrix.line(ROOM, "1").is_none());
    snapshot(&mut app, CONN, 7, vec![tagged.clone()]);
    buffers(&mut app, CONN, vec![matrix_room(7)]);
    assert!(
        app.fork.matrix.line(ROOM, "1").is_some(),
        "retained app buffer"
    );
    buffers(&mut app, CONN, vec![matrix_thread(8)]);
    assert!(
        app.fork.matrix.buffer(ROOM).is_none(),
        "removed from whole buffer list"
    );

    buffers(&mut app, CONN, vec![matrix_room(7)]);
    snapshot(&mut app, CONN, 7, vec![tagged]);
    app.handle_event(CONN, BackendEvent::Disconnected);
    assert!(app.fork.matrix.buffer(ROOM).is_none());
    app.handle_event(CONN, BackendEvent::Connected);
    buffers(&mut app, CONN, vec![matrix_room(7)]);
    event(
        &mut app,
        CONN,
        "buffer_line_added",
        7,
        line(1, "new session", json!([])),
    );
    assert!(app.fork.matrix.line(ROOM, "1").is_none());
    assert!(app.fork.matrix.line("another/7", "1").is_some());
}

#[test]
fn matrix_store_evicts_the_same_lines_as_the_relay_timeline() {
    let mut app = app();
    buffers(&mut app, CONN, vec![matrix_room(7)]);
    let lines = (0..=MAX_STORED_LINES)
        .map(|id| line(id as i64, "retained", json!([format!("matrix_id_${id}")])))
        .collect();
    snapshot(&mut app, CONN, 7, lines);
    assert_eq!(
        app.buffer_by_id(ROOM).unwrap().messages.len(),
        MAX_STORED_LINES
    );
    assert!(app.fork.matrix.line(ROOM, "0").is_none());
    assert!(app.fork.matrix.line(ROOM, "1").is_some());
    event(
        &mut app,
        CONN,
        "buffer_line_added",
        7,
        line(
            MAX_STORED_LINES as i64 + 1,
            "live",
            json!(["matrix_id_$live"]),
        ),
    );
    assert!(app.fork.matrix.line(ROOM, "1").is_none());
    assert!(app.fork.matrix.line(ROOM, "2").is_some());
    event(
        &mut app,
        CONN,
        "buffer_line_data_changed",
        7,
        line(
            MAX_STORED_LINES as i64 + 2,
            "changed",
            json!(["matrix_id_$changed"]),
        ),
    );
    assert!(app.fork.matrix.line(ROOM, "2").is_none());
    assert!(app.fork.matrix.line(ROOM, "3").is_some());
}

#[test]
fn irc_relay_buffer_keeps_its_text_links_and_change_behavior() {
    let mut app = app();
    let mut irc = irc_channel(7);
    irc["local_variables"]["room_id"] = json!("!unrelated:example.org");
    buffers(&mut app, CONN, vec![irc]);
    snapshot(
        &mut app,
        CONN,
        7,
        vec![line(
            1,
            "hi https://example.org/a.png",
            json!(["irc_privmsg", "nick_alice"]),
        )],
    );
    event(
        &mut app,
        CONN,
        "buffer_line_added",
        7,
        line(2, "ordinary live IRC", reply_tags()),
    );
    event(
        &mut app,
        CONN,
        "buffer_line_data_changed",
        7,
        json!({"id": 2, "prefix": "bob", "message": "updated IRC"}),
    );
    let buffer = app.buffer_by_id(ROOM).unwrap();
    assert_eq!(
        (&*buffer.plugin, &*buffer.server, &*buffer.topic),
        ("irc", "libera", "IRC topic")
    );
    assert_eq!(
        buffer.messages[0].plain_message,
        "hi https://example.org/a.png"
    );
    assert!(buffer.messages[0]
        .parsed_message
        .iter()
        .any(|section| section.url.as_deref() == Some("https://example.org/a.png")));
    assert_eq!(buffer.messages[1].plain_prefix, "bob");
    assert_eq!(buffer.messages[1].plain_message, "updated IRC");
    assert!(buffer.messages[1].displayed);
    assert!(app.fork.matrix.buffer(ROOM).is_none());
    assert!(app.fork.matrix.line(ROOM, "2").is_none());
}

#[test]
fn full_buffer_list_drops_line_metadata_when_a_matrix_id_is_reassigned() {
    let mut app = app();
    buffers(&mut app, CONN, vec![matrix_room(7)]);
    snapshot(
        &mut app,
        CONN,
        7,
        vec![line(1, "old", json!(["matrix_id_$old"]))],
    );

    let mut reassigned = matrix_room(7);
    reassigned["local_variables"]["room_id"] = json!("!different:example.org");
    buffers(&mut app, CONN, vec![reassigned]);
    assert_eq!(
        app.fork.matrix.buffer(ROOM).unwrap().room_id.as_deref(),
        Some("!different:example.org")
    );
    assert!(app.fork.matrix.line(ROOM, "1").is_none());
    let old = EventKey {
        conn: CONN.into(),
        account: "home".into(),
        own_mxid: None,
        event_id: "$old".into(),
    };
    assert!(app.fork.matrix.event_lines(&old).next().is_none());

    snapshot(
        &mut app,
        CONN,
        7,
        vec![line(1, "new", json!(["matrix_id_$new"]))],
    );
    assert_eq!(
        app.fork.matrix.line(ROOM, "1").unwrap().event_id.as_deref(),
        Some("$new")
    );
}

#[test]
fn relay_rejects_malformed_matrix_ids_without_hiding_the_lines() {
    let mut app = app();
    let mut room = matrix_room(7);
    room["local_variables"]["matrix_predecessor_room_id"] = json!("!old:example.org/extra");
    buffers(&mut app, CONN, vec![room]);
    assert!(app
        .fork
        .matrix
        .buffer(ROOM)
        .unwrap()
        .predecessor_room_id
        .is_none());

    let bad = json!([
        "matrix_id_$value:example.org/extra",
        "matrix_sender_@alice::8448",
        "matrix_reply_header",
        "matrix_reply_id_$:example.org",
        "matrix_reply_sender_hex_+1"
    ]);
    let valid = json!([
        "matrix_id_$value:[2001:db8::9]:8448",
        "matrix_sender_@alice:example.org:8448"
    ]);
    snapshot(
        &mut app,
        CONN,
        7,
        vec![
            line(1, "message", bad),
            line(2, "IPv6 event", valid),
            line(3, "invalid MXC", media_tags("mxc://example.org:/id")),
            line(4, "opaque event", json!(["matrix_id_$a9_-"])),
            line(
                5,
                "invalid opaque event",
                json!(["matrix_id_$looks-like-an-id!"]),
            ),
        ],
    );
    let meta = app.fork.matrix.line(ROOM, "1").unwrap();
    assert!(meta.event_id.is_none());
    assert!(meta.sender.is_none());
    let reply = meta.reply.as_ref().unwrap();
    assert!(reply.event_id.is_none());
    assert!(reply.sender.is_none());
    let meta = app.fork.matrix.line(ROOM, "2").unwrap();
    assert_eq!(meta.event_id.as_deref(), Some("$value:[2001:db8::9]:8448"));
    assert_eq!(meta.sender.as_deref(), Some("@alice:example.org:8448"));
    assert!(app
        .fork
        .matrix
        .line(ROOM, "3")
        .unwrap()
        .media
        .as_ref()
        .unwrap()
        .mxc_uri
        .is_none());
    assert_eq!(
        app.fork.matrix.line(ROOM, "4").unwrap().event_id.as_deref(),
        Some("$a9_-")
    );
    assert!(app.fork.matrix.line(ROOM, "5").is_none());

    let messages = &app.buffer_by_id(ROOM).unwrap().messages;
    assert_eq!(messages.len(), 5);
    assert!(messages.iter().all(|line| line.displayed));
}

#[test]
fn matrix_accounts_resolve_same_room_thread_and_event_independently() {
    let mut app = app();
    let mut work_room = matrix_room(9);
    work_room["local_variables"]["server"] = json!("work");
    work_room["local_variables"]["matrix_members_v1"] = json!("[]");
    let mut work_thread = matrix_thread(10);
    work_thread["local_variables"]["server"] = json!("work");
    let server = |id, account, nick| json!({
        "id": id, "number": id, "name": format!("matrix.server.{account}"),
        "local_variables": {"plugin": "matrix", "type": "server", "server": account, "nick": nick}
    });
    buffers(&mut app, CONN, vec![
        matrix_room(7), matrix_thread(8), work_room, work_thread,
        server(11, "home", "@me:example.org"), server(12, "work", "localpart"),
    ]);
    buffers(&mut app, "other", vec![server(11, "home", "@other:example.org")]);
    for id in [7, 9] {
        snapshot(&mut app, CONN, id, vec![line(1, "same event", json!(["matrix_id_$same"]))]);
    }
    let store = &app.fork.matrix;
    let conn = CONN.into();
    for (room, thread, account, members) in [
        ("relay/7", "relay/8", "home", 1),
        ("relay/9", "relay/10", "work", 0),
    ] {
        let meta = store.buffer(thread).unwrap();
        assert_eq!(store.room_buffer(&meta.room_key(&conn).unwrap()), Some(room));
        assert_eq!(store.thread_buffer(&meta.thread_key(&conn).unwrap()), Some(thread));
        let (parent, meta) = store.parent_room(thread).unwrap();
        assert_eq!(parent, room);
        assert_eq!(meta.members.len(), members);
        let event = store.event_key(room, "1").unwrap();
        assert_eq!(event.account, account);
        assert_eq!(store.event_lines(&event).collect::<Vec<_>>(), [(room, "1")]);
    }
    assert_eq!(store.own_mxid(&conn, "home"), Some("@me:example.org"));
    assert_eq!(store.own_mxid(&conn, "work"), None);
    assert_eq!(store.own_mxid(&"other".into(), "home"), Some("@other:example.org"));
}

#[test]
fn early_matrix_rows_follow_clear_close_remove_and_edit_before_replay() {
    let mut app = app();
    for (id, tags) in [
        (1, json!(["matrix_id_$cleared"])),
        (2, json!(["matrix_id_$removed"])),
        (3, json!(["matrix_id_$before"])),
    ] {
        event(&mut app, CONN, "buffer_line_added", 7, line(id, "original", tags));
        if id == 1 {
            event(&mut app, CONN, "buffer_cleared", 7, Value::Null);
        }
    }
    event(&mut app, CONN, "buffer_line_removed", 7, json!({"id": 2}));
    event(&mut app, CONN, "buffer_line_data_changed", 7,
        json!({"id": 3, "message": "edited", "tags": ["matrix_id_$after", "matrix_redacted"]}));
    event(&mut app, CONN, "buffer_line_added", 8,
        line(1, "closed", json!(["matrix_id_$closed"])));
    event(&mut app, CONN, "buffer_closed", 8, Value::Null);
    buffers(&mut app, CONN, vec![matrix_room(7), matrix_thread(8)]);

    let lines = &app.buffer_by_id(ROOM).unwrap().messages;
    assert_eq!(lines.len(), 1);
    assert_eq!((&*lines[0].id, &*lines[0].message, &*lines[0].prefix), ("3", "edited", "alice"));
    assert!(app.buffer_by_id("relay/8").unwrap().messages.is_empty());
    let store = &app.fork.matrix;
    assert!(store.line(ROOM, "3").unwrap().redacted);
    for event in ["$cleared", "$removed", "$closed", "$before"] {
        let key = EventKey { conn: CONN.into(), account: "home".into(), own_mxid: None, event_id: event.into() };
        assert_eq!(store.event_lines(&key).count(), 0, "{event}");
    }
    let key = store.event_key(ROOM, "3").unwrap();
    assert_eq!(key.event_id, "$after");
    assert_eq!(store.event_lines(&key).collect::<Vec<_>>(), [(ROOM, "3")]);
}

#[test]
fn failed_or_malformed_buffer_list_leaves_the_existing_timeline_and_index_intact() {
    let mut app = app();
    buffers(&mut app, CONN, vec![matrix_room(7), irc_channel(9)]);
    snapshot(&mut app, CONN, 7, vec![line(1, "kept", json!(["matrix_id_$kept"]))]);
    let key = app.fork.matrix.event_key(ROOM, "1").unwrap();
    let mut replacement = matrix_room(7);
    replacement["local_variables"]["room_id"] = json!("!different:example.org");
    let mut malformed_vars = matrix_room(7);
    malformed_vars["local_variables"] = json!([]);
    for response in [
        json!({"code": 500, "body": []}),
        json!({"code": 200, "body": {"error": "unexpected"}}),
        json!({"code": 200, "body": [replacement, {"name": "missing id"}]}),
        json!({"code": 200, "body": [malformed_vars, irc_channel(9)]}),
    ] {
        let mut response = response;
        response["request_id"] = json!("_list_buffers");
        dispatch(&mut app, CONN, response);
        assert_eq!(app.buffer_by_id(ROOM).unwrap().messages[0].message, "kept");
        assert!(app.buffer_by_id("relay/9").is_some());
        assert_eq!(app.fork.matrix.event_lines(&key).collect::<Vec<_>>(), [(ROOM, "1")]);
    }
    buffers(&mut app, CONN, vec![irc_channel(9)]);
    assert!(app.buffer_by_id(ROOM).is_none());
    assert!(app.fork.matrix.buffer(ROOM).is_none());
    assert_eq!(app.fork.matrix.event_lines(&key).count(), 0);
}

#[test]
fn matrix_buffer_type_change_clears_the_old_timeline_and_event_index() {
    let mut app = app();
    buffers(&mut app, CONN, vec![matrix_room(7), irc_channel(9)]);
    snapshot(&mut app, CONN, 7, vec![line(1, "old type", json!(["matrix_id_$old"]))]);
    snapshot(&mut app, CONN, 9, vec![line(1, "IRC row", json!(["irc_privmsg"]))]);
    let key = app.fork.matrix.event_key(ROOM, "1").unwrap();

    let mut room = matrix_room(7);
    room["type"] = json!("free");
    event(&mut app, CONN, "buffer_type_changed", 7, room);
    let mut irc = irc_channel(9);
    irc["type"] = json!("free");
    event(&mut app, CONN, "buffer_type_changed", 9, irc);
    assert!(app.buffer_by_id(ROOM).unwrap().messages.is_empty());
    assert!(app.fork.matrix.line(ROOM, "1").is_none());
    assert_eq!(app.fork.matrix.event_lines(&key).count(), 0);
    assert_eq!(app.buffer_by_id("relay/9").unwrap().messages[0].message, "IRC row");
}

#[test]
fn float_buffer_ids_reach_matrix_live_ingestion() {
    let mut app = app();
    // A large integral ID represented using the relay's floating-point notation.
    let id = 1_234_567_890_123_450_i64;
    let mut room = matrix_room(id);
    room["id"] = json!(id as f64);
    buffers(&mut app, CONN, vec![room]);
    dispatch(&mut app, CONN, json!({
        "event_name": "buffer_line_added", "buffer_id": id as f64,
        "body": line(1, "float buffer ID", json!(["matrix_id_$float"]))
    }));
    let id = format!("{CONN}/{id}");
    assert_eq!(app.buffer_by_id(&id).unwrap().messages[0].message, "float buffer ID");
    let key = app.fork.matrix.event_key(&id, "1").unwrap();
    assert_eq!(key.event_id, "$float");
    assert_eq!(app.fork.matrix.event_lines(&key).collect::<Vec<_>>(), [(id.as_str(), "1")]);
}

#[test]
fn reply_context_rows_do_not_repeat_the_body_attachment() {
    let mut app = app();
    buffers(&mut app, CONN, vec![matrix_room(7)]);
    let tags = |role: &str| {
        let mut tags = media_tags("mxc://example.org/image");
        tags.as_array_mut().unwrap().extend([
            json!("matrix_reply"),
            json!("matrix_reply_id_$quoted:example.org"),
        ]);
        if !role.is_empty() {
            tags.as_array_mut().unwrap().push(json!(role));
        }
        tags
    };
    snapshot(&mut app, CONN, 7, vec![
        line(1, "Reply to Alice:", tags("matrix_reply_header")),
        line(2, "│ context", tags("matrix_reply_quote")),
        line(3, "image on the body", media_tags("mxc://example.org/image")),
        line(4, "image with inline context", tags("")),
    ]);
    for (id, role) in [("1", ReplyKind::Header), ("2", ReplyKind::Quote)] {
        let row = app.fork.matrix.line(ROOM, id).unwrap();
        assert_eq!(row.reply.as_ref().unwrap().kind, role);
        assert!(row.media.is_none());
    }
    for id in ["3", "4"] {
        let row = app.fork.matrix.line(ROOM, id).unwrap();
        assert_eq!(row.media.as_ref().unwrap().mxc_uri.as_deref(), Some("mxc://example.org/image"));
    }
}

#[test]
fn roster_and_mention_records_accept_historical_mxid_commas() {
    let mut app = app();
    let mut room = matrix_room(7);
    room["local_variables"]["matrix_members_v1"] = json!(json!([
        {"user_id": "@last,first:example.org", "display_name": "Historical",
         "nick": "historical", "membership": "join", "role": "member"},
        {"user_id": "@invalid:example.org/path", "display_name": "Invalid",
         "nick": "invalid", "membership": "join", "role": "member"}
    ]).to_string());
    room["local_variables"]["matrix_mentions"] = json!(json!([
        {"user_id": "@last,first:example.org", "display_name": "Historical"},
        {"user_id": "@:example.org", "display_name": "Invalid"}
    ]).to_string());
    buffers(&mut app, CONN, vec![room]);
    let room = app.fork.matrix.buffer(ROOM).unwrap();
    assert_eq!(room.members.len(), 1);
    assert_eq!(room.members[0].user_id, "@last,first:example.org");
    assert_eq!(room.mentions.len(), 1);
    assert_eq!(room.mentions[0].user_id, room.members[0].user_id);
}

#[test]
fn empty_relay_buffer_list_keeps_matrix_and_irc_buffers() {
    let mut app = app();
    buffers(
        &mut app,
        CONN,
        vec![
            super::account_lifecycle::server("@owner:example.org"),
            matrix_room(7),
            irc_channel(9),
        ],
    );
    let mut backlog = line(1, "Matrix backlog", json!([
        "matrix_text", "matrix_id_$event:example.org", "matrix_sender_@sender:example.org",
        "notify_none", "no_highlight"
    ]));
    backlog["notify_level"] = json!(-1);
    snapshot(&mut app, CONN, 7, vec![backlog]);
    snapshot(&mut app, CONN, 9, vec![line(2, "IRC backlog", json!([
        "irc_privmsg", "notify_message", "nick_alice", "log1"
    ]))]);
    app.select_buffer("relay/9".into());
    let irc_rows = app.buffer_by_id("relay/9").unwrap().messages.clone();

    buffers(&mut app, CONN, vec![]);

    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/9"));
    let irc = app.buffer_by_id("relay/9").unwrap();
    assert_eq!(irc.plugin, "irc");
    assert!(std::sync::Arc::ptr_eq(&irc.messages, &irc_rows));
    assert_eq!(irc.messages[0].message, "IRC backlog");
    let room = app.fork.matrix.room_identity(ROOM).unwrap();
    assert_eq!(room.own_mxid.as_deref(), Some("@owner:example.org"));
    assert!(app.fork.matrix.line(ROOM, "1").is_some());

    // A close event can still remove the last buffer of another connection.
    buffers(&mut app, "other", vec![irc_channel(9)]);
    app.select_buffer("other/9".into());
    event(&mut app, "other", "buffer_closed", 9, Value::Null);
    assert!(app.buffer_by_id("other/9").is_none());
    assert_ne!(app.selected_buffer_id.as_deref(), Some("other/9"));
}

#[test]
fn startup_restore_does_not_take_a_draft_from_an_irc_relay_buffer() {
    let mut app = app();
    app.fork.selection_restore = crate::fork::session::SelectionRestore::new(Some(
        "relay/matrix.home.#room:example.org".into(),
    ));
    buffers(&mut app, "other", vec![irc_channel(9)]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("other/9"));
    app.input_text = "Keep this in IRC".into();

    buffers(&mut app, CONN, vec![live_matrix_room(7)]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("other/9"));
    assert_eq!(app.input_text, "Keep this in IRC");
}

#[test]
fn startup_restore_expires_after_the_owning_relays_first_whole_list() {
    for owner_list in [vec![], vec![irc_channel(9)]] {
        let mut app = app();
        app.fork.selection_restore = crate::fork::session::SelectionRestore::new(Some(
            "relay/matrix.home.#room:example.org".into(),
        ));
        buffers(&mut app, "other", vec![irc_channel(8)]);
        assert!(app.fork.selection_restore.pending.is_some());

        buffers(&mut app, CONN, owner_list);
        buffers(&mut app, CONN, vec![live_matrix_room(7)]);
        assert!(app.buffer_by_id(ROOM).is_some());
        assert_eq!(app.selected_buffer_id.as_deref(), Some("other/8"));
    }
}

#[test]
fn typing_then_erasing_or_clicking_the_fallback_cancels_startup_restore() {
    use super::ui::capture_relay;
    use crate::ui::app::WeeChatApp;

    for typed in [true, false] {
        let ctx = egui::Context::default();
        let (mut app, _) = capture_relay(WeeChatApp::new(
            &eframe::CreationContext::_new_kittest(ctx.clone()),
        ));
        app.update_check = false;
        app.fork.selection_restore = crate::fork::session::SelectionRestore::new(Some(
            "other/matrix.home.#room:example.org".into(),
        ));
        buffers(&mut app, CONN, vec![irc_channel(9)]);
        let mut frame = eframe::Frame::_new_kittest();
        let mut render = |app: &mut WeeChatApp, events| {
            ctx.run_ui(egui::RawInput {
                focused: true,
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1024.0, 600.0))),
                events,
                ..Default::default()
            }, |ui| eframe::App::ui(app, ui, &mut frame)).drop_without_applying_deltas();
        };
        if typed {
            render(&mut app, vec![]);
            render(&mut app, vec![egui::Event::Text("x".into())]);
            assert_eq!(app.input_text, "x");
            render(&mut app, vec![egui::Event::Key {
                key: egui::Key::Backspace,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]);
        } else {
            app.select_buffer("relay/9".into());
        }
        assert!(app.input_text.is_empty());
        buffers(&mut app, "other", vec![live_matrix_room(7)]);
        assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/9"));
    }
}

#[test]
fn malformed_relay_buffer_list_reports_atomic_rejection() {
    let (mut app, _) = super::ui::capture_relay(app());
    buffers(&mut app, CONN, vec![irc_channel(9)]);
    let before = app.connections[0].connection_log.len();
    buffers(&mut app, CONN, vec![live_matrix_room(7), json!({"name": "missing-id"})]);
    assert!(app.buffer_by_id("relay/9").is_some());
    assert!(app.buffer_by_id(ROOM).is_none());
    let log = &app.connections[0].connection_log;
    assert_eq!(log.len(), before + 1);
    assert!(log.back().unwrap().ends_with("GET /api/buffers rejected: malformed buffer list"));
}

#[test]
fn startup_restore_does_not_redirect_text_queued_with_the_remembered_list() {
    let ctx = egui::Context::default();
    let mut app = crate::ui::app::WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    );
    app.update_check = false;
    app.fork.selection_restore = crate::fork::session::SelectionRestore::new(Some(
        "remembered/irc.libera.#channel".into(),
    ));
    buffers(&mut app, CONN, vec![irc_channel(9)]);
    let mut frame = eframe::Frame::_new_kittest();
    let mut render = |app: &mut crate::ui::app::WeeChatApp, events| {
        ctx.run_ui(
            egui::RawInput {
                focused: true,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1024.0, 600.0),
                )),
                events,
                ..Default::default()
            },
            |ui| eframe::App::ui(app, ui, &mut frame),
        )
        .drop_without_applying_deltas();
    };
    render(&mut app, vec![]);
    assert!(ctx.memory(|memory| memory.has_focus(crate::ui::input::input_id())));
    assert!(app.fork.selection_restore.pending.is_some());

    let response = serde_json::from_value(json!({
        "request_id": "_list_buffers", "code": 200, "body": [irc_channel(8)],
    })).unwrap();
    app.shared_event_tx.send((
        "remembered".into(),
        BackendEvent::_WeeChat(response),
    )).unwrap();
    render(&mut app, vec![egui::Event::Text("x".into())]);

    assert!(app.buffer_by_id("remembered/8").is_some());
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/9"));
    assert_eq!(app.input_text, "x");
    assert!(app.fork.selection_restore.pending.is_none());
}
