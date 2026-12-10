use serde_json::{json, Value};

use crate::{
    fork::{session::SavedReadMarker, timeline},
    ui::app::WeeChatApp,
};

use super::{
    fixtures::*,
    ui::{capture_relay_details, load, MemoryStorage, Request, SETTINGS_FIELDS},
};

const CHAT: &str = "relay/matrix.home.#room:example.org";

fn matrix_line(id: i64, second: u8, event: &str, message: &str) -> Value {
    let mut row = line(
        id,
        message,
        json!([
            "matrix_text",
            format!("matrix_id_${event}:example.org"),
            "matrix_sender_@alice:example.org",
            "nick_alice",
            "notify_none",
            "no_highlight",
        ]),
    );
    row["date"] = json!(format!("2026-12-10T08:00:{second:02}Z"));
    row["notify_level"] = json!(-1);
    row
}

fn render(app: &mut WeeChatApp, ctx: &egui::Context, focused: bool, time: f64) -> egui::FullOutput {
    render_input(app, ctx, focused, time, vec![])
}

fn render_input(app: &mut WeeChatApp, ctx: &egui::Context, focused: bool, time: f64, events: Vec<egui::Event>) -> egui::FullOutput {
    app.update_check = false;
    app.show_inline_images = false;
    app.show_link_previews = false;
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1100.0, 510.0),
            )),
            focused,
            events,
            time: Some(time),
            ..Default::default()
        },
        |ui| eframe::App::ui(app, ui, &mut frame),
    );
    output.textures_delta.clear();
    output
}

fn painted(app: WeeChatApp) -> WeeChatApp {
    let (mut app, _) = super::ui::capture_relay(app);
    let ctx = egui::Context::default();
    crate::ui::fonts::apply(&ctx, "", 0);
    for frame in 0..3 {
        render(&mut app, &ctx, true, frame as f64 * 0.1);
    }
    app
}

fn reported(app: &mut WeeChatApp, conn: &str, id: i64, position: i64) {
    let mut room = matrix_room(id);
    room["last_read_line_id"] = json!(position as f64);
    dispatch(
        app,
        conn,
        json!({"request_id": format!("_buffer_info:{id}"), "code": 200, "body": room}),
    );
}

fn saved_at(second: u8) -> (MemoryStorage, SavedReadMarker) {
    let mut app = app();
    buffers(&mut app, "relay", vec![matrix_room(7)]);
    app.select_buffer("relay/7".into());
    snapshot(
        &mut app,
        "relay",
        7,
        vec![matrix_line(7, second, "read", "read event")],
    );
    let mut app = painted(app);
    let mut storage = MemoryStorage::default();
    eframe::App::save(&mut app, &mut storage);
    (storage, app.fork.session.read_markers[CHAT].clone())
}

fn unread(app: &WeeChatApp, id: &str) -> Vec<String> {
    let boundary = timeline::visit_boundary(app, Some(id));
    let buffer = app.buffer_by_id(id).unwrap();
    buffer
        .messages
        .iter()
        .enumerate()
        .filter(|(index, line)| {
            timeline::past_visit_marker(
                boundary,
                *index,
                buffer
                    .visit_start_marker_id
                    .as_deref()
                    .and_then(|id| id.parse::<i64>().ok())
                    .is_some_and(|id| line.id.parse::<i64>().unwrap_or_default() > id),
            )
        })
        .map(|(_, line)| line.id.clone())
        .collect()
}

#[test]
fn saved_read_marker_survives_settings_round_trip() {
    let (storage, marker) = saved_at(20);
    assert_eq!(marker.event_id.as_deref(), Some("$read:example.org"));
    assert!(marker.timestamp_nanos > 0);
    assert_eq!(load(&storage).fork.session.read_markers[CHAT], marker);
}

#[test]
fn saved_read_marker_restores_after_relay_line_ids_change() {
    let (storage, _) = saved_at(20);
    let mut app = load(&storage);
    buffers(&mut app, "relay", vec![matrix_room(11)]);
    snapshot(
        &mut app,
        "relay",
        11,
        vec![
            matrix_line(7, 30, "unread", "a new event reuses the old relay ID"),
            matrix_line(31, 20, "read", "first fragment of the read event"),
            matrix_line(10, 20, "read", "second fragment of the read event"),
            matrix_line(4, 10, "old", "earlier event"),
        ],
    );
    assert_eq!(timeline::visit_boundary(&app, Some("relay/11")), Some(2));
    assert_eq!(unread(&app, "relay/11"), ["10", "7"]);
}

#[test]
fn saved_read_marker_never_moves_backwards() {
    let (storage, marker) = saved_at(30);
    let mut app = load(&storage);
    buffers(&mut app, "relay", vec![matrix_room(11)]);
    snapshot(
        &mut app,
        "relay",
        11,
        vec![matrix_line(0, 20, "old", "only older history arrived")],
    );
    assert_eq!(app.fork.session.read_markers[CHAT], marker);

    snapshot(
        &mut app,
        "relay",
        11,
        vec![matrix_line(2, 30, "ambiguous", "event in the same second")],
    );
    assert_eq!(app.fork.session.read_markers[CHAT], marker);

    snapshot(
        &mut app,
        "relay",
        11,
        vec![
            matrix_line(90, 30, "read", "previous event"),
            matrix_line(1, 30, "newer", "next event in the same second"),
        ],
    );
    let app = painted(app);
    assert_eq!(
        app.fork.session.read_markers[CHAT].event_id.as_deref(),
        Some("$newer:example.org")
    );
    assert_eq!(unread(&app, "relay/11"), ["1"]);
}

