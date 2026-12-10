use serde_json::json;

use crate::relay::models::WeeChatResponse;
use crate::ui::app::WeeChatApp;

#[test]
fn notify_level_three_highlights_snapshot_live_and_changed_lines() {
    let mut app = WeeChatApp::new(&eframe::CreationContext::_new_kittest(
        egui::Context::default(),
    ));
    let mut response = |body| {
        app.process_response(
            "relay",
            serde_json::from_value::<WeeChatResponse>(body).unwrap(),
        );
    };

    response(json!({"request_id": "_list_buffers", "body": [{
        "id": 7, "number": 1, "name": "matrix.home.room", "short_name": "room",
        "local_variables": {"plugin": "matrix", "type": "channel", "server": "home",
            "room_id": "!room:example.org"}
    }]}));
    response(json!({"request_id": "_buffer_lines:7", "code": 200, "body": [
        {"id": 1, "message": "snapshot", "highlight": false, "notify_level": 3},
        {"id": 2, "message": "before change", "highlight": false, "notify_level": 2}
    ]}));
    response(json!({"event_name": "buffer_line_added", "buffer_id": 7,
        "body": {"id": 3, "message": "live", "highlight": false, "notify_level": 3.0}}));
    response(
        json!({"event_name": "buffer_line_data_changed", "buffer_id": 7,
        "body": {"id": 2, "highlight": false, "notify_level": 3}}),
    );
    response(
        json!({"event_name": "buffer_line_data_changed", "buffer_id": 7,
        "body": {"id": 2, "message": "edited"}}),
    );
    response(
        json!({"event_name": "buffer_line_data_changed", "buffer_id": 7,
        "body": {"id": 4, "message": "became visible", "notify_level": 3}}),
    );
    response(json!({"event_name": "buffer_line_added", "buffer_id": 7,
        "body": {"id": 5, "message": "ordinary", "notify_level": 2}}));

    let lines = &app.buffer_by_id("relay/7").unwrap().messages;
    let highlight = |id| lines.iter().find(|line| line.id == id).unwrap().highlight;
    assert!(highlight("1"), "snapshot");
    assert!(
        highlight("2"),
        "existing line change and patch without highlight"
    );
    assert!(highlight("3"), "live add");
    assert!(highlight("4"), "line first seen on change");
    assert!(!highlight("5"), "level two is not highlight");
}

#[test]
fn matrix_highlight_fallback_respects_mentions_view_and_badge_with_irc_control() {
    let ctx = egui::Context::default();
    let mut app = WeeChatApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    app.show_mentions = true;
    let respond = |app: &mut WeeChatApp, body| {
        app.process_response("relay", serde_json::from_value::<WeeChatResponse>(body).unwrap());
    };
    respond(&mut app, json!({"request_id": "_list_buffers", "body": [
        {"id": 1, "number": 1, "name": "core.weechat"},
        {"id": 7, "number": 7, "name": "matrix.home.room",
         "local_variables": {"plugin": "matrix", "type": "channel", "server": "home",
                             "room_id": "!room:example.org"}},
        {"id": 8, "number": 8, "name": "irc.libera.#room",
         "local_variables": {"plugin": "irc", "type": "channel", "server": "libera"}}
    ]}));
    let line = |id, text, highlight, level, tags| json!({
        "id": id, "date": "2026-01-01T10:00:00Z", "displayed": true,
        "prefix": "alice", "message": text, "highlight": highlight,
        "notify_level": level, "tags": tags
    });
    let show = |app: &mut WeeChatApp| {
        fn rendered_text(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        rendered_text(shape, out);
                    }
                }
                _ => {}
            }
        }
        let theme = app.theme.clone();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 800.0));
        let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            app.draw_mentions(ui, &theme, egui::Color32::WHITE, egui::Color32::GRAY, egui::Color32::BLACK);
        });
        output.textures_delta.clear();
        let mut rendered = Vec::new();
        for shape in output.shapes {
            rendered_text(&shape.shape, &mut rendered);
        }
        rendered.join(" ")
    };
    respond(&mut app, json!({"request_id": "_buffer_lines:7", "code": 200, "body": [
        line(1, "derived-snapshot", false, 3, json!(["matrix_text"])),
        line(2, "explicit-snapshot", true, 3, json!(["matrix_text"])),
        line(3, "matrix-backlog", false, -1, json!(["notify_none", "no_highlight"]))
    ]}));
    for (id, text, tags) in [
        (4, "derived-live", json!(["matrix_text"])),
        (5, "suppressed-self", json!(["self_msg"])),
        (6, "suppressed-no-highlight", json!("matrix_text,no_highlight")),
        (7, "suppressed-notify-none", json!(["notify_none"])),
    ] {
        // Bypass desktop delivery while exercising the production badge path.
        app.last_notif_at.insert("relay/7".into(), std::time::Instant::now());
        respond(&mut app, json!({"event_name": "buffer_line_added", "buffer_id": 7,
            "body": line(id, text, false, 3, tags)}));
    }
    for (id, text, explicit) in [(1, "irc-level-three", false), (2, "irc-explicit", true)] {
        app.last_notif_at.insert("relay/8".into(), std::time::Instant::now());
        respond(&mut app, json!({"event_name": "buffer_line_added", "buffer_id": 8,
            "body": line(id, text, explicit, 3, json!(["irc_privmsg"]))}));
    }
    assert_eq!(app.mentions.unseen, 2);
    assert_eq!(app.buffer_by_id("relay/7").unwrap().unread_count, 2);
    assert_eq!(app.buffer_by_id("relay/8").unwrap().unread_count, 2);
    let rendered = show(&mut app);
    for text in ["derived-snapshot", "explicit-snapshot", "derived-live", "irc-explicit"] {
        assert!(rendered.contains(text), "{text} missing from {rendered}");
    }
    for text in ["matrix-backlog", "suppressed-self", "suppressed-no-highlight",
                 "suppressed-notify-none", "irc-level-three"] {
        assert!(!rendered.contains(text), "{text} present in {rendered}");
    }
    for patch in [
        json!({"id": 1, "notify_level": 1}),
        json!({"id": 2, "notify_level": 1}),
        json!({"id": 4, "tags": ["notify_none"]}),
        json!({"id": 6, "tags": ["matrix_text"]}),
        json!({"id": 7, "message": "edited-suppressed"}),
    ] {
        respond(&mut app, json!({"event_name": "buffer_line_data_changed",
                                "buffer_id": 7, "body": patch}));
    }
    let rendered = show(&mut app);
    assert!(rendered.contains("explicit-snapshot"));
    assert!(rendered.contains("suppressed-no-highlight"));
    assert!(!rendered.contains("derived-snapshot"));
    assert!(!rendered.contains("derived-live"));
    assert!(!rendered.contains("edited-suppressed"));
    assert_eq!(app.mentions.unseen, 2, "edits do not count as new arrivals");
}
