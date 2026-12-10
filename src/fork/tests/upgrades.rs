use serde_json::{json, Value};

use crate::fork::{
    tests::{
        fixtures::*,
        ui::{capture_relay_details, load, MemoryStorage, Request, SETTINGS_FIELDS},
    },
    ui::sidebar,
};
use crate::relay::models::BufferActivity;
use crate::ui::app::WeeChatApp;

const OLD: &str = "!old:example.org";
const NEW: &str = "!new:example.org";
const LATEST: &str = "!latest:example.org";

fn room(id: i64, account: &str, room_id: &str, predecessor: &str, replacement: &str) -> Value {
    let mut obj = matrix_room(id);
    obj["name"] = json!(format!("matrix.{account}.room{id}"));
    obj["short_name"] = json!(format!("Room {id}"));
    obj["type"] = json!("formatted");
    let vars = &mut obj["local_variables"];
    vars["server"] = json!(account);
    vars["room_id"] = json!(room_id);
    vars["alias"] = json!("");
    vars["matrix_predecessor_room_id"] = json!(predecessor);
    vars["matrix_replacement_room_id"] = json!(replacement);
    obj
}

fn visible(app: &WeeChatApp, id: &str) -> bool {
    sidebar::visible(app, app.buffer_by_id(id).unwrap())
}

#[test]
fn tombstone_stays_selectable_until_successor_then_follows_with_unread_intact() {
    let (mut app, requests) = capture_relay_details(app());
    app.sync_read_weechat = true;
    app.follow_weechat = true;
    app.show_mentions = false;
    buffers(
        &mut app,
        "relay",
        vec![irc_channel(1), room(2, "home", OLD, "", NEW)],
    );
    assert!(visible(&app, "relay/2"));
    app.select_buffer_automatically("relay/1".into());
    let old_number = 1 + app.buffers.iter().position(|b| b.id == "relay/2").unwrap();
    app.jump_buffer_by_number(old_number);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/2"));
    app.select_buffer_automatically("relay/1".into());
    app.cleared_buffer_ids.remove("relay/2");
    dispatch(
        &mut app,
        "relay",
        json!({
            "request_id": "_hotlist_poll", "code": 200, "body": [
                {"buffer_id": 2.0_f64, "priority": 3, "count": [0, 2, 0, 1]}
            ]
        }),
    );
    app.select_buffer_automatically("relay/2".into());
    let mut successor = room(3, "home", NEW, OLD, NEW);
    successor["id"] = json!(3.0_f64);
    requests.lock().unwrap().clear();
    event(&mut app, "relay", "buffer_opened", 3, successor);
    assert!(!visible(&app, "relay/2"));
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/3"));
    assert!(!app.cleared_buffer_ids.contains("relay/3"));
    assert!(requests
        .lock()
        .unwrap()
        .iter()
        .all(|request| matches!(request, Request::Selection(_, _))));
    let current = app.buffer_by_id("relay/3").unwrap();
    assert_eq!(current.unread_count, 0);
    assert_eq!(sidebar::unread(&app, current), 3);
    assert_eq!(sidebar::activity(&app, current), BufferActivity::Highlight);
    assert_eq!(app.buffer_by_id("relay/2").unwrap().unread_count, 3);

    app.cycle_buffer(1);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/1"));
    app.jump_next_unread();
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/3"));
    requests.lock().unwrap().clear();
    app.input_text = "After the upgrade".into();
    app.send_current_message();
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send("3".into(), "After the upgrade".into())]
    );

    event(&mut app, "relay", "buffer_closed", 3, Value::Null);
    assert!(visible(&app, "relay/2"));
}

#[test]
fn successor_side_edges_follow_the_chain_and_restore_the_remembered_chat() {
    let saved = "relay/matrix.home.room2";
    let mut app = load(&MemoryStorage(Some(format!(
        r#"({SETTINGS_FIELDS}last_chat_buffer_name: Some("{saved}"),)"#
    ))));
    buffers(&mut app, "other", vec![irc_channel(1)]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("other/1"));
    assert_eq!(app.fork.selection_restore.pending.as_deref(), Some(saved));
    buffers(
        &mut app,
        "relay",
        vec![
            irc_channel(1),
            room(4, "home", LATEST, NEW, ""),
            room(3, "home", NEW, OLD, LATEST),
            room(2, "home", OLD, "", ""),
        ],
    );
    assert!(!visible(&app, "relay/2"));
    assert!(!visible(&app, "relay/3"));
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/4"));
    assert_eq!(
        app.fork.session.last_chat_buffer_name.as_deref(),
        Some("relay/matrix.home.room4")
    );
    assert!(app.fork.selection_restore.pending.is_none());
}

#[test]
fn upgrade_edges_require_exact_room_ids_in_the_same_account_and_connection() {
    let mut app = app();
    buffers(&mut app, "other", vec![room(3, "home", NEW, OLD, "")]);
    buffers(
        &mut app,
        "relay",
        vec![
            room(2, "home", OLD, "", NEW),
            room(3, "work", NEW, OLD, ""),
            room(4, "work", OLD, "", NEW),
            room(5, "home", LATEST, "", "!new"),
        ],
    );
    assert!(visible(&app, "relay/2"));
    assert!(!visible(&app, "relay/4"));
    event(
        &mut app,
        "relay",
        "buffer_opened",
        6,
        room(6, "home", NEW, OLD, ""),
    );
    assert!(!visible(&app, "relay/2"));
    assert!(visible(&app, "relay/5"));
    assert_eq!(app.fork.matrix.upgrade_target("relay/2"), Some("relay/6"));
    assert_eq!(app.fork.matrix.upgrade_target("relay/4"), Some("relay/3"));
}

#[test]
fn replacement_cycles_leave_the_rooms_selectable_and_metadata_updates_rebuild_routes() {
    let mut app = app();
    buffers(
        &mut app,
        "relay",
        vec![room(2, "home", OLD, "", NEW), room(3, "home", NEW, "", OLD)],
    );
    assert!(visible(&app, "relay/2"));
    assert!(visible(&app, "relay/3"));
    app.select_buffer("relay/2".into());
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/2"));
    dispatch(
        &mut app,
        "relay",
        json!({
            "request_id": "_buffer_info:3", "code": 200, "body": room(3, "home", NEW, "", "")
        }),
    );
    assert!(!visible(&app, "relay/2"));
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/3"));
}

#[test]
fn upgrades_do_not_affect_irc_relay_navigation_or_send() {
    let (mut app, requests) = capture_relay_details(app());
    let mut irc = irc_channel(1);
    irc["local_variables"]["room_id"] = json!(OLD);
    irc["local_variables"]["matrix_replacement_room_id"] = json!(NEW);
    buffers(
        &mut app,
        "relay",
        vec![irc, room(2, "libera", NEW, OLD, "")],
    );
    assert!(visible(&app, "relay/1"));
    app.jump_buffer_by_number(1);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/1"));
    requests.lock().unwrap().clear();
    app.input_text = "IRC as usual".into();
    app.send_current_message();
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send("1".into(), "IRC as usual".into())]
    );
    assert_eq!(
        app.buffer_by_id("relay/1").unwrap().messages[0].plain_message,
        "IRC as usual"
    );
}

fn frame(app: &mut WeeChatApp, ctx: &egui::Context) -> egui::FullOutput {
    frame_events(app, ctx, Vec::new())
}

fn frame_events(
    app: &mut WeeChatApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    chat_frame(app, ctx, events, true)
}

fn chat_frame(
    app: &mut WeeChatApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    focused: bool,
) -> egui::FullOutput {
    let input = egui::RawInput {
        focused,
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 900.0),
        )),
        events,
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        eframe::App::ui(app, ui, &mut eframe::Frame::_new_kittest())
    });
    output.textures_delta.clear();
    output
}