#[test]
fn saved_marker_before_loaded_page_places_divider_before_first_line() {
    let (storage, _) = saved_at(10);
    let mut app = load(&storage);
    buffers(&mut app, "relay", vec![matrix_room(7)]);
    snapshot(
        &mut app,
        "relay",
        7,
        vec![
            matrix_line(11, 30, "more", "another unread event"),
            matrix_line(7, 20, "unread", "first visible event reuses raw read ID"),
        ],
    );
    assert_eq!(timeline::visit_boundary(&app, Some("relay/7")), Some(0));
    assert_eq!(unread(&app, "relay/7"), ["7", "11"]);

    #[cfg(target_os = "linux")]
    {
        // Measure the actual label and row drawn by the chat view.
        let (mut app, _) = super::ui::capture_relay(app);
        app.update_check = false;
        app.show_inline_images = false;
        app.show_link_previews = false;
        let ctx = egui::Context::default();
        crate::ui::fonts::apply(&ctx, "", 0);
        let mut frame = eframe::Frame::_new_kittest();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 900.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| eframe::App::ui(&mut app, ui, &mut frame));
        output.textures_delta.clear();
        let position = |text| text_y(&output, text).unwrap_or_else(|| panic!("Chat did not draw {text:?}"));
        assert!(position("Unread messages") < position("first visible event reuses raw read ID"));
    }
}

#[test]
fn saved_read_markers_do_not_restore_as_cleared_buffers() {
    let (storage, _) = saved_at(10);
    let mut app = load(&storage);
    assert!(app.cleared_buffer_ids.is_empty());
    buffers(&mut app, "relay", vec![matrix_room(11)]);
    snapshot(
        &mut app,
        "relay",
        11,
        vec![matrix_line(0, 10, "read", "retained history")],
    );
    let lines = &app.buffer_by_id("relay/11").unwrap().messages;
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].message, "retained history");
    assert!(lines[0].displayed);
}

#[test]
fn legacy_read_marker_with_a_changed_relay_id_leaves_the_same_second_unread() {
    let timestamp = chrono::DateTime::parse_from_rfc3339("2026-12-10T08:00:20Z")
        .unwrap()
        .timestamp_nanos_opt()
        .unwrap();
    let storage = MemoryStorage(Some(format!(
        r#"({SETTINGS_FIELDS}last_chat_buffer_name: Some("{CHAT}"),
            read_markers: {{"{CHAT}": (line_id: "7", timestamp_nanos: {timestamp})}},)"#
    )));
    let mut app = load(&storage);
    buffers(&mut app, "relay", vec![matrix_room(11)]);
    snapshot(
        &mut app,
        "relay",
        11,
        vec![
            matrix_line(4, 10, "old", "before the marker"),
            matrix_line(0, 20, "read", "the legacy marker"),
            matrix_line(7, 30, "unread", "raw ID reused"),
        ],
    );
    assert_eq!(unread(&app, "relay/11"), ["0", "7"]);
}

#[test]
fn reading_in_weechat_advances_the_marker_only_for_that_connection() {
    let mut app = app();
    buffers(&mut app, "relay", vec![matrix_room(7), irc_channel(9)]);
    buffers(&mut app, "other", vec![matrix_room(7)]);
    app.select_buffer("relay/9".into());
    snapshot(
        &mut app,
        "relay",
        7,
        vec![matrix_line(0, 10, "read", "first connection")],
    );
    snapshot(
        &mut app,
        "other",
        7,
        vec![matrix_line(0, 10, "read", "second connection")],
    );
    app.sync_read_weechat = false;
    reported(&mut app, "relay", 7, 0);
    assert!(!app.fork.session.read_markers.contains_key(CHAT));

    app.sync_read_weechat = true;
    reported(&mut app, "relay", 7, 0);
    assert!(app.fork.session.read_markers.contains_key(CHAT));
    assert!(!app
        .fork
        .session
        .read_markers
        .contains_key("other/matrix.home.#room:example.org"));
}

#[test]
fn irc_duplicate_surviving_trim_does_not_advance_the_saved_position() {
    let mut app = app();
    buffers(&mut app, "relay", vec![irc_channel(7)]);
    let mut before = line(
        7,
        "read message",
        json!(["irc_privmsg", "notify_message", "nick_alice", "log1"]),
    );
    before["prefix"] = json!("\u{1b}[31malice\u{1b}[0m");
    snapshot(&mut app, "relay", 7, vec![before]);

    let mut app = painted(app);
    let mut storage = MemoryStorage::default();
    eframe::App::save(&mut app, &mut storage);
    let mut app = load(&storage);
    buffers(&mut app, "relay", vec![irc_channel(11)]);
    let mut unread_line = line(
        7,
        "new message",
        json!(["irc_privmsg", "notify_message", "nick_alice", "log1"]),
    );
    unread_line["date"] = json!("2026-12-10T08:00:01Z");
    let after = line(
        8,
        "read message",
        json!(["irc_privmsg", "notify_message", "nick_alice", "log1"]),
    );
    snapshot(&mut app, "relay", 11, vec![after, unread_line]);
    assert_eq!(unread(&app, "relay/11"), ["8", "7"]);
    assert_eq!(
        app.buffer_by_id("relay/11").unwrap().messages[0].message,
        "read message"
    );
}

#[test]
fn relay_report_and_local_marker_use_the_later_retained_position() {
    let (storage, _) = saved_at(20);
    let mut app = load(&storage);
    let mut room = matrix_room(7);
    room["last_read_line_id"] = json!(1.0);
    buffers(&mut app, "relay", vec![room]);
    snapshot(
        &mut app,
        "relay",
        7,
        vec![
            matrix_line(0, 20, "read", "saved from GUI"),
            matrix_line(1, 30, "terminal", "later terminal position"),
            matrix_line(2, 40, "unread", "not read yet"),
        ],
    );
    assert_eq!(unread(&app, "relay/7"), ["2"]);
    assert_eq!(
        app.fork.session.read_markers[CHAT].event_id.as_deref(),
        Some("$terminal:example.org")
    );
    reported(&mut app, "relay", 7, 0);
    assert_eq!(
        app.fork.session.read_markers[CHAT].event_id.as_deref(),
        Some("$terminal:example.org")
    );

    let mut app = load(&storage);
    app.sync_read_weechat = false;
    let mut room = matrix_room(7);
    room["last_read_line_id"] = json!(1.0);
    buffers(&mut app, "relay", vec![room]);
    snapshot(
        &mut app,
        "relay",
        7,
        vec![
            matrix_line(0, 20, "read", "saved from GUI"),
            matrix_line(1, 30, "terminal", "later terminal position"),
        ],
    );
    assert_eq!(unread(&app, "relay/7"), ["1"]);
}

