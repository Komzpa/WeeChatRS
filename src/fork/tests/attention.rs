use egui::{Color32, Event, Pos2, Shape};
use serde_json::json;

use super::{
    fixtures::{buffers, matrix_room},
    identity::{matrix_line, render_with_events, room_with_members, setup, text},
};

fn fill_at(output: &egui::FullOutput, point: Pos2) -> Vec<Color32> {
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Rect(rect)
                if rect.rect.contains(point)
                    && rect.rect.width() > 100.0
                    && rect.rect.height() < 80.0
                    && rect.fill.a() > 0 =>
            {
                Some(rect.fill)
            }
            _ => None,
        })
        .collect()
}

fn bars_at(output: &egui::FullOutput, point: Pos2) -> usize {
    output.shapes.iter().filter(|shape| matches!(&shape.shape, Shape::Rect(rect)
        if rect.rect.width() == 3.0 && rect.rect.y_range().contains(point.y) && rect.fill.a() == 210
    )).count()
}

fn pos(output: &egui::FullOutput, body: &str) -> Pos2 {
    let shape = text(output, body).unwrap();
    shape.pos + egui::vec2(2.0, shape.galley.size().y * 0.5)
}

#[test]
fn attention_is_a_soft_fill_with_a_distinct_accent_bar() {
    let ctx = egui::Context::default();
    let mut highlighted = matrix_line(
        1,
        "Ada",
        "Ada",
        Some("@ada:example.org"),
        "highlighted post",
    );
    highlighted["highlight"] = json!(true);
    let mut level_three = matrix_line(2, "Ada", "Ada", Some("@ada:example.org"), "level three");
    level_three["notify_level"] = json!(3);
    level_three["tags"] = json!([
        "matrix_text",
        "matrix_id_$live",
        "matrix_sender_@ada:example.org",
        "nick_Ada",
        "notify_highlight"
    ]);
    let mut app = setup(&ctx, matrix_room(1), vec![highlighted, level_three]);
    let output = render_with_events(&ctx, &mut app, 1100.0, vec![]);
    for body in ["highlighted post", "level three"] {
        let point = pos(&output, body);
        assert_eq!(bars_at(&output, point), 1);
        assert!(fill_at(&output, point).iter().any(|color| color.a() == 18));
    }
    app.jump_to_line = Some(("1".into(), std::time::Instant::now(), true));
    let jumping = render_with_events(&ctx, &mut app, 1100.0, vec![]);
    let point = pos(&jumping, "highlighted post");
    assert_eq!(bars_at(&jumping, point), 1);
    assert_ne!(fill_at(&jumping, point), fill_at(&output, point));
}

#[test]
fn ordinary_rows_only_get_a_subtle_fill_while_hovered() {
    let ctx = egui::Context::default();
    let mut app = setup(
        &ctx,
        matrix_room(1),
        vec![matrix_line(
            1,
            "Ada",
            "Ada",
            Some("@ada:example.org"),
            "ordinary post",
        )],
    );
    let output = render_with_events(&ctx, &mut app, 1100.0, vec![]);
    let point = pos(&output, "ordinary post");
    assert!(fill_at(&output, point).is_empty());
    let hovered = render_with_events(&ctx, &mut app, 1100.0, vec![Event::PointerMoved(point)]);
    assert!(fill_at(&hovered, point).iter().any(|color| color.a() == 6));
    assert_eq!(bars_at(&hovered, point), 0);
    let gone = render_with_events(&ctx, &mut app, 1100.0, vec![Event::PointerGone]);
    assert!(fill_at(&gone, point).is_empty());
}