fn text_rect(output: &egui::FullOutput, text: &str) -> Option<egui::Rect> {
    fn find(shape: &egui::Shape, text: &str, clip: egui::Rect) -> Option<egui::Rect> {
        match shape {
            egui::Shape::Text(shape) => {
                let rect = shape.visual_bounding_rect();
                (shape.galley.text().contains(text) && clip.intersects(rect)).then_some(rect)
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, text, clip)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|shape| find(&shape.shape, text, shape.clip_rect))
}

fn click(app: &mut WeeChatApp, ctx: &egui::Context, pos: egui::Pos2, button: egui::PointerButton) {
    for pressed in [true, false] {
        frame_events(
            app,
            ctx,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
}

fn painted(output: &egui::FullOutput, text: &str) -> bool {
    fn has_text(shape: &egui::Shape, text: &str) -> bool {
        match shape {
            egui::Shape::Text(shape) => shape.galley.text() == text,
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| has_text(shape, text)),
            _ => false,
        }
    }
    output
        .shapes
        .iter()
        .any(|shape| has_text(&shape.shape, text))
}

#[test]
fn matrix_room_label_and_chat_title_prefer_only_a_valid_canonical_alias() {
    let ctx = egui::Context::default();
    let (mut app, _) = capture_relay_details(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    app.show_buffers = false;
    app.show_titlebar = true;
    let mut obj = room(2, "home", NEW, "", "");
    obj["title"] = json!("");
    obj["local_variables"]["alias"] = json!("#canonical:example.org");
    buffers(&mut app, "relay", vec![obj.clone()]);
    let id = "relay/2";
    let saved_key = app.saved_state_key(id).unwrap();
    let selected = app.fork.session.last_chat_buffer_name.clone();
    assert_eq!(
        sidebar::label(&app, app.buffer_by_id(id).unwrap()),
        "#canonical"
    );
    assert!(painted(&frame(&mut app, &ctx), "#canonical"));

    let oversized = format!("#{}:example.org", "x".repeat(255));
    for malformed in [
        "#bad alias:example.org",
        "#missing-server:",
        "#bad\u{0007}:example.org",
        oversized.as_str(),
        "",
    ] {
        obj["local_variables"]["alias"] = json!(malformed);
        event(&mut app, "relay", "buffer_localvar_changed", 2, obj.clone());
        assert_eq!(
            sidebar::label(&app, app.buffer_by_id(id).unwrap()),
            "Room 2"
        );
        assert!(!painted(&frame(&mut app, &ctx), "#canonical"));
        assert_eq!(app.saved_state_key(id).unwrap(), saved_key);
        assert_eq!(app.fork.session.last_chat_buffer_name, selected);
    }

    let mut irc = irc_channel(3);
    irc["local_variables"]["alias"] = json!("#canonical:example.org");
    buffers(&mut app, "relay", vec![irc]);
    assert_eq!(
        sidebar::label(&app, app.buffer_by_id("relay/3").unwrap()),
        "#channel"
    );
    assert!(!painted(&frame(&mut app, &ctx), "#canonical"));
}

#[test]
fn sidebar_alias_collision_checks_are_shared_across_unchanged_frames() {
    use crate::fork::matrix::upgrades::take_alias_rows_checked;

    let mut app = app();
    let ctx = egui::Context::default();
    let listed = (1..300).map(|id| {
        let mut obj = room(id, "home", &format!("!room{id}:example.org"), "", "");
        obj["local_variables"]["alias"] = json!(format!("#room{id}:example.org"));
        obj
    }).chain(std::iter::once(irc_channel(300))).collect();
    buffers(&mut app, "relay", listed);
    let labels = |app: &WeeChatApp| {
        app.buffers.iter().map(|buffer| sidebar::label(app, buffer)).collect::<Vec<_>>()
    };
    let expected = labels(&app);
    assert_eq!(expected[0], "#room1");
    assert_eq!(expected[299], "#channel");
    take_alias_rows_checked();
    for _ in 0..100 {
        ctx.run_ui(egui::RawInput::default(), |_| assert_eq!(labels(&app), expected))
            .textures_delta.clear();
    }
    assert_eq!(take_alias_rows_checked(), 0, "unchanged frames");

    let mut collision = room(2, "home", "!room2:example.org", "", "");
    collision["short_name"] = json!("#room1");
    event(&mut app, "relay", "buffer_renamed", 2, collision);
    assert_eq!(labels(&app)[0], "#room1:example.org");
    assert_eq!(take_alias_rows_checked(), 300);

    event(&mut app, "relay", "buffer_hidden", 2, json!(null));
    assert_eq!(labels(&app)[0], "#room1");
    app.show_hidden_buffers = true;
    assert_eq!(labels(&app)[0], "#room1:example.org");
    event(&mut app, "relay", "buffer_closed", 2, json!(null));
    assert_eq!(labels(&app)[0], "#room1");
}

#[test]
fn alias_collisions_and_inherited_badges_invalidate_sidebar_width() {
    let ctx = egui::Context::default();
    let (mut app, _) = capture_relay_details(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    app.show_buffers = true;
    app.show_hidden_buffers = false;
    app.show_titlebar = true;
    let mut left = room(2, "home", OLD, "", "");
    let mut right = room(3, "home", NEW, "", "");
    left["local_variables"]["alias"] = "#operations:example.org".into();
    right["local_variables"]["alias"] = "#operations:example.net".into();
    buffers(&mut app, "relay", vec![left.clone(), right.clone()]);
    app.select_buffer_automatically("relay/3".into());
    for _ in 0..2 {
        frame(&mut app, &ctx);
    }
    let output = frame(&mut app, &ctx);
    assert!(painted(&output, "#operations:example.org"));
    assert!(painted(&output, "#operations:example.net"));
    let measurements = app.fork.sidebar_width.measurements.get();
    frame(&mut app, &ctx);
    assert_eq!(app.fork.sidebar_width.measurements.get(), measurements);

    right["local_variables"]["alias"] = "#brand-new-name:example.net".into();
    event(&mut app, "relay", "buffer_localvar_changed", 3, right);
    let output = frame(&mut app, &ctx);
    assert!(painted(&output, "#operations"));
    assert!(painted(&output, "#brand-new-name"));
    assert!(app.fork.sidebar_width.measurements.get() > measurements);
    let measurements = app.fork.sidebar_width.measurements.get();

    left["local_variables"]["matrix_replacement_room_id"] = NEW.into();
    event(&mut app, "relay", "buffer_localvar_changed", 2, left);
    let output = frame(&mut app, &ctx);
    assert!(!painted(&output, "#operations"));
    assert!(app.fork.sidebar_width.measurements.get() > measurements);
    let measurements = app.fork.sidebar_width.measurements.get();

    dispatch(
        &mut app,
        "relay",
        json!({
            "request_id": "_hotlist_poll", "code": 200, "body": [
                {"buffer_id": 2.0_f64, "priority": 1, "count": [0, 12, 0, 0]}
            ]
        }),
    );
    let output = frame(&mut app, &ctx);
    assert!(painted(&output, "12"));
    assert!(app.fork.sidebar_width.measurements.get() > measurements);
}

fn history_fixture() -> (
    WeeChatApp,
    egui::Context,
    std::sync::Arc<std::sync::Mutex<Vec<Request>>>,
) {
    let ctx = egui::Context::default();
    let (mut app, requests) = capture_relay_details(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    app.show_inline_images = false;
    app.show_link_previews = false;
    app.follow_weechat = false;
    app.show_titlebar = false;
    buffers(
        &mut app,
        "relay",
        vec![
            room(2, "home", OLD, "", NEW),
            room(3, "home", NEW, OLD, LATEST),
            room(4, "home", LATEST, NEW, ""),
        ],
    );
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/4"));
    requests.lock().unwrap().clear();
    (app, ctx, requests)
}

fn archived_line(id: i64, event_id: &str, message: &str) -> Value {
    matrix_backlog_line(
        id,
        message,
        json!([
            "matrix_text",
            format!("matrix_id_{}{}", '$', event_id),
            "matrix_sender_@alice:example.org",
            "nick_alice",
            "prefix_nick_alice",
            "notify_none",
            "no_highlight"
        ]),
    )
}

#[test]
fn upgraded_history_draws_source_rows_in_order_and_search_tracks_line_revisions() {
    let (mut app, ctx, _) = history_fixture();
    let mut oldest = archived_line(1, "old", "oldest quartz");
    oldest["date"] = json!("2026-12-11T08:00:00Z");
    snapshot(
        &mut app,
        "relay",
        2,
        vec![oldest, archived_line(2, "overlap", "discarded duplicate")],
    );
    snapshot(
        &mut app,
        "relay",
        3,
        vec![archived_line(1, "middle", "middle amber")],
    );
    snapshot(
        &mut app,
        "relay",
        4,
        vec![
            archived_line(1, "overlap", "newer fragment one"),
            archived_line(2, "overlap", "newer fragment two"),
            archived_line(3, "new", "current quartz"),
        ],
    );
    let output = frame(&mut app, &ctx);
    let y = |text| {
        text_rect(&output, text)
            .unwrap_or_else(|| panic!("missing {text}"))
            .top()
    };
    assert!(y("Earlier messages from before the room upgrade") < y("oldest quartz"));
    assert!(y("oldest quartz") < y("middle amber"));
    assert!(y("middle amber") < y("newer fragment one"));
    assert!(y("newer fragment one") < y("newer fragment two"));
    assert!(text_rect(&output, "discarded duplicate").is_none());

    app.search_text = "quartz".into();
    let matching = frame(&mut app, &ctx);
    assert!(text_rect(&matching, "oldest quartz").is_some());
    assert!(text_rect(&matching, "current quartz").is_some());
    assert!(text_rect(&matching, "middle amber").is_none());
    event(
        &mut app,
        "relay",
        "buffer_line_data_changed",
        3,
        archived_line(1, "middle", "middle quartz"),
    );
    assert!(text_rect(&frame(&mut app, &ctx), "middle quartz").is_some());

    // A relay ID reused on the same account must leave the old timeline behind.
    event(
        &mut app,
        "relay",
        "buffer_localvar_changed",
        2,
        room(2, "home", "!fresh:example.org", "", NEW),
    );
    assert!(text_rect(&frame(&mut app, &ctx), "oldest quartz").is_none());
}

#[test]
fn jumping_to_an_archived_row_never_opens_a_successor_action_or_marks_an_unseen_tail_read() {
    let (mut app, ctx, requests) = history_fixture();
    snapshot(
        &mut app,
        "relay",
        2,
        (1..=85)
            .map(|id| archived_line(id, &format!("old{id}"), &format!("archived row #{id}.")))
            .collect(),
    );
    snapshot(
        &mut app,
        "relay",
        4,
        (1..=130)
            .map(|id| {
                archived_line(
                    id,
                    &format!("current{id}"),
                    "current row with the same relay id",
                )
            })
            .collect(),
    );
    let _ = frame(&mut app, &ctx);
    let _ = frame(&mut app, &ctx);
    assert!(text_rect(&frame(&mut app, &ctx), "archived row #1.").is_none());

    requests.lock().unwrap().clear();
    app.show_line("relay/2".into(), "1".into());
    // The default scroll animation takes up to 300 ms at a simulated 60 Hz.
    for _ in 0..30 {
        let _ = frame(&mut app, &ctx);
    }
    let output = frame(&mut app, &ctx);
    let row =
        text_rect(&output, "archived row #1.").expect("jump should scroll to the predecessor row");
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/4"));
    click(&mut app, &ctx, row.center(), egui::PointerButton::Secondary);
    let output = frame(&mut app, &ctx);
    assert!(app.fork.row_menu.is_none());
    for action in [
        "Reply",
        "Open thread",
        "Delete message…",
        "Copy message",
        "Cut",
        "Paste",
        "Undo",
    ] {
        assert!(!painted(&output, action));
    }
    let read = app.buffer_by_id("relay/2").unwrap().last_read_id.as_deref();
    assert_eq!(read, None);
    assert!(!requests.lock().unwrap().iter().any(|request| {
        matches!(request, Request::Send(id, _) | Request::MarkRead(id) if id == "2" || id == "3")
    }));
}

fn click_load_older(app: &mut WeeChatApp, ctx: &egui::Context, label: &str) {
    let output = frame(app, ctx);
    let pos = text_rect(&output, label)
        .expect("paging button")
        .center();
    click(app, ctx, pos, egui::PointerButton::Primary);
}

fn finish_snapshot(app: &mut WeeChatApp, request: Request, id: &str, rows: Vec<Value>) {
    let Request::Snapshot(raw, count, tag) = request else {
        panic!("expected a tagged snapshot, got {request:?}")
    };
    assert_eq!(raw, id);
    assert_eq!(count, crate::ui::app::MAX_STORED_LINES);
    dispatch(
        app,
        "relay",
        json!({"request_id": tag, "code": 200, "body": rows}),
    );
}

fn exhausted(app: &mut WeeChatApp, id: i64) {
    event(
        app,
        "relay",
        "buffer_line_added",
        id,
        matrix_backlog_line(
            9999,
            "matrix_history_page added=0 exhausted=1",
            json!([
                "matrix_history_page",
                "matrix_smart_filter",
                "notify_none",
                "no_highlight"
            ]),
        ),
    );
}

#[test]
fn successor_and_predecessors_can_page_independently() {
    let (mut app, ctx, requests) = history_fixture();
    snapshot(&mut app, "relay", 4, vec![]);
    for (raw, label) in [
        ("4", "Load older messages"),
        ("3", "Load older messages · Room 3"),
        ("2", "Load older messages · Room 2"),
    ] {
        click_load_older(&mut app, &ctx, label);
        let request = requests.lock().unwrap().pop().unwrap();
        finish_snapshot(&mut app, request, raw, vec![]);
        click_load_older(&mut app, &ctx, label);
        assert_eq!(
            requests.lock().unwrap().pop(),
            Some(Request::Send(raw.into(), "/matrix history".into()))
        );
        exhausted(&mut app, raw.parse().unwrap());
        let request = requests.lock().unwrap().pop().unwrap();
        finish_snapshot(&mut app, request, raw, vec![]);
    }
    let output = frame(&mut app, &ctx);
    assert!(!painted(&output, "No older messages."));
    assert!(painted(&output, "Loading older messages… · Room 2"));
    assert!(painted(&output, "Loading older messages… · Room 3"));
}

#[test]
fn predecessor_paging_respects_its_relay_line_limit() {
    let (mut app, ctx, requests) = history_fixture();
    snapshot(&mut app, "relay", 4, vec![]);
    click_load_older(&mut app, &ctx, "Load older messages · Room 3");
    let request = requests.lock().unwrap().pop().unwrap();
    let rows = (1..=4096)
        .map(|id| archived_line(id, &format!("event{id}"), "retained predecessor"))
        .collect();
    finish_snapshot(&mut app, request, "3", rows);
    app.search_text = "does not match".into();
    let output = frame(&mut app, &ctx);
    assert!(text_rect(&output, "WeeChat keeps only 4096 lines per buffer").is_some());
    assert!(text_rect(&output, "Load older messages · Room 3").is_none());
    assert!(text_rect(&output, "Load older messages · Room 2").is_some());
    assert!(requests.lock().unwrap().is_empty());
    click_load_older(&mut app, &ctx, "Load older messages · Room 2");
    let request = requests.lock().unwrap().pop().unwrap();
    finish_snapshot(&mut app, request, "2", vec![]);
    click_load_older(&mut app, &ctx, "Load older messages · Room 2");
    assert_eq!(
        requests.lock().unwrap().pop(),
        Some(Request::Send("2".into(), "/matrix history".into()))
    );
}

#[test]
fn hidden_closed_missing_and_duplicate_successors_leave_the_predecessor_reachable() {
    let mut app = app();
    app.show_mentions = false;
    app.show_hidden_buffers = false;
    let old = room(2, "home", OLD, "", NEW);
    let middle = room(3, "home", NEW, OLD, LATEST);
    let newest = room(4, "home", LATEST, NEW, "");
    let core = irc_channel(1);
    buffers(
        &mut app,
        "relay",
        vec![core.clone(), old.clone(), newest.clone()],
    );
    let check_reachable = |app: &mut WeeChatApp| {
        assert!(visible(app, "relay/2"));
        let ids: Vec<_> = app
            .buffers
            .iter()
            .filter(|buffer| !buffer.hidden && sidebar::visible(app, buffer))
            .map(|buffer| buffer.id.clone())
            .collect();
        let old = ids.iter().position(|id| id == "relay/2").unwrap();
        app.select_buffer("relay/1".into());
        app.jump_buffer_by_number(old + 1);
        assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/2"));
        app.select_buffer(ids[(old + ids.len() - 1) % ids.len()].clone());
        app.cycle_buffer(1);
        assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/2"));
    };
    check_reachable(&mut app);
    let mut duplicate = middle.clone();
    duplicate["id"] = json!(5);
    buffers(
        &mut app,
        "relay",
        vec![core, old, middle, newest, duplicate],
    );
    check_reachable(&mut app);

    event(&mut app, "relay", "buffer_closed", 5, Value::Null);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/4"));
    event(&mut app, "relay", "buffer_hidden", 4, Value::Null);
    check_reachable(&mut app);
    event(&mut app, "relay", "buffer_unhidden", 4, Value::Null);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/4"));
    event(&mut app, "relay", "buffer_hidden", 4, Value::Null);
    app.show_hidden_buffers = true;
    app.select_buffer("relay/2".into());
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/4"));
    app.show_hidden_buffers = false;
    event(&mut app, "relay", "buffer_closed", 4, Value::Null);
    assert!(visible(&app, "relay/3"));
    event(&mut app, "relay", "buffer_closed", 3, Value::Null);
    check_reachable(&mut app);
}

#[test]
fn staggered_reconnect_keeps_a_subsequent_manual_chat_choice() {
    let mut app = load(&MemoryStorage(Some(format!(
        r#"({SETTINGS_FIELDS}last_chat_buffer_name: Some("relay/matrix.home.room2"),)"#
    ))));
    buffers(&mut app, "other", vec![irc_channel(1)]);
    app.select_buffer("other/1".into());
    buffers(&mut app, "relay", vec![room(2, "home", OLD, "", NEW)]);
    event(
        &mut app,
        "relay",
        "buffer_opened",
        3,
        room(3, "home", NEW, OLD, ""),
    );
    assert_eq!(app.selected_buffer_id.as_deref(), Some("other/1"));
    assert!(app.fork.selection_restore.pending.is_none());
}

#[test]
fn opening_successor_explicitly_keeps_the_old_command_draft_with_its_room() {
    let ctx = egui::Context::default();
    let (mut app, requests) = capture_relay_details(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    buffers(&mut app, "relay", vec![room(2, "home", OLD, "", NEW)]);
    app.input_text = "/buffer clear".into();
    frame(&mut app, &ctx);
    requests.lock().unwrap().clear();
    app.send_current_message();
    assert!(requests.lock().unwrap().is_empty());
    assert_eq!(app.input_text, "/buffer clear");
    event(
        &mut app,
        "relay",
        "buffer_opened",
        3,
        room(3, "home", NEW, OLD, ""),
    );
    assert!(visible(&app, "relay/2"));
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/2"));
    assert_eq!(app.input_text, "/buffer clear");
    requests.lock().unwrap().clear();
    app.send_current_message();
    assert!(requests.lock().unwrap().is_empty());

    let position = text_rect(&frame(&mut app, &ctx), "Open the new room")
        .unwrap()
        .center();
    click(&mut app, &ctx, position, egui::PointerButton::Primary);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/3"));
    assert!(app.input_text.is_empty());
    requests.lock().unwrap().clear();
    app.send_current_message();
    assert!(requests.lock().unwrap().is_empty());
    app.select_buffer("relay/2".into());
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/2"));
    assert_eq!(app.input_text, "/buffer clear");
}

#[tokio::test]
async fn drop_is_refused_when_successor_arrives_in_the_action_frame() {
    use crate::relay::{backend::BackendEvent, models::WeeChatResponse};
    use std::{path::Path, sync::Arc};

    #[derive(Debug)]
    struct DropFile;
    impl egui::DroppedFile for DropFile {
        fn path(&self) -> &Path { Path::new("must-not-be-uploaded.txt") }
        fn bytes(&self) -> Result<Vec<u8>, String> { panic!("stale drop was read") }
    }

    let ctx = egui::Context::default();
    let (mut app, requests) = capture_relay_details(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    buffers(&mut app, "relay", vec![room(2, "home", OLD, "", NEW)]);
    frame(&mut app, &ctx);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/2"));

    let event = serde_json::from_value::<WeeChatResponse>(json!({
        "event_name": "buffer_opened", "buffer_id": 3,
        "body": room(3, "home", NEW, OLD, ""),
    })).unwrap();
    app.shared_event_tx.send(("relay".into(), BackendEvent::_WeeChat(event))).unwrap();
    requests.lock().unwrap().clear();
    ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 900.0))),
            dropped_files: vec![Arc::new(DropFile)],
            ..Default::default()
        },
        |ui| eframe::App::ui(&mut app, ui, &mut eframe::Frame::_new_kittest()),
    ).drop_without_applying_deltas();
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/3"));
    assert!(!app.fork.attachments.in_progress());
    frame(&mut app, &ctx);
    assert!(text_rect(&frame(&mut app, &ctx), "The displayed conversation changed").is_some());
    assert!(!requests.lock().unwrap().iter().any(|any| matches!(any, Request::Send(..))));
}

#[test]
fn send_click_cannot_submit_the_draft_loaded_by_a_same_frame_rekey() {
    use crate::relay::{backend::BackendEvent, models::WeeChatResponse};

    let ctx = egui::Context::default();
    let (mut app, requests) = capture_relay_details(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    let left = room(2, "home", OLD, "", "");
    let mut right = room(3, "home", NEW, "", "");
    buffers(&mut app, "relay", vec![left, right.clone()]);
    app.select_buffer("relay/3".into());
    app.input_text = "The other draft".into();
    app.select_buffer("relay/2".into());
    app.input_text = "The displayed draft".into();
    frame(&mut app, &ctx);
    let pos = text_rect(&frame(&mut app, &ctx), "Send").unwrap().center();
    let pointer = |pressed| egui::Event::PointerButton {
        pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
    };
    frame_events(&mut app, &ctx, vec![egui::Event::PointerMoved(pos), pointer(true)]);

    right["id"] = json!(2);
    let response = serde_json::from_value::<WeeChatResponse>(json!({
        "request_id": "_list_buffers", "code": 200, "body": [right],
    })).unwrap();
    app.shared_event_tx.send(("relay".into(), BackendEvent::_WeeChat(response))).unwrap();
    requests.lock().unwrap().clear();
    frame_events(&mut app, &ctx, vec![pointer(false)]);
    assert_eq!(app.input_text, "The other draft");
    assert!(app.paste_error.as_deref().is_some_and(|notice| notice.contains("displayed conversation")));
    assert!(!requests.lock().unwrap().iter().any(|any| matches!(any, Request::Send(..))));
}

#[tokio::test]
async fn thread_draft_blocks_follow_and_stale_composer_drops_and_paste_are_consumed() {
    use crate::fork::matrix::threads::OpenThread;
    use std::{
        path::{Path, PathBuf},
        sync::Arc,
    };

    #[derive(Debug)]
    struct DropFile(PathBuf);
    impl egui::DroppedFile for DropFile {
        fn path(&self) -> &Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            panic!("stale drop was read")
        }
    }

    let ctx = egui::Context::default();
    let (mut app, requests) = capture_relay_details(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    let mut thread = matrix_thread(8);
    thread["local_variables"]["room_id"] = OLD.into();
    buffers(
        &mut app,
        "relay",
        vec![room(2, "home", OLD, "", NEW), thread],
    );
    app.select_buffer("relay/2".into());
    let key = app
        .fork
        .matrix
        .buffer("relay/8")
        .unwrap()
        .thread_key(&"relay".into())
        .unwrap();
    let mut thread = OpenThread::new(key.clone(), "Old room".into());
    thread.draft = "Stay with the thread".into();
    app.fork.thread = Some(thread);
    frame(&mut app, &ctx);
    let composer = app.fork.thread.as_ref().unwrap().composer_id.unwrap();
    ctx.memory_mut(|memory| memory.request_focus(composer));
    event(
        &mut app,
        "relay",
        "buffer_opened",
        3,
        room(3, "home", NEW, OLD, ""),
    );
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/2"));
    let mut thread = app.fork.thread.take().unwrap();
    requests.lock().unwrap().clear();
    thread.send(&app);
    assert_eq!(
        thread.error.as_deref(),
        Some(crate::fork::matrix::send::REPLACED)
    );
    assert!(requests.lock().unwrap().is_empty());
    app.fork.thread = Some(thread);

    app.select_buffer("relay/3".into());
    assert!(app.fork.thread_drafts.contains_key(&key));
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 900.0),
            )),
            dropped_files: vec![Arc::new(DropFile(PathBuf::from("unused.txt")))],
            events: vec![egui::Event::Paste("thread-only".into())],
            ..Default::default()
        },
        |ui| {
            ctx.memory_mut(|memory| memory.request_focus(composer));
            crate::fork::ui::attach::open_picker(&mut app, &ctx, "relay/3".into());
            assert!(!app.fork.attachments.in_progress());
            eframe::App::ui(&mut app, ui, &mut eframe::Frame::_new_kittest())
        },
    );
    output.textures_delta.clear();
    let output = frame(&mut app, &ctx);
    assert!(text_rect(&output, "thread composer is no longer available").is_some());
    assert!(!app.fork.attachments.in_progress());
    assert!(app.input_text.is_empty());
    assert!(app.fork.thread_drafts.contains_key(&key));
}