#[test]
fn a_reused_relay_slot_does_not_inherit_a_previous_terminal_read() {
    let mut app = app();
    let mut room = matrix_room(7);
    room["last_read_line_id"] = json!(1);
    buffers(&mut app, "relay", vec![room]);
    snapshot(
        &mut app,
        "relay",
        7,
        vec![
            matrix_line(1, 10, "old", "terminal read this"),
            matrix_line(2, 20, "new", "unread"),
        ],
    );
    snapshot(
        &mut app,
        "relay",
        7,
        vec![
            matrix_line(30, 10, "old", "old event moved to a new slot"),
            matrix_line(1, 20, "new", "unread event reused the prior slot"),
        ],
    );
    assert_eq!(
        app.fork.session.read_markers[CHAT].event_id.as_deref(),
        Some("$old:example.org")
    );
    assert_eq!(unread(&app, "relay/7"), ["1"]);
    reported(&mut app, "relay", 7, 1);
    assert_eq!(
        app.fork.session.read_markers[CHAT].event_id.as_deref(),
        Some("$new:example.org")
    );
}

#[test]
fn future_dates_do_not_become_read_markers() {
    let mut app = app();
    buffers(&mut app, "relay", vec![matrix_room(7)]);
    let mut future = matrix_line(0, 10, "future", "corrupt future time");
    future["date"] = json!("2099-01-01T00:00:00Z");
    snapshot(&mut app, "relay", 7, vec![future]);
    let app = painted(app);
    assert!(!app.fork.session.read_markers.contains_key(CHAT));
}

#[test]
fn saved_markers_expire_and_the_map_stays_bounded() {
    let mut app = app();
    let (_, marker) = saved_at(20);
    let mut stale = marker.clone();
    stale.seen_day = Some(crate::fork::session::today() - 181);
    app.fork
        .session
        .read_markers
        .insert("old/room".into(), stale);
    let mut storage = MemoryStorage::default();
    eframe::App::save(&mut app, &mut storage);
    assert!(!load(&storage)
        .fork
        .session
        .read_markers
        .contains_key("old/room"));
    for i in 0..=crate::fork::session::MAX_READ_MARKERS {
        app.fork
            .session
            .read_markers
            .insert(format!("relay/room-{i}"), marker.clone());
    }
    eframe::App::save(&mut app, &mut storage);
    let saved = load(&storage).fork.session;
    assert!(!saved.read_markers.contains_key("old/room"));
    assert_eq!(
        saved.read_markers.len(),
        crate::fork::session::MAX_READ_MARKERS
    );
}

fn read_commands(requests: &[Request]) -> Vec<Request> {
    requests
        .iter()
        .filter(|request| matches!(request, Request::MarkRead(_) | Request::Send(_, _)))
        .cloned()
        .collect()
}

fn read_context() -> egui::Context {
    let ctx = egui::Context::default();
    crate::ui::fonts::apply(&ctx, "", 0);
    ctx
}

fn dispatch_earned_reads(app: &mut WeeChatApp, ctx: &egui::Context) {
    let now = std::time::Instant::now() + std::time::Duration::from_secs(10);
    crate::fork::read_state::sync_tick(app, ctx, now);
}

fn room_with_unread(id: i64) -> Value {
    let mut room = live_matrix_room(id);
    room["id"] = json!(id as f64);
    room["last_read_line_id"] = json!(-1);
    room["local_variables"]["room_id"] = json!(format!("!room{id}:example.org"));
    room["name"] = json!(format!("matrix.home.#room{id}:example.org"));
    room
}

fn live_message(id: i64, message: &str, highlighted: bool) -> Value {
    let mut row = matrix_line(id, id as u8, &format!("event{id}"), message);
    row["tags"] = json!([
        "matrix_text",
        format!("matrix_id_$event{id}:example.org"),
        "matrix_sender_@alice:example.org",
        "nick_alice",
        "notify_message",
    ]);
    row["notify_level"] = json!(if highlighted { 3 } else { 1 });
    row["highlight"] = json!(highlighted);
    row
}

#[test]
fn selecting_tracked_chat_earns_one_command_only_after_focused_paint() {
    for (room, row) in [
        (room_with_unread(7), live_message(1, "Unread Matrix message", true)),
        (irc_channel(7), line(1, "Unread IRC message", json!(["irc_privmsg", "notify_message", "nick_alice", "log1"]))),
    ] {
        let ctx = read_context();
        let (mut app, requests) = capture_relay_details(app());
        app.sync_read_weechat = true;
        app.follow_weechat = true;
        buffers(&mut app, "relay", vec![room, irc_channel(8)]);
        app.select_buffer_automatically("relay/8".into());
        event(&mut app, "relay", "buffer_line_added", 7, row);
        requests.lock().unwrap().clear();

        app.select_buffer("relay/7".into());
        render(&mut app, &ctx, false, 0.0);
        assert!(read_commands(&requests.lock().unwrap()).is_empty());
        assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 1);
        assert!(app.fork.session.read_markers.is_empty());

        render(&mut app, &ctx, true, 0.1);
        dispatch_earned_reads(&mut app, &ctx);
        let follow = format!("/buffer {}", app.buffer_by_id("relay/7").unwrap().full_name.split_once('/').unwrap().1);
        assert_eq!(read_commands(&requests.lock().unwrap()), [
            Request::Send("7".into(), "/buffer set hotlist -1".into()),
            Request::Send("7".into(), follow.clone()),
        ]);
        assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 0);

        requests.lock().unwrap().clear();
        app.select_buffer("relay/8".into());
        app.select_buffer("relay/7".into());
        render(&mut app, &ctx, true, 0.2);
        dispatch_earned_reads(&mut app, &ctx);
        assert_eq!(read_commands(&requests.lock().unwrap()), [Request::Send("7".into(), follow)]);
    }
}

#[test]
fn a_tail_in_search_does_not_mark_read_until_the_search_is_cleared() {
    let ctx = read_context();
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    buffers(&mut app, "relay", vec![room_with_unread(7)]);
    for id in 1..=10 {
        let text = if id == 10 { "unique search hit" } else { "skipped row" };
        event(&mut app, "relay", "buffer_line_added", 7, live_message(id, text, false));
    }
    app.select_buffer_automatically("relay/7".into());
    app.search_text = "unique".into();
    for i in 0..3 {
        render(&mut app, &ctx, true, 0.1 * f64::from(i));
    }
    dispatch_earned_reads(&mut app, &ctx);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 10);
    assert!(app.fork.session.read_markers.is_empty());
    assert!(read_commands(&requests.lock().unwrap()).is_empty());

    app.search_text.clear();
    for i in 3..6 {
        render(&mut app, &ctx, true, 0.1 * f64::from(i));
    }
    dispatch_earned_reads(&mut app, &ctx);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 0);
    assert_eq!(read_commands(&requests.lock().unwrap()), [Request::Send("7".into(), "/buffer set hotlist -1".into())]);
}