#[test]
fn matrix_display_name_and_mxid_aliases_require_the_verified_room_account() {
    let ctx = egui::Context::default();
    let members = [
        ("@own:example.org", "Ari River", "Ari River"),
        ("@other:example.org", "Ada", "Ada"),
    ];
    let room = room_with_members(&members);
    let mut app = setup(
        &ctx,
        room.clone(),
        vec![
            matrix_line(1, "Ada", "Ada", Some(members[1].0), "Hi @Ari River!"),
            matrix_line(2, "Ada", "Ada", Some(members[1].0), "Hi @own:example.org!"),
            matrix_line(3, "Ada", "Ada", Some(members[1].0), "Hi @Ari!"),
            matrix_line(
                4,
                "Ada",
                "Ada",
                Some(members[1].0),
                "Hi @own:example.org.net!",
            ),
            matrix_line(
                5,
                "Ari River",
                "Ari River",
                Some(members[0].0),
                "I am @Ari River!",
            ),
        ],
    );
    let mut server = json!({"id": 2, "number": 2, "name": "matrix.home", "short_name": "home",
        "local_variables": {"plugin": "matrix", "type": "server", "server": "home", "nick": "@own:example.org"}
    });
    buffers(&mut app, "other-relay", vec![server.clone()]);
    let output = render_with_events(&ctx, &mut app, 1100.0, vec![]);
    assert_eq!(bars_at(&output, pos(&output, "Hi @Ari River!")), 0);
    server["local_variables"]["server"] = json!("other-account");
    buffers(&mut app, "relay", vec![room.clone(), server.clone()]);
    let output = render_with_events(&ctx, &mut app, 1100.0, vec![]);
    assert_eq!(bars_at(&output, pos(&output, "Hi @own:example.org!")), 0);
    server["local_variables"]["server"] = json!("home");
    buffers(&mut app, "relay", vec![room, server]);
    let output = render_with_events(&ctx, &mut app, 1100.0, vec![]);
    for body in ["Hi @Ari River!", "Hi @own:example.org!"] {
        assert_eq!(bars_at(&output, pos(&output, body)), 1);
    }
    for body in ["Hi @Ari!", "Hi @own:example.org.net!", "I am @Ari River!"] {
        assert_eq!(bars_at(&output, pos(&output, body)), 0);
    }
    assert!(app
        .buffer_by_id("relay/1")
        .unwrap()
        .messages
        .iter()
        .all(|line| !line.highlight && !line.notify));
}

#[test]
fn relay_highlight_stays_set_on_own_message_without_drawing_bar() {
    let ctx = egui::Context::default();
    let mut own = matrix_line(1, "Own", "Own", Some("@own:example.org"), "my post");
    own["tags"].as_array_mut().unwrap().push(json!("self_msg"));
    own["highlight"] = json!(true);
    let mut app = setup(&ctx, matrix_room(1), vec![own]);
    let output = render_with_events(&ctx, &mut app, 1100.0, vec![]);
    assert!(app.buffer_by_id("relay/1").unwrap().messages[0].highlight);
    assert_eq!(bars_at(&output, pos(&output, "my post")), 0);
}

#[test]
fn alias_fallback_leaves_live_unread_and_notification_path_unchanged() {
    use super::fixtures::event;

    let ctx = egui::Context::default();
    let room = room_with_members(&[("@own:example.org", "River", "River")]);
    let server = json!({"id": 2, "number": 2, "name": "matrix.home", "short_name": "home",
        "local_variables": {"plugin": "matrix", "type": "server", "server": "home", "nick": "@own:example.org"}
    });
    let mut app = setup(&ctx, room.clone(), vec![]);
    buffers(&mut app, "relay", vec![room, server]);
    app.selected_buffer_id = Some("relay/2".into());
    for (id, body) in [(1, "Hi @River!"), (2, "Hi River!")] {
        let mut line = matrix_line(id, "Ada", "Ada", Some("@ada:example.org"), body);
        line["tags"] = json!([
            "matrix_text",
            "matrix_sender_@ada:example.org",
            "nick_Ada",
            "notify_message"
        ]);
        line["notify_level"] = json!(1);
        event(&mut app, "relay", "buffer_line_added", 1, line);
        let buffer = app.buffer_by_id("relay/1").unwrap();
        assert_eq!(buffer.unread_count, id as u32);
        assert_eq!(
            buffer.activity,
            crate::relay::models::BufferActivity::Message
        );
        assert!(!app.last_notif_at.contains_key("relay/1"));
        assert!(!app.request_attention);
    }
    app.selected_buffer_id = Some("relay/1".into());
    let output = render_with_events(&ctx, &mut app, 1100.0, vec![]);
    assert_eq!(bars_at(&output, pos(&output, "Hi @River!")), 1);
    assert_eq!(bars_at(&output, pos(&output, "Hi River!")), 0);
    assert!(!app.last_notif_at.contains_key("relay/1"));
    assert!(!app.request_attention);
}