#[test]
fn archive_viewport_keeps_the_same_source_row_on_prepend_and_source_close() {
    let (mut app, ctx, _) = history_fixture();
    let rows = |prefix: &str, range: std::ops::RangeInclusive<i64>| {
        range
            .map(|id| {
                archived_line(
                    id,
                    &format!("{prefix}{id}"),
                    &format!("{prefix} row {id:03}"),
                )
            })
            .collect()
    };
    snapshot(&mut app, "relay", 2, rows("oldest", 41..=180));
    snapshot(&mut app, "relay", 3, rows("middle", 1..=140));
    snapshot(&mut app, "relay", 4, rows("current", 1..=120));
    frame(&mut app, &ctx);
    app.show_line("relay/2".into(), "110".into());
    for _ in 0..3 {
        frame(&mut app, &ctx);
    }
    let top = |app: &mut WeeChatApp, text: &str| {
        let output = frame(app, &ctx);
        text_rect(&output, text)
            .unwrap_or_else(|| panic!("missing {text}"))
            .top()
    };
    let before = top(&mut app, "oldest row 110");
    let mut expanded: Vec<Value> = rows("oldest", 1..=180);
    for (index, line) in expanded.iter_mut().enumerate() {
        line["id"] = json!(1000 + index);
    }
    snapshot(&mut app, "relay", 2, expanded);
    for _ in 0..2 {
        frame(&mut app, &ctx);
    }
    let after = top(&mut app, "oldest row 110");
    assert!(
        (before - after).abs() < 1.5,
        "archive should stay at pixel {before}; was {after}"
    );

    app.show_line("relay/3".into(), "80".into());
    for _ in 0..3 {
        frame(&mut app, &ctx);
    }
    let before = top(&mut app, "middle row 080");
    event(&mut app, "relay", "buffer_closed", 2, Value::Null);
    for _ in 0..2 {
        frame(&mut app, &ctx);
    }
    let after = top(&mut app, "middle row 080");
    assert!(
        (before - after).abs() < 1.5,
        "source close should keep pixel {before}; was {after}"
    );
}