#[test]
fn focused_paint_earns_one_debounced_update_per_room() {
    let ctx = read_context();
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    buffers(&mut app, "relay", vec![room_with_unread(7), room_with_unread(8)]);
    for (i, id) in [7, 8].into_iter().enumerate() {
        event(&mut app, "relay", "buffer_line_added", id, live_message(1, "Unread message", false));
        app.select_buffer_automatically(format!("relay/{id}"));
        render(&mut app, &ctx, true, i as f64 * 0.1);
        assert_eq!(app.buffer_by_id(&format!("relay/{id}")).unwrap().unread_count, 0);
    }
    assert!(read_commands(&requests.lock().unwrap()).is_empty());
    dispatch_earned_reads(&mut app, &ctx);
    dispatch_earned_reads(&mut app, &ctx);
    let mut marked: Vec<_> = read_commands(&requests.lock().unwrap()).into_iter().map(|request| match request {
        Request::Send(id, command) if command == "/buffer set hotlist -1" => id,
        other => panic!("unexpected command: {other:?}"),
    }).collect();
    marked.sort();
    assert_eq!(marked, ["7", "8"]);
}

#[test]
fn a_buffer_list_fallback_to_an_untracked_irc_server_keeps_upstream_selection() {
    let ctx = read_context();
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    app.follow_weechat = true;
    let mut server = irc_channel(8);
    server["name"] = json!("irc.server.libera");
    server["local_variables"]["type"] = json!("server");
    buffers(&mut app, "relay", vec![room_with_unread(7), server.clone()]);
    app.select_buffer("relay/7".into());
    event(&mut app, "relay", "buffer_line_added", 8, line(1, "Server message", json!(["irc_001", "irc_numeric"])));
    let buffer = app.buffer_by_id_mut("relay/8").unwrap();
    buffer.unread_count = 1;
    buffer.activity = crate::relay::models::BufferActivity::Message;
    requests.lock().unwrap().clear();
    buffers(&mut app, "relay", vec![server]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/8"));
    assert_eq!(app.buffer_by_id("relay/8").unwrap().unread_count, 0);
    assert_eq!(app.buffer_by_id("relay/8").unwrap().activity, crate::relay::models::BufferActivity::None);
    let upstream = [Request::MarkRead("8".into()), Request::Send("8".into(), "/buffer irc.server.libera".into())];
    assert_eq!(read_commands(&requests.lock().unwrap()), upstream);

    app.read_sync_due = Some(std::time::Instant::now());
    app.read_sync_tick(&ctx, false);
    assert!(app.read_sync_due.is_none());
    app.read_sync_tick(&ctx, true);
    assert_eq!(read_commands(&requests.lock().unwrap()), upstream);
}

#[test]
fn a_weechat_filtered_tail_only_requires_paint_when_the_filter_is_shown() {
    for show_filtered in [true, false] {
        let ctx = read_context();
        let (mut app, _) = capture_relay_details(app());
        app.sync_read_weechat = true;
        app.show_filtered_lines = show_filtered;
        buffers(&mut app, "relay", vec![room_with_unread(7)]);
        let mut hidden = live_message(2, "WeeChat hid this row", false);
        hidden["displayed"] = json!(false);
        snapshot(&mut app, "relay", 7, vec![live_message(1, "Visible line", false), hidden]);
        let output = render(&mut app, &ctx, true, 0.0);
        assert_eq!(text_y(&output, "WeeChat hid this row").is_some(), show_filtered);
        assert_eq!(app.buffer_by_id("relay/7").unwrap().last_read_id.as_deref(), Some("2"));
    }
}

#[test]
fn an_earned_update_cannot_be_sent_to_a_replacement_socket() {
    use std::sync::atomic::Ordering;

    let ctx = read_context();
    let (mut app, batches, socket) = super::ui::capture_matrix_batches(app());
    app.sync_read_weechat = true;
    buffers(&mut app, "relay", vec![room_with_unread(7)]);
    event(&mut app, "relay", "buffer_line_added", 7, live_message(1, "First socket", false));
    render(&mut app, &ctx, true, 0.0);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().last_read_id.as_deref(), Some("1"));
    socket.store(2, Ordering::Relaxed);
    dispatch_earned_reads(&mut app, &ctx);
    assert!(batches.lock().unwrap().is_empty());
}

#[test]
fn clearing_a_badge_on_focused_paint_requests_one_repaint() {
    let ctx = read_context();
    let (mut app, _) = capture_relay_details(app());
    app.sync_read_weechat = false;
    buffers(&mut app, "relay", vec![room_with_unread(7)]);
    event(&mut app, "relay", "buffer_line_added", 7, live_message(1, "Unread message", false));
    let line = app.buffer_by_id("relay/7").unwrap().messages[0].clone();
    let frame = |app: &mut WeeChatApp, paint| {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let rect = ui.label(&line.message).rect;
            if paint {
                crate::fork::read_state::observe_row(app, Some("relay/7"), ui, 0, &line, rect);
            }
            crate::fork::read_state::finish_frame(app, &ctx);
        });
        output.textures_delta.clear();
        output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
    };
    for _ in 0..5 {
        frame(&mut app, false);
    }
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 1);
    assert_eq!(frame(&mut app, true), std::time::Duration::ZERO);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 0);
    // egui keeps one extra frame for an immediate repaint.
    frame(&mut app, true);
    assert_eq!(frame(&mut app, true), std::time::Duration::MAX);
}

