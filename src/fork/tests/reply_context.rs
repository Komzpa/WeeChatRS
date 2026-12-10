use serde_json::{json, Value};

use crate::fork::{matrix::meta::ReplyKind, ui::row};
use crate::relay::models::Line;
use crate::ui::app::WeeChatApp;

use super::fixtures::*;

const ROOM: &str = "relay/5";

fn reply_context(kind: &str) -> Value {
    let mut tags = reply_tags();
    let tags = tags.as_array_mut().unwrap();
    tags.retain(|tag| tag != "matrix_reply_header");
    tags.push(json!(format!("matrix_reply_{kind}")));
    Value::Array(tags.clone())
}

fn receive(lines: Vec<Value>) -> WeeChatApp {
    let mut app = app();
    buffers(&mut app, "relay", vec![matrix_room(5)]);
    snapshot(&mut app, "relay", 5, lines);
    app
}

fn reply_body(id: i64, text: &str) -> Value {
    matrix_backlog_line(
        id,
        text,
        json!([
            "matrix_text",
            "matrix_id_$reply:example.org",
            "notify_none",
            "no_highlight"
        ]),
    )
}

fn room_lines(app: &WeeChatApp) -> impl Iterator<Item = &Line> + Clone {
    app.buffer_by_id(ROOM).unwrap().messages.iter()
}

#[test]
fn matrix_reply_metadata_is_read_from_weechat_tags() {
    let app = receive(vec![line(1, "Reply to Alice:", reply_context("header"))]);
    let meta = app
        .fork
        .matrix
        .line(ROOM, "1")
        .unwrap()
        .reply
        .as_ref()
        .unwrap();
    assert_eq!(meta.kind, ReplyKind::Header);
    assert_eq!(meta.sender.as_deref(), Some("Alice 😊"));
    assert_eq!(meta.event_id.as_deref(), Some("$quoted:example.org"));
}

#[test]
fn legacy_matrix_reply_header_is_read_from_weechat_tags() {
    let app = receive(vec![line(
        1,
        "Reply to $quoted:example.org:",
        json!(["matrix_reply", "matrix_id_$reply:example.org"]),
    )]);
    let meta = app
        .fork
        .matrix
        .line(ROOM, "1")
        .unwrap()
        .reply
        .as_ref()
        .unwrap();
    assert_eq!(meta.kind, ReplyKind::Header);
    assert_eq!(meta.event_id.as_deref(), Some("$quoted:example.org"));
    assert_eq!(meta.sender, None);
}

#[test]
fn unmatched_legacy_matrix_reply_line_stays_plain_text() {
    let app = receive(vec![line(
        1,
        "Ordinary text",
        json!(["matrix_reply", "matrix_id_$reply:example.org"]),
    )]);
    let messages = room_lines(&app);
    let projection = row::projection(&app, Some(ROOM), messages.clone());
    let body = messages.last().unwrap();
    assert!(!projection.hides(body));
    assert!(projection.card(body).is_none());
}

#[test]
fn legacy_matrix_reply_header_does_not_parse_extra_body_text() {
    let app = receive(vec![line(
        1,
        "Reply to $quoted:example.org: accidental body",
        json!(["matrix_reply", "matrix_id_$reply:example.org"]),
    )]);
    assert!(app.fork.matrix.line(ROOM, "1").unwrap().reply.is_none());
}

#[test]
fn separates_reply_context_from_thread_message_body() {
    // Same responding event across separate physical rows; another event and
    // a second body fragment must still render in their original order.
    let app = receive(vec![
        line(1, "Reply to Alice:", reply_context("header")),
        line(2, "> An earlier message", reply_context("quote")),
        line(3, "Unrelated", json!(["matrix_id_$other"])),
        reply_body(4, "Answer"),
        reply_body(5, "More answer"),
    ]);
    let messages = room_lines(&app);
    let projection = row::projection(&app, Some(ROOM), messages.clone());
    let visible: Vec<_> = messages.filter(|line| !projection.hides(line)).collect();
    assert_eq!(
        visible
            .iter()
            .map(|line| line.plain_message.as_str())
            .collect::<Vec<_>>(),
        ["Unrelated", "Answer", "More answer"]
    );
    assert!(projection.card(visible[0]).is_none());
    assert_eq!(
        projection.card(visible[1]).unwrap().quotes,
        ["An earlier message"]
    );
    assert!(projection.card(visible[2]).is_none());
    assert_eq!(projection.anchor_for("2"), "4");
}

#[test]
fn combines_room_reply_header_and_quote_without_rewriting_the_body() {
    let app = receive(vec![
        line(1, "Reply to Alice:", reply_context("header")),
        line(2, "> alice:  The original", reply_context("quote")),
    ]);
    let messages = room_lines(&app);
    let projection = row::projection(&app, Some(ROOM), messages.clone());
    let card = projection.card(messages.clone().next().unwrap()).unwrap();
    assert_eq!(card.title, "Reply to Alice 😊");
    assert_eq!(card.quotes, ["alice:  The original"]);
    assert!(projection
        .grouping_predecessor(messages.clone().next().unwrap())
        .is_none());
    assert!(projection.hides(messages.last().unwrap()));
}