#[test]
fn archive_reuses_predecessor_projection_and_estimates_when_the_successor_appends() {
    use crate::fork::matrix::upgrades::Archive;

    let (mut app, ctx, _) = history_fixture();
    let render = |app: &mut WeeChatApp| chat_frame(app, &ctx, vec![], false);
    app.sync_read_weechat = false;
    snapshot(
        &mut app,
        "relay",
        2,
        (1..=4096)
            .map(|id| archived_line(id, &format!("old{id}"), &format!("Archive row {id}")))
            .collect(),
    );
    snapshot(&mut app, "relay", 4, vec![archived_line(1, "live1", "Successor row 1")]);
    for _ in 0..3 {
        render(&mut app);
    }
    Archive::take_work();
    for _ in 0..100 {
        render(&mut app);
    }
    assert_eq!(Archive::take_work(), (0, 0), "unchanged frames");
    for id in 2..=101 {
        event(&mut app, "relay", "buffer_line_added", 4,
            archived_line(id, &format!("live{id}"), "Appended successor row"));
        render(&mut app);
    }
    assert_eq!(Archive::take_work(), (0, 0), "unique successor tail changes");

    app.search_text = "Archive row 4096".into();
    for _ in 0..3 {
        render(&mut app);
    }
    let output = render(&mut app);
    assert!(text_rect(&output, "Archive row 4096").is_some());
    assert_eq!(Archive::take_work(), (4096, 1), "changed search projects the source again");
    event(&mut app, "relay", "buffer_line_added", 4, archived_line(102, "old4096", "Copied row"));
    let output = render(&mut app);
    assert!(text_rect(&output, "Archive row 4096").is_none());
    assert_eq!(Archive::take_work(), (4096, 0), "successor overlap must invalidate dedup");

    // A copied row is kept when it anchors the visit's unread divider.
    app.sync_read_weechat = true;
    let mut source = room(2, "home", OLD, "", NEW);
    source["last_read_line_id"] = json!(4095.0);
    dispatch(&mut app, "relay", json!({"request_id": "_buffer_info:2", "code": 200, "body": source}));
    dispatch(&mut app, "relay", json!({
        "request_id": "_hotlist_poll", "code": 200, "body": [
            {"buffer_id": 2.0, "priority": 1, "count": [0, 1, 0, 0]}
        ]
    }));
    event(&mut app, "relay", "buffer_line_added", 4, archived_line(103, "live103", "New tail"));
    for _ in 0..3 {
        render(&mut app);
    }
    let output = render(&mut app);
    assert!(text_rect(&output, "Archive row 4096").is_some());
    assert_eq!(Archive::take_work(), (4096, 1), "the predecessor's unread divider needs its own row");
}