#[test]
fn selected_matrix_mention_counts_until_its_row_is_painted_or_reported_read() {
    let ctx = read_context();
    let (mut app, _) = capture_relay_details(app());
    app.show_mentions = true;
    app.sync_read_weechat = true;
    buffers(&mut app, "relay", vec![matrix_room(7)]);
    app.select_buffer_automatically("relay/7".into());
    event(&mut app, "relay", "buffer_line_added", 7, live_message(1, "First highlight", true));
    render(&mut app, &ctx, false, 0.0);
    assert_eq!(app.mentions.unseen, 1);
    app.search_text = "first".into();
    event(&mut app, "relay", "buffer_line_added", 7, live_message(2, "Second highlight", true));
    render(&mut app, &ctx, true, 0.1);
    assert_eq!(app.mentions.unseen, 1);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 2);
    reported(&mut app, "relay", 7, 2);
    assert_eq!(app.mentions.unseen, 0);
}

#[test]
fn a_late_timestamp_rearms_the_visible_tail_without_needing_its_own_paint() {
    let ctx = read_context();
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    let mut room = matrix_room(7);
    room["last_read_line_id"] = json!(80);
    buffers(&mut app, "relay", vec![room]);
    let mut history: Vec<_> = (1..80)
        .map(|id| matrix_line(id, 20, &format!("history{id}"), "Retained history"))
        .collect();
    history.push(matrix_line(80, 30, "read", "Already read"));
    snapshot(&mut app, "relay", 7, history);
    for i in 0..3 {
        render(&mut app, &ctx, false, f64::from(i) * 0.1);
    }
    let mut late = live_message(81, "Delayed earlier message", false);
    late["date"] = json!("2026-12-10T08:00:10Z");
    event(&mut app, "relay", "buffer_line_added", 7, late);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 1);
    let output = render(&mut app, &ctx, true, 0.3);
    assert!(text_rect(&output, "Already read").is_some());
    assert!(text_rect(&output, "Delayed earlier message").is_none());
    dispatch_earned_reads(&mut app, &ctx);
    assert_eq!(app.fork.session.read_markers[CHAT].line_id, "80");
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 0);
    assert_eq!(
        read_commands(&requests.lock().unwrap()),
        [Request::Send("7".into(), "/buffer set hotlist -1".into())],
    );
}

#[test]
fn a_refresh_cannot_repeat_the_command_for_an_already_dispatched_position() {
    let ctx = read_context();
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    buffers(&mut app, "relay", vec![room_with_unread(7)]);
    let row = matrix_line(1, 10, "original", "Original tail");
    event(&mut app, "relay", "buffer_line_added", 7, live_message(1, "Original tail", false));
    snapshot(&mut app, "relay", 7, vec![row.clone()]);
    render(&mut app, &ctx, true, 0.0);
    dispatch_earned_reads(&mut app, &ctx);
    assert_eq!(read_commands(&requests.lock().unwrap()).len(), 1);

    snapshot(&mut app, "relay", 7, vec![]);
    snapshot(&mut app, "relay", 7, vec![row]);
    render(&mut app, &ctx, true, 0.1);
    crate::fork::read_state::sync_tick(
        &mut app, &ctx, std::time::Instant::now() + std::time::Duration::from_secs(20),
    );
    assert_eq!(read_commands(&requests.lock().unwrap()).len(), 1);

    let mut next = live_message(2, "New live row", false);
    next["date"] = json!("2026-12-10T08:00:20Z");
    event(&mut app, "relay", "buffer_line_added", 7, next);
    render(&mut app, &ctx, true, 0.2);
    crate::fork::read_state::sync_tick(
        &mut app, &ctx, std::time::Instant::now() + std::time::Duration::from_secs(30),
    );
    assert_eq!(read_commands(&requests.lock().unwrap()).len(), 2);
}

fn text_rect(output: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
    fn find(shape: &egui::Shape, text: &str, clip: egui::Rect) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Text(shape) if shape.galley.text().contains(text) => {
                let rect = shape.galley.rect.translate(shape.pos.to_vec2());
                clip.intersects(rect).then_some(rect)
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, text, clip)),
            _ => None,
        }
    }
    output.shapes.iter().find_map(|shape| find(&shape.shape, text, shape.clip_rect))
}

fn text_y(output: &egui::FullOutput, text: &str) -> Option<f32> {
    text_rect(output, text).map(|rect| rect.top())
}

fn wheel(delta: f32) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(egui::pos2(480.0, 240.0)),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, delta),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}

#[test]
fn two_hundred_irc_rows_clear_at_the_painted_tail_and_keep_the_visit_divider() {
    let ctx = read_context();
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    buffers(&mut app, "relay", vec![irc_channel(7), irc_channel(8)]);
    app.select_buffer("relay/8".into());
    let rows: Vec<_> = (1..=200).map(|id| {
        line(id, &format!("IRC unread {id:03}"), json!(["irc_privmsg", "notify_message", "nick_alice", "log1"]))
    }).collect();
    for row in &rows {
        event(&mut app, "relay", "buffer_line_added", 7, row.clone());
    }
    app.select_buffer_automatically("relay/7".into());
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 200);
    for i in 0..3 {
        render(&mut app, &ctx, false, f64::from(i) * 0.1);
    }
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 200);
    dispatch_earned_reads(&mut app, &ctx);
    assert!(read_commands(&requests.lock().unwrap()).is_empty());

    // Leave and return with a remembered scroll offset near the top of the visit.
    app.chat_view_start = None;
    render_input(&mut app, &ctx, false, 0.3, wheel(12000.0));
    for i in 4..9 {
        render(&mut app, &ctx, false, f64::from(i) * 0.1);
    }
    assert!(!app.chat_positions["relay/7"].1);
    app.select_buffer("relay/8".into());
    render(&mut app, &ctx, true, 0.9);
    app.select_buffer("relay/7".into());
    let output = render(&mut app, &ctx, true, 1.0);
    assert!(text_y(&output, "IRC unread 200").is_none());
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 200);
    assert!(text_y(&output, "Unread messages").unwrap() < text_y(&output, "IRC unread 001").unwrap());

    render_input(&mut app, &ctx, true, 1.1, wheel(-12000.0));
    for i in 12..17 {
        render(&mut app, &ctx, true, f64::from(i) * 0.1);
    }
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 0);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().last_read_id.as_deref(), Some("200"));
    dispatch_earned_reads(&mut app, &ctx);
    assert_eq!(read_commands(&requests.lock().unwrap()), [Request::Send("7".into(), "/buffer set hotlist -1".into())]);

    render_input(&mut app, &ctx, true, 1.7, wheel(12000.0));
    for i in 18..22 {
        render(&mut app, &ctx, true, f64::from(i) * 0.1);
    }
    app.select_buffer("relay/7".into());
    let output = render(&mut app, &ctx, true, 2.2);
    assert!(text_y(&output, "Unread messages").unwrap() < text_y(&output, "IRC unread 001").unwrap());
}