use chrono::{DateTime, Local};
use egui::Rect;

use crate::ui::app::WeeChatApp;

use super::{
    fixtures::{irc_channel, line, live_matrix_room, snapshot},
    ui::capture_relay,
};

fn text_bounds(shape: &Shape, label: &str) -> Option<Rect> {
    match shape {
        Shape::Text(text) if text.galley.text() == label => Some(text.visual_bounding_rect()),
        Shape::Vec(shapes) => shapes.iter().find_map(|shape| text_bounds(shape, label)),
        _ => None,
    }
}

#[test]
fn mention_bar_clears_the_timestamp_in_normal_stacked_and_direct_chats() {
    let ctx = egui::Context::default();
    let (mut app, _) = capture_relay(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
        ctx.clone(),
    )));
    app.update_check = false;
    app.show_buffers = false;
    app.show_nicklist = false;
    app.show_timestamps = true;
    app.group_messages = false;
    let mut direct = live_matrix_room(8);
    direct["name"] = json!("matrix.home.direct");
    direct["short_name"] = json!("Alice");
    direct["local_variables"]["type"] = json!("private");
    direct["local_variables"]["alias"] = json!("");
    direct["local_variables"]["room_id"] = json!("!direct:example.org");
    buffers(
        &mut app,
        "relay",
        vec![live_matrix_room(7), direct, irc_channel(9)],
    );
    let date = "2026-12-10T08:09:12Z";
    let timestamp = DateTime::parse_from_rfc3339(date)
        .unwrap()
        .with_timezone(&Local)
        .format("%H:%M:%S")
        .to_string();
    for raw in [7, 8, 9] {
        let tags = if raw == 9 {
            json!(["irc_privmsg", "notify_message", "nick_alice"])
        } else {
            json!([
                "matrix_text",
                "matrix_id_$ping:example.org",
                "matrix_sender_@alice:example.org"
            ])
        };
        let mut message = line(0, "Highlighted message", tags);
        message["highlight"] = json!(true);
        message["date"] = json!(date);
        snapshot(&mut app, "relay", raw, vec![message]);
    }
    let mut frame = eframe::Frame::_new_kittest();
    for raw in [7, 8, 9] {
        app.select_buffer(format!("relay/{raw}"));
        for width in [900.0, 400.0] {
            let mut render = || {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            egui::vec2(width, 500.0),
                        )),
                        ..Default::default()
                    },
                    |ui| eframe::App::ui(&mut app, ui, &mut frame),
                )
            };
            render().drop_without_applying_deltas();
            let mut output = render();
            output.textures_delta.clear();
            let timestamp = output
                .shapes
                .iter()
                .find_map(|shape| text_bounds(&shape.shape, &timestamp))
                .unwrap();
            let bar = output.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Rect(rect) if rect.fill.a() == 210 && rect.rect.width() == 3.0 => {
                    Some(rect.rect)
                }
                _ => None,
            });
            if raw == 9 {
                assert!(bar.is_none(), "IRC keeps its upstream highlight rendering");
            } else {
                let bar = bar.unwrap();
                assert!(
                    bar.right() < timestamp.left(),
                    "buffer={raw}, width={width}, bar={bar:?}, timestamp={timestamp:?}"
                );
            }
        }
    }
}