#[test]
fn archive_lays_out_only_viewport_rows_even_with_five_thousand_predecessor_rows() {
    let (mut app, ctx, _) = history_fixture();
    snapshot(
        &mut app,
        "relay",
        4,
        (1..=130)
            .map(|id| archived_line(id, &format!("live{id}"), &format!("Current row {id}")))
            .collect(),
    );
    for _ in 0..3 {
        frame(&mut app, &ctx);
    }
    snapshot(
        &mut app,
        "relay",
        2,
        (1..=5000)
            .map(|id| archived_line(id, &format!("archive{id}"), &format!("Archive row {id}")))
            .collect(),
    );
    for _ in 0..3 {
        frame(&mut app, &ctx);
        assert!(app.fork.archived_history.laid_out < 70);
    }
    let output = frame(&mut app, &ctx);
    assert!(text_rect(&output, "Current row 130").is_some());
    assert_eq!(app.buffer_by_id("relay/2").unwrap().messages.len(), 5000);
    assert_eq!(app.fork.archived_history.laid_out, 0);
    app.show_line("relay/2".into(), "2501".into());
    for _ in 0..4 {
        frame(&mut app, &ctx);
    }
    let output = frame(&mut app, &ctx);
    assert!(text_rect(&output, "Archive row 2501").is_some());
    assert!((1..70).contains(&app.fork.archived_history.laid_out));
}

#[test]
fn hidden_archive_jump_is_reset_by_search_or_filter() {
    let (mut app, ctx, _) = history_fixture();
    snapshot(
        &mut app,
        "relay",
        2,
        vec![archived_line(1, "duplicate", "forced archive row")],
    );
    snapshot(
        &mut app,
        "relay",
        4,
        vec![
            archived_line(1, "duplicate", "current duplicate"),
            archived_line(2, "newest", "unique successor search match"),
        ],
    );
    frame(&mut app, &ctx);
    app.show_line("relay/2".into(), "1".into());
    frame(&mut app, &ctx);
    assert!(text_rect(&frame(&mut app, &ctx), "forced archive row").is_some());
    app.search_text = "unique successor search".into();
    let output = frame(&mut app, &ctx);
    assert!(text_rect(&output, "unique successor search match").is_some());
    assert!(text_rect(&output, "forced archive row").is_none());

    app.show_line("relay/2".into(), "1".into());
    frame(&mut app, &ctx);
    app.show_filtered_lines = !app.show_filtered_lines;
    assert!(text_rect(&frame(&mut app, &ctx), "forced archive row").is_none());
}

#[test]
fn archive_reindexes_after_prefix_and_display_only_changes() {
    let (mut app, ctx, _) = history_fixture();
    snapshot(
        &mut app,
        "relay",
        2,
        vec![archived_line(
            2,
            "distinct",
            "archive row with changed prefix",
        )],
    );
    snapshot(&mut app, "relay", 4, vec![]);
    app.search_text = "changed-author".into();
    assert!(text_rect(&frame(&mut app, &ctx), "archive row with changed prefix").is_none());
    event(
        &mut app,
        "relay",
        "buffer_line_data_changed",
        2,
        json!({"id": 2.0, "prefix": "changed-author"}),
    );
    assert!(text_rect(&frame(&mut app, &ctx), "archive row with changed prefix").is_some());
    app.show_filtered_lines = false;
    event(
        &mut app,
        "relay",
        "buffer_line_data_changed",
        2,
        json!({"id": 2, "displayed": false}),
    );
    assert!(text_rect(&frame(&mut app, &ctx), "archive row with changed prefix").is_none());
}

#[test]
fn capped_successor_loads_predecessor_rows_independently_and_shows_the_gap() {
    let (mut app, ctx, requests) = history_fixture();
    snapshot(
        &mut app,
        "relay",
        4,
        (1..=4096)
            .map(|id| {
                archived_line(
                    id,
                    &format!("current{id}"),
                    &format!("Retained successor {id:04}"),
                )
            })
            .collect(),
    );
    app.search_text = "join witness".into();
    click_load_older(&mut app, &ctx, "Load older messages · Room 3");
    let request = requests.lock().unwrap().pop().unwrap();
    finish_snapshot(
        &mut app,
        request,
        "3",
        vec![archived_line(1, "older", "join witness from predecessor")],
    );
    let output = frame(&mut app, &ctx);
    assert!(text_rect(&output, "join witness from predecessor").is_some());
    assert!(text_rect(&output, "Earlier messages are missing at WeeChat").is_some());
    let seen = requests.lock().unwrap();
    assert!(
        seen.iter()
            .all(|request| !matches!(request, Request::Snapshot(..) | Request::Send(..))),
        "unexpected paging request: {seen:?}"
    );
}

#[test]
fn the_focused_successor_tail_clears_each_predecessor_and_keeps_the_archive_divider() {
    let (mut app, ctx, requests) = history_fixture();
    app.sync_read_weechat = true;
    let mut source = room(2, "home", OLD, "", NEW);
    source["last_read_line_id"] = 30.into();
    dispatch(
        &mut app,
        "relay",
        json!({"request_id": "_buffer_info:2", "code": 200, "body": source}),
    );
    snapshot(
        &mut app,
        "relay",
        2,
        (1..=140)
            .map(|id| archived_line(id, &format!("old{id}"), &format!("Unread archive {id:03}")))
            .collect(),
    );
    snapshot(
        &mut app,
        "relay",
        4,
        (1..=130)
            .map(|id| {
                archived_line(
                    id,
                    &if id == 130 { "old140".into() } else { format!("current{id}") },
                    &format!("Successor row {id:03}"),
                )
            })
            .collect(),
    );
    snapshot(
        &mut app, "relay", 3,
        vec![archived_line(91, "middle", "Unread middle room")],
    );
    dispatch(
        &mut app,
        "relay",
        json!({
            "request_id": "_hotlist_poll", "code": 200, "body": [
                {"buffer_id": 2.0, "priority": 3, "count": [0, 109, 0, 1]},
                {"buffer_id": 3.0, "priority": 1, "count": [0, 1, 0, 0]}
            ]
        }),
    );
    let render = |app: &mut WeeChatApp, focused| chat_frame(app, &ctx, vec![], focused);
    for _ in 0..3 {
        render(&mut app, false);
    }
    let output = render(&mut app, false);
    assert!(text_rect(&output, "Successor row 130").is_some());
    assert!(text_rect(&output, "Unread archive 140").is_none());
    assert_eq!(sidebar::unread(&app, app.buffer_by_id("relay/4").unwrap()), 111);
    assert!(hotlist_clears(&requests).is_empty());

    render(&mut app, true);
    assert_eq!(sidebar::unread(&app, app.buffer_by_id("relay/4").unwrap()), 0);
    assert_eq!(app.buffer_by_id("relay/2").unwrap().last_read_id.as_deref(), Some("140"));
    assert_eq!(app.buffer_by_id("relay/3").unwrap().last_read_id.as_deref(), Some("91"));

    // New input in room 2 invalidates only room 2's earned clear.
    event(
        &mut app, "relay", "buffer_line_added", 2,
        line(141, "A later predecessor message", json!([
            "matrix_text", "matrix_id_$later:example.org", "matrix_sender_@alice:example.org",
            "nick_alice", "notify_message"
        ])),
    );
    assert_eq!(sidebar::unread(&app, app.buffer_by_id("relay/4").unwrap()), 1);
    flush_read_commands(&mut app, &ctx);
    assert_eq!(hotlist_clears(&requests), ["3"]);

    render(&mut app, true);
    flush_read_commands(&mut app, &ctx);
    assert_eq!(hotlist_clears(&requests), ["3", "2"]);
    assert_eq!(sidebar::unread(&app, app.buffer_by_id("relay/4").unwrap()), 0);

    // Rebuilding and scrolling the archive after the clear keeps the visit's
    // divider at the old boundary and leaves the shared event deduplicated.
    app.show_line("relay/2".into(), "31".into());
    for _ in 0..3 {
        render(&mut app, false);
    }
    let output = render(&mut app, false);
    assert!(text_rect(&output, "Unread messages").unwrap().bottom()
        < text_rect(&output, "Unread archive 031").unwrap().top());
    app.show_line("relay/2".into(), "139".into());
    for _ in 0..3 {
        render(&mut app, false);
    }
    let output = render(&mut app, false);
    assert!(text_rect(&output, "Unread archive 139").is_some());
    assert!(text_rect(&output, "Unread archive 140").is_none());
}