#[test]
fn focus_loss_in_selection_frame_cannot_earn_a_read_but_prior_focused_paint_can() {
    let ctx = read_context();
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    let mut target = irc_channel(7);
    target["name"] = json!("irc.libera.#focus-target");
    target["short_name"] = json!("#focus-target");
    buffers(&mut app, "relay", vec![irc_channel(8), target]);
    app.select_buffer("relay/8".into());
    event(&mut app, "relay", "buffer_line_added", 7,
        line(1, "Unread on focus loss", json!(["irc_privmsg", "notify_message", "nick_alice", "log1"])));

    let output = render(&mut app, &ctx, true, 0.0);
    let pos = text_rect(&output, "#focus-target").unwrap().center();
    let button = |pressed| egui::Event::PointerButton {
        pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
    };
    render_input(&mut app, &ctx, true, 0.01, vec![egui::Event::PointerMoved(pos), button(true)]);
    // Let the focus event contradict the snapshot to exercise the guard across
    // layout passes as well as a click delivered in the same frame.
    render_input(&mut app, &ctx, true, 0.02, vec![button(false), egui::Event::WindowFocused(false)]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/7"));
    dispatch_earned_reads(&mut app, &ctx);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 1);
    assert!(read_commands(&requests.lock().unwrap()).is_empty());

    render_input(&mut app, &ctx, true, 0.1, vec![egui::Event::WindowFocused(true)]);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 0);
    render_input(&mut app, &ctx, false, 0.2, vec![egui::Event::WindowFocused(false)]);
    dispatch_earned_reads(&mut app, &ctx);
    assert_eq!(read_commands(&requests.lock().unwrap()), [Request::Send("7".into(), "/buffer set hotlist -1".into())]);
}

#[test]
fn ten_read_chats_only_follow_once_after_paint_and_live_unread_rearms() {
    for follow in [false, true] {
        let ctx = read_context();
        let (mut app, requests) = capture_relay_details(app());
        app.sync_read_weechat = true;
        app.follow_weechat = follow;
        buffers(&mut app, "relay", (7..17).map(room_with_unread).collect());
        for id in 7..17 {
            snapshot(&mut app, "relay", id, vec![matrix_line(1, 1, "existing", "Existing history")]);
            app.select_buffer_automatically(format!("relay/{id}"));
            requests.lock().unwrap().clear();
            let time = (id - 7) as f64;
            render(&mut app, &ctx, false, time);
            dispatch_earned_reads(&mut app, &ctx);
            assert!(read_commands(&requests.lock().unwrap()).is_empty());
            render(&mut app, &ctx, true, time + 0.1);
            dispatch_earned_reads(&mut app, &ctx);
            render(&mut app, &ctx, true, time + 0.2);
            dispatch_earned_reads(&mut app, &ctx);
            let expected = follow.then(|| Request::Send(id.to_string(), format!("/buffer matrix.home.#room{id}:example.org")));
            assert_eq!(read_commands(&requests.lock().unwrap()), expected.into_iter().collect::<Vec<_>>());
        }
        requests.lock().unwrap().clear();
        event(&mut app, "relay", "buffer_line_added", 16, live_message(2, "New unread", false));
        render(&mut app, &ctx, true, 10.0);
        render(&mut app, &ctx, true, 10.1);
        dispatch_earned_reads(&mut app, &ctx);
        assert_eq!(read_commands(&requests.lock().unwrap()), [Request::Send("16".into(), "/buffer set hotlist -1".into())]);
    }
}

#[test]
fn a_new_unpainted_tail_cancels_a_debounced_read_even_after_leaving() {
    let ctx = read_context();
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    app.follow_weechat = true;
    buffers(&mut app, "relay", vec![room_with_unread(7), room_with_unread(8)]);
    event(&mut app, "relay", "buffer_line_added", 7, live_message(1, "First tail", false));
    render(&mut app, &ctx, true, 0.0);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 0);
    app.select_buffer("relay/8".into());
    event(&mut app, "relay", "buffer_line_added", 7, live_message(2, "Unseen tail", false));
    dispatch_earned_reads(&mut app, &ctx);
    assert!(read_commands(&requests.lock().unwrap()).is_empty());
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 1);
    app.select_buffer("relay/7".into());
    render(&mut app, &ctx, true, 0.1);
    app.select_buffer("relay/8".into());
    dispatch_earned_reads(&mut app, &ctx);
    assert_eq!(read_commands(&requests.lock().unwrap()), [Request::Send("7".into(), "/buffer set hotlist -1".into())]);
}

#[test]
fn editing_an_older_row_preserves_an_earned_clear_after_leaving() {
    let ctx = read_context();
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    buffers(&mut app, "relay", vec![room_with_unread(7), room_with_unread(8)]);
    event(&mut app, "relay", "buffer_line_added", 7, live_message(1, "Earlier message", false));
    event(&mut app, "relay", "buffer_line_added", 7, live_message(2, "Painted tail", false));
    render(&mut app, &ctx, true, 0.0);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 0);
    app.select_buffer("relay/8".into());
    event(&mut app, "relay", "buffer_line_data_changed", 7, live_message(1, "Edited earlier message", false));
    assert_eq!(app.buffer_by_id("relay/7").unwrap().messages[0].plain_message, "Edited earlier message");
    dispatch_earned_reads(&mut app, &ctx);
    assert_eq!(read_commands(&requests.lock().unwrap()), [Request::Send("7".into(), "/buffer set hotlist -1".into())]);
}