#[test]
fn keeps_orphaned_reply_quote_visible_at_a_history_boundary() {
    let app = receive(vec![
        line(1, "Reply to Alice:", reply_context("header")),
        line(2, "> Last line on this page", reply_context("quote")),
        reply_body(3, "Not in this slice"),
    ]);
    let messages = room_lines(&app).skip(1).take(1);
    let projection = row::projection(&app, Some(ROOM), messages.clone());
    let quote = messages.last().unwrap();
    assert!(!projection.hides(quote));
    let card = projection.card(quote).unwrap();
    assert!(card.orphaned);
    assert_eq!(card.quotes, ["Last line on this page"]);
}

#[test]
fn room_reply_header_attaches_to_following_body_line() {
    let app = receive(vec![
        line(
            1,
            "Reply to $quoted:example.org",
            json!(["matrix_reply", "matrix_id_$reply:example.org"]),
        ),
        reply_body(2, "Answer"),
    ]);
    let messages = room_lines(&app);
    let projection = row::projection(&app, Some(ROOM), messages.clone());
    assert!(projection.hides(messages.clone().next().unwrap()));
    let card = projection.card(messages.last().unwrap()).unwrap();
    assert_eq!(card.title, "Reply to $quoted:example.org");
    assert!(!card.orphaned);
}

#[test]
fn orphaned_room_reply_header_stays_visible_without_body_line() {
    let app = receive(vec![line(
        1,
        "Reply to $quoted:example.org",
        json!(["matrix_reply", "matrix_id_$reply:example.org"]),
    )]);
    let messages = room_lines(&app);
    let projection = row::projection(&app, Some(ROOM), messages.clone());
    let header = messages.last().unwrap();
    assert!(!projection.hides(header));
    assert!(projection.card(header).unwrap().orphaned);
}

#[test]
fn reply_projection_caches_the_visible_slice_and_refreshes_after_line_changes() {
    let mut app = receive(vec![
        line(1, "> Original", reply_context("quote")),
        reply_body(2, "Answer"),
    ]);
    let project = |app: &mut WeeChatApp, query| {
        let messages = app.buffer_by_id(ROOM).unwrap().messages.clone();
        row::cached_projection(app, Some(ROOM), &messages, 0, false, query)
    };
    let original = project(&mut app, None);
    assert!(std::sync::Arc::ptr_eq(&original, &project(&mut app, None)));
    assert_eq!(original.anchor_for("1"), "2");

    let filtered = project(&mut app, Some("original"));
    assert_eq!(filtered.anchor_for("1"), "1");

    event(
        &mut app,
        "relay",
        "buffer_line_data_changed",
        5,
        json!({"id": 1, "message": "> Edited"}),
    );
    let updated = project(&mut app, None);
    let messages = app.buffer_by_id(ROOM).unwrap().messages.clone();
    assert_eq!(updated.card(&messages[1]).unwrap().quotes, ["Edited"]);
}

#[test]
fn reply_card_and_url_in_one_chat_row_handle_separate_clicks() {
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};

    fn text_center(shape: &Shape, prefix: &str) -> Option<Pos2> {
        match shape {
            Shape::Text(shape) if shape.galley.text().starts_with(prefix) => {
                Some(shape.pos + shape.galley.rect.center().to_vec2())
            }
            Shape::Vec(shapes) => shapes.iter().find_map(|s| text_center(s, prefix)),
            _ => None,
        }
    }

    let ctx = egui::Context::default();
    let (mut app, _) = super::ui::capture_relay(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    app.show_link_previews = false;
    app.show_inline_images = false;
    app.emoji_rendering = false;
    buffers(&mut app, "relay", vec![live_matrix_room(5)]);
    let url = "https://example.org/thread-note";
    snapshot(
        &mut app,
        "relay",
        5,
        vec![
            line(
                1,
                "The quoted event",
                json!(["matrix_text", "matrix_id_$quoted:example.org"]),
            ),
            line(2, "Reply to Alice", reply_context("header")),
            reply_body(3, url),
        ],
    );
    app.select_buffer(ROOM.into());

    let render = |app: &mut WeeChatApp, events| {
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1200.0, 900.0))),
                events,
                ..Default::default()
            },
            |ui| eframe::App::ui(app, ui, &mut eframe::Frame::_new_kittest()),
        );
        out.textures_delta.clear();
        out
    };
    let click = |app: &mut WeeChatApp, label| {
        let out = render(app, vec![]);
        let pos = out
            .shapes
            .iter()
            .find_map(|s| text_center(&s.shape, label))
            .unwrap();
        let event = |pressed| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]
        };
        render(app, event(true));
        render(app, event(false))
    };
    let opened = click(&mut app, url);
    assert!(opened
        .platform_output
        .commands
        .iter()
        .any(|c| matches!(c, egui::OutputCommand::OpenUrl(open) if open.url == url)));
    assert!(app.jump_to_line.is_none());

    let jumped = click(&mut app, "Reply to Alice");
    assert!(!jumped
        .platform_output
        .commands
        .iter()
        .any(|c| matches!(c, egui::OutputCommand::OpenUrl(_))));
    assert_eq!(
        app.jump_to_line.as_ref().map(|(id, _, _)| id.as_str()),
        Some("1")
    );
}