fn flush_read_commands(app: &mut WeeChatApp, ctx: &egui::Context) {
    crate::fork::read_state::sync_tick(
        app, ctx, std::time::Instant::now() + std::time::Duration::from_secs(10),
    );
}

fn hotlist_clears(requests: &std::sync::Mutex<Vec<Request>>) -> Vec<String> {
    requests.lock().unwrap().iter().filter_map(|request| match request {
        Request::Send(id, command) if command == "/buffer set hotlist -1" => Some(id.clone()),
        Request::MarkRead(id) => panic!("legacy read command for tracked buffer {id}"),
        _ => None,
    }).collect()
}

#[test]
fn a_focused_archive_tail_can_clear_unread_with_the_successor_offscreen() {
    let (mut app, ctx, requests) = history_fixture();
    app.sync_read_weechat = true;
    snapshot(&mut app, "relay", 2, vec![archived_line(70, "old", "The archive tail")]);
    snapshot(
        &mut app, "relay", 4,
        (1..=130).map(|id| archived_line(id, &format!("current{id}"), &format!("Successor row {id:03}"))).collect(),
    );
    dispatch(&mut app, "relay", json!({
        "request_id": "_hotlist_poll", "code": 200, "body": [
            {"buffer_id": 2.0, "priority": 1, "count": [0, 1, 0, 0]},
            {"buffer_id": 4.0, "priority": 1, "count": [0, 1, 0, 0]}
        ]
    }));
    for _ in 0..3 {
        chat_frame(&mut app, &ctx, vec![], false);
    }
    let output = chat_frame(&mut app, &ctx, vec![], false);
    assert!(text_rect(&output, "Successor row 130").is_some());
    app.show_line("relay/2".into(), "70".into());
    let jump = frame(&mut app, &ctx);
    assert_ne!(app.buffer_by_id("relay/4").unwrap().last_read_id.as_deref(), Some("130"));
    assert!(text_rect(&jump, "Successor row 130").is_some());
    for _ in 0..3 {
        chat_frame(&mut app, &ctx, vec![], false);
    }
    assert_eq!(app.buffer_by_id("relay/2").unwrap().unread_count, 1);
    let output = frame(&mut app, &ctx);
    assert!(text_rect(&output, "The archive tail").is_some());
    assert!(text_rect(&output, "Successor row 130").is_none());
    assert_eq!(app.buffer_by_id("relay/2").unwrap().unread_count, 0);
    assert_ne!(app.buffer_by_id("relay/4").unwrap().last_read_id.as_deref(), Some("130"));
    flush_read_commands(&mut app, &ctx);
    assert_eq!(hotlist_clears(&requests), ["2"]);
}

#[test]
fn cached_archive_preserves_the_visit_divider_and_fetches_an_unloaded_tail_once() {
    use crate::fork::matrix::upgrades::Archive;

    let (mut app, ctx, requests) = history_fixture();
    app.sync_read_weechat = true;
    let mut source = room(2, "home", OLD, "", NEW);
    source["last_read_line_id"] = json!(1.0);
    dispatch(
        &mut app,
        "relay",
        json!({"request_id": "_buffer_info:2", "code": 200, "body": source}),
    );
    snapshot(
        &mut app,
        "relay",
        2,
        vec![
            archived_line(1, "known", "Previously read archive row"),
            archived_line(2, "unread", "First unread archive row"),
            archived_line(3, "newest", "Loaded predecessor tail"),
        ],
    );
    snapshot(
        &mut app,
        "relay",
        4,
        (1..=80)
            .map(|id| archived_line(id, &format!("current{id}"), "Successor row"))
            .collect(),
    );
    dispatch(
        &mut app,
        "relay",
        json!({
            "request_id": "_hotlist_poll", "code": 200, "body": [
                {"buffer_id": 2.0, "priority": 1, "count": [0, 2, 0, 0]},
                {"buffer_id": 3.0, "priority": 1, "count": [0, 1, 0, 0]}
            ]
        }),
    );
    for _ in 0..3 {
        chat_frame(&mut app, &ctx, vec![], false);
    }
    Archive::take_work();
    requests.lock().unwrap().clear();
    let output = frame(&mut app, &ctx);
    assert!(text_rect(&output, "Loaded predecessor tail").is_none());
    assert_eq!(Archive::take_work(), (0, 0));
    assert_eq!(app.buffer_by_id("relay/2").unwrap().unread_count, 0);
    assert_eq!(app.buffer_by_id("relay/3").unwrap().unread_count, 1);

    frame(&mut app, &ctx);
    Archive::take_work();
    for id in 81..=84 {
        event(
            &mut app,
            "relay",
            "buffer_line_added",
            4,
            archived_line(id, &format!("current{id}"), "Appended successor row"),
        );
        frame(&mut app, &ctx);
    }
    assert_eq!(Archive::take_work(), (0, 0));
    let requests = requests.lock().unwrap();
    let fetches: Vec<_> = requests
        .iter()
        .filter(|request| matches!(request, Request::Selection(..)))
        .cloned()
        .collect();
    assert_eq!(
        fetches,
        [Request::Selection(
            "3".into(),
            crate::ui::app::INITIAL_LINES
        )]
    );
    drop(requests);

    app.show_line("relay/2".into(), "2".into());
    for _ in 0..3 {
        chat_frame(&mut app, &ctx, vec![], false);
    }
    let output = chat_frame(&mut app, &ctx, vec![], false);
    assert!(
        text_rect(&output, "Unread messages").unwrap().bottom()
            < text_rect(&output, "First unread archive row")
                .unwrap()
                .top()
    );
}

#[test]
fn inherited_hotlist_waits_for_a_physical_tail_before_clearing() {
    let (mut app, ctx, requests) = history_fixture();
    app.sync_read_weechat = true;
    snapshot(&mut app, "relay", 4, vec![archived_line(130, "current", "Successor tail")]);
    dispatch(&mut app, "relay", json!({
        "request_id": "_hotlist_poll", "code": 200, "body": [
            {"buffer_id": 2.0, "priority": 1, "count": [0, 1, 0, 0]}
        ]
    }));
    requests.lock().unwrap().clear();
    for _ in 0..4 {
        frame(&mut app, &ctx);
    }
    flush_read_commands(&mut app, &ctx);
    assert!(hotlist_clears(&requests).is_empty());
    assert_eq!(app.buffer_by_id("relay/2").unwrap().unread_count, 1);
    assert_eq!(*requests.lock().unwrap(), [Request::Selection("2".into(), crate::ui::app::INITIAL_LINES)]);
    snapshot(&mut app, "relay", 2, vec![archived_line(70, "old", "Retained archive tail")]);
    chat_frame(&mut app, &ctx, vec![], false);
    assert_eq!(app.buffer_by_id("relay/2").unwrap().unread_count, 1);
    frame(&mut app, &ctx);
    flush_read_commands(&mut app, &ctx);
    assert_eq!(hotlist_clears(&requests), ["2"]);
}

#[test]
fn inherited_unread_reuses_the_scan_until_the_tail_or_read_position_changes() {
    use crate::fork::matrix::upgrades::take_unread_rows_checked;

    let (mut app, ctx, _) = history_fixture();
    app.sync_read_weechat = true;
    snapshot(
        &mut app,
        "relay",
        2,
        (1..=4096).map(|id| archived_line(id, &format!("old{id}"), "Predecessor")).collect(),
    );
    snapshot(&mut app, "relay", 4, vec![archived_line(4097, "old1", "Shared")]);
    event(&mut app, "relay", "buffer_opened", 1, irc_channel(1));
    app.select_buffer_automatically("relay/1".into());
    dispatch(
        &mut app,
        "relay",
        json!({"request_id": "_hotlist_poll", "code": 200, "body": [
            {"buffer_id": 2.0, "priority": 1, "count": [0, 4096, 0, 0]},
            {"buffer_id": 4.0, "priority": 1, "count": [0, 1, 0, 0]}
        ]}),
    );
    let unread = |app: &WeeChatApp| sidebar::unread(app, app.buffer_by_id("relay/4").unwrap());
    assert_eq!(unread(&app), 4096);
    assert_eq!(sidebar::unread(&app, app.buffer_by_id("relay/1").unwrap()), 0);
    assert_eq!(take_unread_rows_checked(), 4097);
    for _ in 0..100 {
        ctx.run_ui(egui::RawInput::default(), |_| assert_eq!(unread(&app), 4096))
            .textures_delta.clear();
    }
    assert_eq!(take_unread_rows_checked(), 0, "unchanged frames");

    let mut info = room(2, "home", OLD, "", NEW);
    info["last_read_line_id"] = json!(4095);
    dispatch(&mut app, "relay", json!({
        "request_id": "_buffer_info:2", "code": 200, "body": info,
    }));
    assert_eq!(unread(&app), 4097);
    assert_eq!(take_unread_rows_checked(), 2, "only the two remaining rows are scanned");

    let mut update = archived_line(4097, "old4096", "Now another event");
    update["date"] = json!("2025-02-03T12:03:00Z");
    event(&mut app, "relay", "buffer_line_data_changed", 4, update);
    assert_eq!(unread(&app), 4096);
    assert_eq!(take_unread_rows_checked(), 2, "changed timeline invalidates the scan");

    event(&mut app, "relay", "buffer_closed", 2, Value::Null);
    assert_eq!(unread(&app), 1);
}

