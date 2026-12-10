use super::*;

#[test]
fn secondary_click_belongs_to_one_visible_chat_control() {
    for (scene, editor) in [
        ("room", true),
        ("thread", true),
        ("topic", true),
        ("switcher", true),
        ("settings", true),
        ("nick", false),
        ("irc row", false),
    ] {
        let mut chat = Chat::new();
        chat.app.show_nicklist = true;
        chat.app.show_titlebar = true;
        let id = if scene == "irc row" { 9 } else { 7 };
        let backlog = (0..95)
            .map(|i| {
                let value = format!("Transcript row {i}");
                if id == 7 {
                    matrix_backlog_line(
                        i,
                        &value,
                        json!([
                            "matrix_text",
                            format!("matrix_id_${i}:example.org"),
                            "matrix_sender_@alice:example.org",
                            "nick_alice",
                            "notify_none",
                            "no_highlight"
                        ]),
                    )
                } else {
                    line(
                        i,
                        &value,
                        json!(["irc_privmsg", "nick_alice", "notify_message", "log1"]),
                    )
                }
            })
            .collect();
        snapshot(&mut chat.app, "relay", id, backlog);
        if id == 9 {
            chat.app.select_buffer("relay/9".into());
        }
        let (label, ordinal) = match scene {
            "room" => {
                chat.draft("Room edit witness");
                ("Room edit witness", 0)
            }
            "thread" => {
                let key = chat
                    .app
                    .fork
                    .matrix
                    .buffer("relay/8")
                    .unwrap()
                    .thread_key(&"relay".into())
                    .unwrap();
                let mut thread = OpenThread::new(key, "#room".into());
                thread.draft = "Thread edit witness".into();
                chat.app.fork.thread = Some(thread);
                ("Thread edit witness", 0)
            }
            "topic" => {
                chat.app.open_topic_editor(ROOM);
                ("Room topic", 1)
            }
            "switcher" => {
                chat.app.quick_switcher.toggle();
                ("Jump to buffer…", 0)
            }
            "settings" => {
                chat.app.show_settings = true;
                chat.frame(vec![]);
                let settings = chat.frame(vec![]);
                let nav = settings
                    .shapes
                    .iter()
                    .find_map(|s| {
                        let egui::Shape::Text(t) = &s.shape else {
                            return None;
                        };
                        t.galley
                            .text()
                            .ends_with("   Chat")
                            .then(|| t.pos + t.galley.rect.center().to_vec2())
                    })
                    .expect("Chat settings section");
                chat.frame(vec![Event::PointerMoved(nav)]);
                for pressed in [true, false] {
                    chat.frame(vec![Event::PointerButton {
                        pos: nav,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    }]);
                }
                let page = chat.frame(vec![]);
                let heading = text(&page, "Chat").expect("opened Chat settings");
                let scroll_at = heading.pos + egui::vec2(75.0, 110.0);
                chat.frame(vec![
                    Event::PointerMoved(scroll_at),
                    Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -320.0),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Wheel,
                        modifiers: Modifiers::NONE,
                    },
                ]);
                for _ in 0..12 {
                    chat.frame(vec![]);
                }
                chat.app.highlight_words_text = "Settings edit witness".into();
                ("Settings edit witness", 0)
            }
            "nick" => {
                dispatch(
                    &mut chat.app,
                    "relay",
                    json!({
                        "request_id": "_nicks:7", "code": 200, "body": {
                            "id": 0, "parent_group_id": -1, "visible": false, "groups": [],
                            "nicks": [{"id": 12, "parent_group_id": 0, "name": "alice",
                                       "prefix": "@", "color": "", "visible": true}]
                        }
                    }),
                );
                ("@ alice", 0)
            }
            "irc row" => ("Transcript row 92", 0),
            _ => unreachable!(),
        };
        if scene == "room" {
            chat.frame(vec![
                Event::PointerMoved(Pos2::new(620.0, 350.0)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, 330.0),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: Modifiers::NONE,
                },
            ]);
            for _ in 0..12 {
                chat.frame(vec![]);
            }
        }
        chat.frame(vec![]);
        let start = chat.frame(vec![]);
        let pos = start
            .shapes
            .iter()
            .filter_map(|clipped| {
                let egui::Shape::Text(t) = &clipped.shape else {
                    return None;
                };
                if t.galley.text() != label {
                    return None;
                }
                let pos = t.pos + t.galley.rect.center().to_vec2();
                clipped.clip_rect.contains(pos).then_some(pos)
            })
            .nth(ordinal)
            .unwrap_or_else(|| panic!("missing {label} in {scene}"));
        chat.secondary_click(pos);
        let menu = chat.frame(vec![]);
        assert_eq!(text(&menu, "Undo").is_some(), editor, "{scene}: edit menu");
        assert_eq!(text(&menu, "Redo").is_some(), editor, "{scene}: edit menu");
        assert_eq!(
            text(&menu, "Copy message").is_some(),
            scene == "irc row",
            "{scene}: row menu"
        );
        assert_eq!(
            text(&menu, "Member profile").is_some(),
            scene == "nick",
            "{scene}: nick menu"
        );
    }
}