#[test]
fn local_echo_and_local_notice_after_the_relay_tail_do_not_block_reading() {
    let ctx = read_context();
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    buffers(&mut app, "relay", vec![irc_channel(7)]);
    event(&mut app, "relay", "buffer_line_added", 7,
        line(1, "Relay message", json!(["irc_privmsg", "notify_message", "nick_alice", "log1"])));
    let mut echo = app.buffer_by_id("relay/7").unwrap().messages[0].clone();
    echo.id = "pending-1".into();
    std::sync::Arc::make_mut(&mut app.buffer_by_id_mut("relay/7").unwrap().messages).push_back(echo);
    app.local_info("relay/7", "Local notice");
    render(&mut app, &ctx, true, 0.0);
    dispatch_earned_reads(&mut app, &ctx);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().last_read_id.as_deref(), Some("1"));
    assert_eq!(read_commands(&requests.lock().unwrap()), [Request::Send("7".into(), "/buffer set hotlist -1".into())]);
}

#[test]
fn an_evicted_highlight_clears_with_the_tail_on_paint_or_a_relay_report() {
    for terminal in [false, true] {
        let ctx = read_context();
        let (mut app, _) = capture_relay_details(app());
        app.show_mentions = true;
        app.sync_read_weechat = true;
        let mut room = room_with_unread(7);
        buffers(&mut app, "relay", vec![room.clone()]);
        event(&mut app, "relay", "buffer_line_added", 7, live_message(1, "Evicted highlight", true));
        snapshot(&mut app, "relay", 7, vec![matrix_line(2, 2, "retained", "Retained tail")]);
        assert_eq!(app.mentions.unseen, 1);
        if terminal {
            room["last_read_line_id"] = json!(3.0);
            dispatch(&mut app, "relay", json!({"request_id": "_buffer_info:7", "code": 200, "body": room}));
        } else {
            render(&mut app, &ctx, true, 0.0);
        }
        assert_eq!(app.mentions.unseen, 0);
        assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 0);
    }
}

#[tokio::test]
async fn an_earned_read_batch_is_stale_at_the_writer_after_reconnect() {
    use crate::fork::matrix::upload::InputError;

    let ctx = read_context();
    let (mut app, batches, _) = super::ui::capture_matrix_batches(app());
    app.sync_read_weechat = true;
    app.follow_weechat = true;
    buffers(&mut app, "relay", vec![room_with_unread(7)]);
    event(&mut app, "relay", "buffer_line_added", 7, live_message(1, "Read on first socket", false));
    render(&mut app, &ctx, true, 0.0);
    dispatch_earned_reads(&mut app, &ctx);
    let mut batch = batches.lock().unwrap().pop().expect("earned read batch");
    assert_eq!(batch.commands, ["/buffer set hotlist -1", "/buffer matrix.home.#room7:example.org"]);
    let (sent, receipt) = tokio::sync::oneshot::channel();
    batch.sent = sent;
    let mut wire = Vec::new();
    let mut sink = futures_util::sink::unfold(&mut wire, |wire: &mut Vec<_>, frame| {
        wire.push(frame);
        std::future::ready(Ok(wire))
    });
    batch.write(2, &mut sink).await.unwrap();
    assert!(wire.is_empty());
    assert!(matches!(receipt.await.unwrap(), Err(InputError::Stale)));
}

#[test]
fn opening_two_hundred_unread_rows_focused_at_bottom_earns_one_clear() {
    let ctx = read_context();
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    buffers(&mut app, "relay", vec![irc_channel(8), irc_channel(7)]);
    app.select_buffer("relay/8".into());
    for id in 1..=200 {
        event(&mut app, "relay", "buffer_line_added", 7,
            line(id, &format!("IRC row {id:03}"), json!(["irc_privmsg", "notify_message", "nick_alice", "log1"])));
    }
    app.select_buffer("relay/7".into());
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 200);
    for i in 0..4 {
        render(&mut app, &ctx, true, f64::from(i) * 0.1);
    }
    let output = render(&mut app, &ctx, true, 0.4);
    assert!(text_rect(&output, "IRC row 200").is_some());
    assert!(text_rect(&output, "IRC row 001").is_none());
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 0);
    dispatch_earned_reads(&mut app, &ctx);
    assert_eq!(read_commands(&requests.lock().unwrap()), [Request::Send("7".into(), "/buffer set hotlist -1".into())]);
}

#[test]
fn dispatch_rechecks_the_current_tail_even_if_a_snapshot_reuses_the_wire_slot() {
    let ctx = read_context();
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    buffers(&mut app, "relay", vec![room_with_unread(7), room_with_unread(8)]);
    let original = live_message(1, "Painted tail", false);
    event(&mut app, "relay", "buffer_line_added", 7, original.clone());
    render(&mut app, &ctx, true, 0.0);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().last_read_id.as_deref(), Some("1"));
    app.select_buffer("relay/8".into());
    snapshot(&mut app, "relay", 7, vec![live_message(2, "New unseen tail", false), original]);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().messages.back().unwrap().id, "2");
    dispatch_earned_reads(&mut app, &ctx);
    assert!(read_commands(&requests.lock().unwrap()).is_empty());
}

#[test]
fn a_polled_hotlist_entry_earns_a_clear_without_a_local_badge() {
    let ctx = read_context();
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    buffers(&mut app, "relay", vec![room_with_unread(7), room_with_unread(8)]);
    snapshot(&mut app, "relay", 7, vec![matrix_line(1, 1, "existing", "Existing history")]);
    let hotlist = json!({"request_id": "_hotlist_poll", "code": 200, "body": [
        {"buffer_id": 7.0, "priority": 3, "count": [0, 0, 0, 1]}
    ]});
    dispatch(&mut app, "relay", hotlist.clone());
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 0);
    render(&mut app, &ctx, true, 0.0);
    app.select_buffer("relay/8".into());
    dispatch(&mut app, "relay", hotlist);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 0);
    dispatch_earned_reads(&mut app, &ctx);
    assert_eq!(read_commands(&requests.lock().unwrap()), [Request::Send("7".into(), "/buffer set hotlist -1".into())]);
}