#[test]
fn inherited_unread_cache_drops_on_terminal_confirmation_and_focused_successor_paint() {
    use crate::fork::matrix::upgrades::take_unread_rows_checked;

    let (mut app, ctx, _) = history_fixture();
    app.sync_read_weechat = true;
    for (id, event) in [(2, "older"), (3, "middle")] {
        snapshot(
            &mut app,
            "relay",
            id,
            vec![archived_line(1, event, "Predecessor tail")],
        );
    }
    snapshot(
        &mut app,
        "relay",
        4,
        (1..=80)
            .map(|id| archived_line(id, &format!("successor{id}"), "Successor row"))
            .collect(),
    );
    dispatch(
        &mut app,
        "relay",
        json!({
            "request_id": "_hotlist_poll", "code": 200, "body": [
                {"buffer_id": 2.0, "priority": 1, "count": [0, 1, 0, 0]},
                {"buffer_id": 3.0, "priority": 1, "count": [0, 1, 0, 0]}
            ]
        }),
    );
    let unread = |app: &WeeChatApp| sidebar::unread(app, app.buffer_by_id("relay/4").unwrap());
    take_unread_rows_checked();
    assert_eq!(unread(&app), 2);
    assert_eq!(take_unread_rows_checked(), 2);
    assert_eq!(unread(&app), 2);
    assert_eq!(take_unread_rows_checked(), 0);

    let mut source = room(2, "home", OLD, "", NEW);
    source["last_read_line_id"] = json!(1.0);
    dispatch(
        &mut app,
        "relay",
        json!({"request_id": "_buffer_info:2", "code": 200, "body": source}),
    );
    assert_eq!(unread(&app), 1);
    take_unread_rows_checked();
    assert_eq!(unread(&app), 1);
    assert_eq!(take_unread_rows_checked(), 0);

    let output = frame(&mut app, &ctx);
    assert!(text_rect(&output, "Predecessor tail").is_none());
    assert_eq!(unread(&app), 0);
    take_unread_rows_checked();
    for _ in 0..4 {
        frame(&mut app, &ctx);
        assert_eq!(unread(&app), 0);
    }
    assert_eq!(take_unread_rows_checked(), 0);
}

#[test]
fn inherited_badges_count_an_overlapping_unread_event_once() {
    let (mut app, _, _) = history_fixture();
    snapshot(
        &mut app,
        "relay",
        2,
        vec![
            archived_line(1, "only-old", "unique old"),
            archived_line(2, "shared", "first fragment"),
            archived_line(3, "shared", "second fragment"),
        ],
    );
    snapshot(
        &mut app,
        "relay",
        4,
        vec![archived_line(1, "shared", "repeat from old buffer")],
    );
    event(&mut app, "relay", "buffer_opened", 1, irc_channel(1));
    app.select_buffer_automatically("relay/1".into());
    dispatch(
        &mut app,
        "relay",
        json!({
            "request_id": "_hotlist_poll", "code": 200, "body": [
                {"buffer_id": 2.0, "priority": 1, "count": [0, 2, 0, 0]},
                {"buffer_id": 4.0, "priority": 1, "count": [0, 1, 0, 0]}
            ]
        }),
    );
    assert_eq!(app.buffer_by_id("relay/2").unwrap().unread_count, 2);
    assert_eq!(app.buffer_by_id("relay/4").unwrap().unread_count, 1);
    assert_eq!(
        sidebar::unread(&app, app.buffer_by_id("relay/4").unwrap()),
        2
    );
}

#[test]
fn compact_archive_uses_the_same_stacked_breakpoint_as_the_room() {
    let (mut app, ctx, _) = history_fixture();
    app.show_buffers = false;
    app.show_nicklist = false;
    let mut line = archived_line(1, "compact", "Archived compact body");
    line["prefix"] = json!("Compact author");
    line["tags"][2] = json!("matrix_sender_@compact:example.org");
    line["tags"][3] = json!("nick_Compact author");
    snapshot(&mut app, "relay", 2, vec![line]);
    snapshot(&mut app, "relay", 4, vec![]);
    let render = |app: &mut WeeChatApp, width| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 900.0),
                )),
                ..Default::default()
            },
            |ui| eframe::App::ui(app, ui, &mut eframe::Frame::_new_kittest()),
        );
        output.textures_delta.clear();
        output
    };
    let wide = render(&mut app, 1200.0);
    let wide_author = text_rect(&wide, "Compact author").unwrap();
    let wide_body = text_rect(&wide, "Archived compact body").unwrap();
    assert!(wide_author.y_range().intersects(wide_body.y_range()));
    render(&mut app, 435.0);
    let narrow = render(&mut app, 435.0);
    let narrow_author = text_rect(&narrow, "Compact author").unwrap();
    let narrow_body = text_rect(&narrow, "Archived compact body").unwrap();
    assert!(narrow_body.top() > narrow_author.bottom());
}

#[test]
fn room_alias_collides_with_the_visible_fallback_name_in_sidebar_and_title() {
    let ctx = egui::Context::default();
    let (mut app, _) = capture_relay_details(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    app.show_buffers = true;
    app.show_titlebar = true;
    let mut aliased = room(2, "home", OLD, "", "");
    aliased["local_variables"]["alias"] = json!("#work:example.org");
    let mut fallback = room(3, "home", NEW, "", "");
    fallback["short_name"] = json!("#work");
    buffers(&mut app, "relay", vec![aliased, fallback.clone()]);
    app.select_buffer("relay/2".into());
    app.show_buffers = false;
    let output = frame(&mut app, &ctx);
    assert!(painted(&output, "#work:example.org"));
    assert_eq!(
        sidebar::label(&app, app.buffer_by_id("relay/2").unwrap()),
        "#work:example.org"
    );
    assert_eq!(
        sidebar::label(&app, app.buffer_by_id("relay/3").unwrap()),
        "#work"
    );

    app.show_hidden_buffers = false;
    event(&mut app, "relay", "buffer_hidden", 3, Value::Null);
    let output = frame(&mut app, &ctx);
    assert!(!painted(&output, "#work:example.org"));
    assert!(painted(&output, "#work"));
    assert_eq!(
        sidebar::label(&app, app.buffer_by_id("relay/2").unwrap()),
        "#work"
    );
}

#[test]
fn archive_uses_the_predecessor_sender_profile_and_mention_accent() {
    use super::identity::{matrix_line, room_with_members};
    let (mut app, ctx, requests) = history_fixture();
    let matrix_id = "@alice:example.org";
    let mut old = room(2, "home", OLD, "", LATEST);
    let mut current = room(4, "home", LATEST, OLD, "");
    let profiles = |name| {
        room_with_members(&[(matrix_id, name, name)])["local_variables"]["matrix_members_v1"]
            .clone()
    };
    old["local_variables"]["matrix_members_v1"] = profiles("Archive Alice");
    current["local_variables"]["matrix_members_v1"] = profiles("Current Alice");
    buffers(&mut app, "relay", vec![old, current]);
    let mut historical = matrix_line(
        1,
        "Raw archive prefix",
        "Raw archive prefix",
        Some(matrix_id),
        "Historic mention",
    );
    historical["highlight"] = json!(true);
    snapshot(&mut app, "relay", 2, vec![historical]);
    let mut live = matrix_line(
        1,
        "Raw current prefix",
        "Raw current prefix",
        Some(matrix_id),
        "Current message",
    );
    live["tags"][1] = json!("matrix_id_$current");
    snapshot(&mut app, "relay", 4, vec![live]);
    frame(&mut app, &ctx);
    let output = frame(&mut app, &ctx);
    let author = text_rect(&output, "Archive Alice").expect("predecessor roster name");
    assert!(text_rect(&output, "Current Alice").is_some());
    assert!(text_rect(&output, "Raw archive prefix").is_none());
    let body = text_rect(&output, "Historic mention").unwrap();
    assert!(output.shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Rect(rect)
            if rect.rect.width() == 3.0
                && rect.rect.y_range().contains(body.center().y)
                && rect.fill.a() == 210)
    }));

    click(
        &mut app,
        &ctx,
        author.center(),
        egui::PointerButton::Primary,
    );
    assert!(app.fork.profile_card.is_some());
    frame(&mut app, &ctx);
    let output = frame(&mut app, &ctx);
    assert!(text_rect(&output, matrix_id).is_some());
    let mention = super::identity::text(&output, "Mention")
        .unwrap()
        .visual_bounding_rect();
    requests.lock().unwrap().clear();
    click(
        &mut app,
        &ctx,
        mention.center(),
        egui::PointerButton::Primary,
    );
    assert!(app.fork.profile_card.is_some());
    assert!(app.input_text.is_empty());
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/4"));

    let output = frame(&mut app, &ctx);
    let query = text_rect(&output, "Open direct chat").unwrap();
    click(&mut app, &ctx, query.center(), egui::PointerButton::Primary);
    assert!(requests.lock().unwrap().iter().any(|request| {
        matches!(request, Request::Send(id, command)
            if id == "2" && command == "/query @alice:example.org")
    }));
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/4"));
    assert!(app.input_text.is_empty());
}
#[test]
fn matrix_title_leaves_topic_wrapping_and_filtered_badge_geometry_intact() {
    use egui::{Context, Pos2, Rect, Shape};
    use serde_json::json;

    fn find_text<'a>(shape: &'a Shape, text: &str) -> Option<&'a egui::epaint::TextShape> {
        match shape {
            Shape::Text(galley) if galley.galley.text().starts_with(text) => Some(galley),
            Shape::Vec(children) => children.iter().find_map(|shape| find_text(shape, text)),
            _ => None,
        }
    }

    let ctx = Context::default();
    let (mut app, _) = capture_relay_details(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    app.show_titlebar = true;
    app.show_buffers = false;
    app.show_nicklist = false;
    let mut relay_room = room(2, "home", NEW, "", "");
    relay_room["title"] = json!(format!(
        "TOPIC: Relay discussion. Integration and help: https://example.org/{}",
        "documentation/".repeat(10)
    ));
    relay_room["local_variables"]["alias"] = json!("#canonical:example.org");
    buffers(&mut app, "relay", vec![relay_room.clone()]);
    snapshot(
        &mut app,
        "relay",
        2,
        (0..146)
            .map(|id| {
                let mut row = line(
                    id,
                    "Hidden synthetic row",
                    json!(["matrix_text", "notify_none", "no_highlight"]),
                );
                row["displayed"] = json!(false);
                row["notify_level"] = json!(-1);
                row
            })
            .collect(),
    );
    app.select_buffer("relay/2".into());

    let mut frame = eframe::Frame::_new_kittest();
    for width in [400.0, 990.0] {
        let mut geometry = Vec::new();
        for alias in ["", "#canonical:example.org"] {
            relay_room["local_variables"]["alias"] = json!(alias);
            event(
                &mut app,
                "relay",
                "buffer_localvar_changed",
                2,
                relay_room.clone(),
            );
            let mut render = || {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            egui::vec2(width, 600.0),
                        )),
                        ..Default::default()
                    },
                    |ui| eframe::App::ui(&mut app, ui, &mut frame),
                )
            };
            render().drop_without_applying_deltas();
            let mut output = render();
            output.textures_delta.clear();
            let find = |text| {
                output
                    .shapes
                    .iter()
                    .find_map(|shape| Some((find_text(&shape.shape, text)?, shape.clip_rect)))
            };
            let (topic, clip) = find("TOPIC:").unwrap();
            let (badge, _) = find("146 filtered").unwrap();
            assert!(topic.visual_bounding_rect().left() >= clip.left());
            assert_eq!(find("#canonical").is_some(), !alias.is_empty());
            geometry.push((topic.galley.rows.len(), topic.pos.x, badge.pos - topic.pos));
        }
        assert_eq!(
            geometry[0], geometry[1],
            "width={width} with and without Matrix title"
        );
    }
}

