use super::{fixtures, member_harness, requested_paths, status};
use crate::fork::tests::identity::{matrix_line, render_with_events};
use egui::{Context, Event, Rect, Shape};
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn verified_sender_texture_preserves_chat_rows_scroll_and_read_position() {
    let ctx = Context::default();
    let mut harness = member_harness(&ctx);
    let mut room = fixtures::live_matrix_room(7);
    harness.app.sync_read_weechat = true;
    room["last_read_line_id"] = json!(99);
    room["local_variables"]["matrix_members_v1"] = json!([
        {
            "user_id": "@alice:example.org", "display_name": "Alice", "nick": "alice",
            "membership": "join", "role": "member", "power_level": 0,
            "avatar_mxc": "mxc://example.org/verified-alice"
        },
        {
            "user_id": "@bob:example.org", "display_name": "Bob", "nick": "bob",
            "membership": "join", "role": "member", "power_level": 0,
            "avatar_mxc": "mxc://example.org/displayed-bob"
        }
    ])
    .to_string()
    .into();
    fixtures::buffers(&mut harness.app, "relay", vec![room]);
    harness.app.select_buffer("relay/7".into());
    harness.app.group_messages = false;
    fixtures::snapshot(
        &mut harness.app,
        "relay",
        7,
        (1..=100)
            .map(|id| {
                let mut line = matrix_line(
                    id,
                    "bob",
                    "bob",
                    Some("@alice:example.org"),
                    &format!("message {id:03} in the scrolled room"),
                );
                line["highlight"] = true.into();
                line
            })
            .collect(),
    );
    let render = |harness: &mut super::Harness, events| {
        render_with_events(&ctx, &mut harness.app, 1100.0, events)
    };
    for _ in 0..4 {
        render(&mut harness, vec![]);
    }
    let viewport = |harness: &super::Harness| harness.app.fork.send_reveal.viewport().unwrap();
    let (clip, bottom) = viewport(&harness);
    render(
        &mut harness,
        vec![
            Event::PointerMoved(clip.center()),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, 380.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    for _ in 0..24 {
        render(&mut harness, vec![]);
    }
    let row_bounds = |output: &egui::FullOutput| -> Vec<Rect> {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                // The Matrix highlight fill is painted with the whole row response rect.
                Shape::Rect(rect) if rect.fill.a() == 18 && rect.rect.intersects(clip) => {
                    Some(rect.rect)
                }
                _ => None,
            })
            .collect()
    };
    let before = render(&mut harness, vec![]);
    let bounds = row_bounds(&before);
    assert!(bounds.len() > 10);
    assert!(super::review_rooms::image(&before.shapes).is_none());
    let anchor_before = viewport(&harness);
    assert!(anchor_before.1 < bottom - 50.0);
    let buffer = harness.app.buffer_by_id("relay/7").unwrap();
    let name = crate::fork::read_state::marker_key(&harness.app.fork.matrix, buffer).into_owned();
    let marker = harness.app.fork.session.read_markers[&name].clone();
    assert_eq!(marker.line_id, "100");
    let paths = requested_paths(&harness);
    assert_eq!(paths.len(), 1);
    assert!(harness.batches.lock().unwrap()[0].commands[0]
        .starts_with("/matrix media download mxc://example.org/verified-alice "));

    super::review_rooms::write_png(&paths[0], [45, 200, 130, 255]);
    status(
        &mut harness,
        7,
        101,
        &format!(
            "matrix: Successfully downloaded media to {}",
            paths[0].display(),
        ),
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let output = render(&mut harness, vec![]);
            if super::review_rooms::image(&output.shapes).is_some() {
                assert_eq!(row_bounds(&output), bounds);
                assert_eq!(viewport(&harness), anchor_before);
                assert_eq!(harness.app.fork.session.read_markers[&name], marker);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(requested_paths(&harness), paths);
}

#[tokio::test]
async fn archived_avatar_and_profile_keep_source_geometry_read_position_and_room_editor() {
    use crate::{fork::ui::composer, ui::input};
    use egui::{text_edit::TextEditState, PointerButton, TextEdit};

    let ctx = Context::default();
    let mut harness = member_harness(&ctx);
    let app = &mut harness.app;
    app.show_inline_images = false;
    app.show_link_previews = false;
    app.sync_read_weechat = false;
    app.follow_weechat = false;
    let members = |alice_uri, alice_name| {
        json!([
            {"user_id": "@alice:example.org", "display_name": alice_name, "nick": "alice",
             "membership": "join", "role": "member", "power_level": 0, "avatar_mxc": alice_uri},
            {"user_id": "@bob:example.org", "display_name": "Bob", "nick": "bob",
             "membership": "join", "role": "member", "power_level": 0,
             "avatar_mxc": "mxc://example.org/displayed-bob"}
        ])
        .to_string()
    };
    let mut old = fixtures::matrix_room(7);
    old["local_variables"]["matrix_members_v1"] =
        members("mxc://example.org/archived-alice", "Archive Alice").into();
    let mut current = fixtures::live_matrix_room(8);
    current["name"] = "matrix.home.!new:example.org".into();
    current["local_variables"]["room_id"] = "!new:example.org".into();
    current["local_variables"]["matrix_predecessor_room_id"] = "!room:example.org".into();
    current["local_variables"]["matrix_members_v1"] =
        members("mxc://example.org/current-alice", "Current Alice").into();
    let mut other = fixtures::live_matrix_room(10);
    other["name"] = "matrix.home.!other:example.org".into();
    other["local_variables"]["room_id"] = "!other:example.org".into();
    other["local_variables"]["matrix_predecessor_room_id"] = "".into();
    fixtures::buffers(app, "relay", vec![old, current, other]);
    app.select_buffer("relay/10".into());
    let other_editor = composer::input_id(app, input::input_id());
    app.input_text = "Other room draft".into();
    app.select_buffer("relay/8".into());
    let editor = composer::input_id(app, input::input_id());
    assert_ne!(editor, other_editor);
    app.input_text = "Successor draft".into();

    let backlog = |id, source: &str| {
        let mut row = fixtures::matrix_backlog_line(
            id,
            &format!("{source} message {id:03}"),
            json!([
                "matrix_text",
                format!("matrix_id_${source}{id}"),
                "matrix_sender_@alice:example.org",
                "nick_bob",
                "prefix_nick_bob",
                "notify_none",
                "no_highlight"
            ]),
        );
        row["prefix"] = "bob".into();
        row
    };
    fixtures::snapshot(
        app,
        "relay",
        7,
        (1..=85).map(|id| backlog(id, "Archive")).collect(),
    );
    fixtures::snapshot(
        app,
        "relay",
        8,
        (1..=95).map(|id| backlog(id, "Current")).collect(),
    );

    let render = |harness: &mut super::Harness, events| {
        render_with_events(&ctx, &mut harness.app, 1100.0, events)
    };
    render(&mut harness, vec![]);
    harness.app.show_line("relay/7".into(), "15".into());
    for _ in 0..30 {
        render(&mut harness, vec![]);
    }
    assert_eq!(harness.app.selected_buffer_id.as_deref(), Some("relay/8"));
    harness.app.focus_input = true;
    harness.app.show_inline_images = true;
    render(&mut harness, vec![]);
    input::set_cursor(&ctx, editor, 4);
    let before = render(&mut harness, vec![]);
    let cursor = |editor| {
        TextEdit::load_state(&ctx, editor)
            .and_then(|state: TextEditState| state.cursor.char_range())
    };
    let draft_cursor = cursor(editor).unwrap();
    assert_eq!(draft_cursor.primary.index, egui::text::CharIndex(4));
    assert!(ctx.memory(|memory| memory.has_focus(editor)));

    let row_bounds = |output: &egui::FullOutput| -> Vec<Rect> {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text)
                    if text.galley.text().starts_with("Archive message ")
                        && text.visual_bounding_rect().intersects(shape.clip_rect) =>
                {
                    Some(text.visual_bounding_rect())
                }
                _ => None,
            })
            .collect()
    };
    let bounds = row_bounds(&before);
    assert!(bounds.len() > 10);
    assert!(super::review_rooms::image(&before.shapes).is_none());
    let anchor = harness.app.fork.send_reveal.viewport().unwrap();
    let old = harness.app.buffer_by_id("relay/7").unwrap();
    let name = crate::fork::read_state::marker_key(&harness.app.fork.matrix, old).into_owned();
    let read = old.last_read_id.clone();
    assert_eq!(read, None);
    let marker = harness.app.fork.session.read_markers.get(&name).cloned();
    assert!(marker.is_none());
    let paths = requested_paths(&harness);
    assert_eq!(paths.len(), 1);
    {
        let batches = harness.batches.lock().unwrap();
        assert_eq!(batches[0].buffer_id, 7);
        assert!(batches[0].commands[0]
            .starts_with("/matrix media download mxc://example.org/archived-alice "));
    }

    super::review_rooms::write_png(&paths[0], [70, 155, 90, 255]);
    status(
        &mut harness,
        7,
        86,
        &format!(
            "matrix: Successfully downloaded media to {}",
            paths[0].display()
        ),
    );
    let output = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let output = render(&mut harness, vec![]);
            if super::review_rooms::image(&output.shapes).is_some() {
                break output;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(row_bounds(&output), bounds);
    assert_eq!(harness.app.fork.send_reveal.viewport(), Some(anchor));
    assert_eq!(
        harness.app.buffer_by_id("relay/7").unwrap().last_read_id,
        read
    );
    assert_eq!(harness.app.fork.session.read_markers.get(&name), marker.as_ref());
    assert_eq!(cursor(editor), Some(draft_cursor));
    assert!(ctx.memory(|memory| memory.has_focus(editor)));

    let author = output
        .shapes
        .iter()
        .find_map(|shape| {
            let (_, rect) = super::review_rooms::image(std::slice::from_ref(shape))?;
            let pos = rect.center();
            shape.clip_rect.contains(pos).then_some(pos)
        })
        .expect("visible archived author avatar");
    for pressed in [true, false] {
        render(
            &mut harness,
            vec![
                Event::PointerMoved(author),
                Event::PointerButton {
                    pos: author,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    assert!(harness.app.fork.profile_card.is_some());
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let output = render(&mut harness, vec![]);
            assert_eq!(
                requested_paths(&harness),
                paths,
                "profile reuses the source original"
            );
            if output.shapes.iter().any(|shape| {
                super::review_rooms::image(std::slice::from_ref(shape))
                    .is_some_and(|(_, rect)| rect.size() == egui::Vec2::splat(36.0))
            }) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("profile avatar from the archived room");
    assert_eq!(harness.app.input_text, "Successor draft");
    assert_eq!(composer::input_id(&harness.app, input::input_id()), editor);
    harness.app.select_buffer("relay/10".into());
    assert_eq!(harness.app.input_text, "Other room draft");
    assert_eq!(
        composer::input_id(&harness.app, input::input_id()),
        other_editor
    );
    harness.app.select_buffer("relay/8".into());
    assert_eq!(harness.app.input_text, "Successor draft");
}