#[test]
fn jumping_away_does_not_read_a_tail_painted_before_the_scroll() {
    let ctx = read_context();
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    buffers(&mut app, "relay", vec![irc_channel(7)]);
    for id in 1..=60 {
        event(&mut app, "relay", "buffer_line_added", 7,
            line(id, &format!("Jump row {id:02}"), json!(["irc_privmsg", "notify_message", "nick_alice", "log1"])));
    }
    for i in 0..4 {
        render(&mut app, &ctx, false, f64::from(i) * 0.1);
    }
    assert!(text_rect(&render(&mut app, &ctx, false, 0.4), "Jump row 60").is_some());
    app.show_line("relay/7".into(), "1".into());
    let output = render(&mut app, &ctx, true, 0.5);
    assert!(text_rect(&output, "Jump row 60").is_some());
    dispatch_earned_reads(&mut app, &ctx);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 60);
    assert!(read_commands(&requests.lock().unwrap()).is_empty());
}

#[test]
fn a_new_matrix_login_starts_its_own_visit_even_with_a_legacy_marker() {
    use crate::fork::read_state::{current_boundary, marker_key, visit_boundary};

    let ctx = read_context();
    let (mut app, _) = capture_relay_details(app());
    app.sync_read_weechat = true;
    app.show_mentions = true;
    let id = "relay/7";
    let first = "@first:example.org";
    let second = "@second:example.org";
    let room = room_with_unread(7);
    let row = matrix_line(1, 1, "event1", "Retained message");
    buffers(&mut app, "relay", vec![room.clone(), super::account_lifecycle::server(first)]);
    app.select_buffer(id.into());
    snapshot(&mut app, "relay", 7, vec![row.clone()]);
    render(&mut app, &ctx, true, 0.0);
    let buffer = app.buffer_by_id(id).unwrap();
    let first_key = marker_key(&app.fork.matrix, buffer).into_owned();
    let legacy_key = buffer.full_name.clone();
    assert_eq!(first_key, format!("{legacy_key}\0{first}"));
    let first_marker = app.fork.session.read_markers[&first_key].clone();
    app.fork.session.read_markers.insert(legacy_key.clone(), first_marker.clone());

    event(&mut app, "relay", "buffer_line_added", 7, live_message(2, "First login highlight", true));
    assert_eq!(app.mentions.unseen, 1);

    event(&mut app, "relay", "buffer_localvar_changed", 1, super::account_lifecycle::server(second));
    assert_eq!(app.mentions.unseen, 0);
    snapshot(&mut app, "relay", 7, vec![row.clone()]);
    let buffer = app.buffer_by_id(id).unwrap();
    assert_eq!(current_boundary(&app, buffer), 0);
    assert_eq!(visit_boundary(&app, buffer), Some(0));
    let second_key = marker_key(&app.fork.matrix, buffer).into_owned();
    assert_eq!(second_key, format!("{legacy_key}\0{second}"));
    assert!(!app.fork.session.read_markers.contains_key(&second_key));

    let mut info = room;
    info["last_read_line_id"] = json!(1.0);
    dispatch(&mut app, "relay", json!({"request_id": "_buffer_info:7", "code": 200, "body": info}));
    let buffer = app.buffer_by_id(id).unwrap();
    assert_eq!(current_boundary(&app, buffer), 1);
    assert_eq!(visit_boundary(&app, buffer), Some(0));
    assert_eq!(app.fork.session.read_markers[&second_key].line_id, "1");
    assert_eq!(app.fork.session.read_markers[&first_key], first_marker);

    event(&mut app, "relay", "buffer_localvar_changed", 1, super::account_lifecycle::server(""));
    snapshot(&mut app, "relay", 7, vec![row]);
    let buffer = app.buffer_by_id(id).unwrap();
    assert_eq!(marker_key(&app.fork.matrix, buffer), legacy_key);
    assert_eq!(visit_boundary(&app, buffer), Some(1));
}

#[test]
fn a_replaced_login_cannot_apply_a_stale_read_report_or_reuse_an_earned_batch() {
    use std::sync::atomic::Ordering;

    use crate::{
        fork::ui::event_queue::{dispatch as queue_event, forward_response, EventSource},
        relay::backend::BackendEvent,
    };

    let ctx = read_context();
    let (mut app, batches, socket) = super::ui::capture_matrix_batches(app());
    app.sync_read_weechat = true;
    app.follow_weechat = true;
    let handle = app.connections[0].client.relay_event_session().unwrap().clone();
    let first = handle.open();
    socket.store(first, Ordering::Relaxed);
    let source = EventSource::new("relay".into(), Some(handle.clone()));
    queue_event(&mut app, source.clone(), BackendEvent::_WeeChatSocket(first));
    buffers(&mut app, "relay", vec![room_with_unread(7), super::account_lifecycle::server("@first:example.org")]);
    app.select_buffer("relay/7".into());
    event(&mut app, "relay", "buffer_line_added", 7, live_message(1, "First login", false));
    render(&mut app, &ctx, true, 0.0);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().last_read_id.as_deref(), Some("1"));

    let second = handle.open();
    socket.store(second, Ordering::Relaxed);
    dispatch_earned_reads(&mut app, &ctx);
    assert!(batches.lock().unwrap().is_empty(), "paint on the old socket cannot earn a write on the replacement");

    queue_event(&mut app, source.clone(), BackendEvent::Connected);
    queue_event(&mut app, source.clone(), BackendEvent::_WeeChatSocket(second));
    let mut room = room_with_unread(7);
    buffers(&mut app, "relay", vec![room.clone(), super::account_lifecycle::server("@second:example.org")]);
    app.select_buffer("relay/7".into());
    event(&mut app, "relay", "buffer_line_added", 7, live_message(1, "Second login reused slot", true));

    let before = app.buffer_by_id("relay/7").unwrap().last_read_id.clone();
    room["last_read_line_id"] = json!(1.0);
    let stale = serde_json::from_value(json!({
        "request_id": "_buffer_info:7", "code": 200, "body": room,
    })).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    forward_response(&tx, stale, first);
    queue_event(&mut app, source, rx.try_recv().unwrap());
    assert_eq!(app.buffer_by_id("relay/7").unwrap().last_read_id, before);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 1);

    render(&mut app, &ctx, true, 0.1);
    dispatch_earned_reads(&mut app, &ctx);
    let mut captured = batches.lock().unwrap();
    assert_eq!(captured.len(), 1);
    let batch = captured.pop().unwrap();
    assert_eq!(batch.session, second);
    assert_eq!(batch.buffer_id, 7);
    assert_eq!(batch.commands, ["/buffer set hotlist -1", "/buffer matrix.home.#room7:example.org"]);
}