#[test]
fn restored_dm_reuses_sidebar_caches_and_refreshes_its_title_and_inherited_badge() {
    use super::fixtures::dispatch;
    use crate::fork::{
        matrix::upgrades::{take_alias_rows_checked, take_unread_rows_checked},
        session::SelectionRestore,
    };

    let ctx = egui::Context::default();
    let (mut app, _) = capture_relay_details(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    app.show_titlebar = true;
    app.show_buffers = true;
    app.show_hidden_buffers = false;
    app.sync_read_weechat = true;
    let frame = |app: &mut WeeChatApp, ctx: &egui::Context| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 900.0),
                )),
                focused: false,
                ..Default::default()
            },
            |ui| eframe::App::ui(app, ui, &mut eframe::Frame::_new_kittest()),
        );
        output.textures_delta.clear();
        output
    };
    let old = room(2, "home", OLD, "", NEW);
    let mut dm = room(3, "home", NEW, OLD, "");
    dm["short_name"] = json!("Restored peer");
    dm["title"] = json!("");
    dm["local_variables"]["type"] = json!("private");
    dm["local_variables"]["alias"] = json!("#shared:example.org");
    dm["hidden"] = json!(true);
    let mut collision = room(4, "home", LATEST, "", "");
    collision["short_name"] = json!("#shared");
    buffers(
        &mut app,
        "relay",
        vec![old, dm.clone(), collision, irc_channel(8)],
    );
    // Arm restore after preparing the cache and hidden DM fixture.
    app.fork.selection_restore = SelectionRestore::new(Some("relay/matrix.home.room3".into()));

    snapshot(
        &mut app,
        "relay",
        2,
        vec![archived_line(1, "old", "Inherited unread")],
    );
    app.select_buffer_automatically("relay/8".into());
    app.cleared_buffer_ids.remove("relay/2");
    dispatch(
        &mut app,
        "relay",
        json!({"request_id":"_hotlist_poll", "code":200, "body":[
            {"buffer_id":2.0, "priority":1, "count":[0,1,0,0]}
        ]}),
    );
    assert_eq!(app.buffer_by_id("relay/2").unwrap().unread_count, 1);
    frame(&mut app, &ctx);
    assert_ne!(app.selected_buffer_id.as_deref(), Some("relay/3"));

    dm["hidden"] = json!(false);
    event(&mut app, "relay", "buffer_unhidden", 3, dm);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/3"));
    let output = frame(&mut app, &ctx);
    assert!(painted(&output, "#shared:example.org"));
    assert_eq!(
        sidebar::unread(&app, app.buffer_by_id("relay/3").unwrap()),
        1
    );
    take_alias_rows_checked();
    take_unread_rows_checked();
    for _ in 0..4 {
        frame(&mut app, &ctx);
    }
    assert_eq!(
        take_alias_rows_checked(),
        0,
        "revealing the DM must stay one-shot"
    );
    assert_eq!(take_unread_rows_checked(), 0);

    event(&mut app, "relay", "buffer_hidden", 4, Value::Null);
    let output = frame(&mut app, &ctx);
    assert!(painted(&output, "#shared"));
    assert!(!painted(&output, "#shared:example.org"));
    assert_eq!(
        sidebar::label(&app, app.buffer_by_id("relay/8").unwrap()),
        "#channel"
    );
    event(&mut app, "relay", "buffer_closed", 2, Value::Null);
    assert_eq!(
        sidebar::unread(&app, app.buffer_by_id("relay/3").unwrap()),
        0
    );
}

#[test]
fn archive_reuse_keeps_day_and_retention_notice_at_the_same_viewport_offset() {
    use crate::fork::matrix::upgrades::Archive;
    use chrono::{Local, TimeZone};

    let (mut app, ctx, _) = history_fixture();
    app.sync_read_weechat = false;
    let day = |day| Local.with_ymd_and_hms(2025, 12, day, 12, 0, 0).unwrap();
    let row = |id, prefix: &str, date| {
        let mut value = archived_line(
            id,
            &format!("{prefix}{id}"),
            &format!("{prefix} row {id:02}"),
        );
        let date = day(date).to_rfc3339();
        value["date"] = json!(date);
        value["date_printed"] = json!(date);
        value
    };
    snapshot(
        &mut app,
        "relay",
        2,
        (1..=40).map(|id| row(id, "old", 8)).collect(),
    );
    snapshot(
        &mut app,
        "relay",
        3,
        (1..=4096).map(|id| row(id, "middle", 9)).collect(),
    );
    snapshot(&mut app, "relay", 4, vec![row(1, "current", 10)]);
    frame(&mut app, &ctx);
    app.show_line("relay/3".into(), "5".into());
    for _ in 0..4 {
        frame(&mut app, &ctx);
    }
    let label = day(9).format("%A, %-d %B %Y").to_string();
    let geometry = |output: &egui::FullOutput| {
        let date = text_rect(output, &label).unwrap();
        let notice = text_rect(
            output,
            "Earlier messages are missing at WeeChat’s line limit.",
        )
        .unwrap();
        let anchor = text_rect(output, "middle row 05").unwrap();
        assert!(notice.bottom() <= date.top());
        assert!(date.bottom() <= anchor.top());
        [notice, date, anchor]
    };
    let before = geometry(&frame(&mut app, &ctx));
    Archive::take_work();
    event(
        &mut app,
        "relay",
        "buffer_line_added",
        4,
        row(2, "current", 10),
    );
    frame(&mut app, &ctx);
    let after = geometry(&frame(&mut app, &ctx));
    assert_eq!(Archive::take_work(), (0, 0));
    for (before, after) in before.into_iter().zip(after) {
        assert!(
            (before.top() - after.top()).abs() < 1.0,
            "{before:?} shifted to {after:?}"
        );
        assert!((before.height() - after.height()).abs() < 0.1);
    }
}
