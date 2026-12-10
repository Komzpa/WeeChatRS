use egui::{Event, Modifiers, Pos2, Rect, Shape};
use serde_json::json;

use super::{fixtures::*, identity::render_with_events, ui::capture_relay};
use crate::ui::app::WeeChatApp;

fn shapes<'a>(
    output: &'a egui::FullOutput,
    query: &str,
) -> Vec<(&'a egui::epaint::TextShape, Rect)> {
    fn walk<'a>(
        shape: &'a Shape,
        clip: Rect,
        query: &str,
        found: &mut Vec<(&'a egui::epaint::TextShape, Rect)>,
    ) {
        match shape {
            Shape::Text(text) if text.galley.text().contains(query) => found.push((text, clip)),
            Shape::Vec(items) => items.iter().for_each(|item| walk(item, clip, query, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for item in &output.shapes {
        walk(&item.shape, item.clip_rect, query, &mut found);
    }
    found
}

#[test]
fn a_live_message_and_foreign_marker_cannot_complete_an_empty_rooms_history_request() {
    use super::ui::{capture_relay_details, Request};
    use egui::PointerButton;

    let ctx = egui::Context::default();
    let (mut app, requests) = capture_relay_details(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    app.available_fonts.clear();
    app.show_inline_images = false;
    app.show_link_previews = false;
    let mut room = live_matrix_room(7);
    room["local_variables"]["matrix_predecessor_room_id"] = json!("");
    buffers(&mut app, "relay", vec![room]);
    app.select_buffer("relay/7".into());
    let render = |app: &mut WeeChatApp, events| render_with_events(&ctx, app, 1480.0, events);
    snapshot(&mut app, "relay", 7, vec![]);
    requests.lock().unwrap().clear();
    let click_load = |app: &mut WeeChatApp| {
        render(app, vec![]);
        let out = render(app, vec![]);
        let (button, clip) = shapes(&out, "Load older messages")
            .into_iter()
            .next()
            .unwrap();
        let pos = button.visual_bounding_rect().center();
        assert!(clip.contains(pos));
        render(app, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            render(
                app,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
    };
    let complete_refresh = |app: &mut WeeChatApp, rows: Vec<serde_json::Value>| {
        let request = requests.lock().unwrap().pop().unwrap();
        let Request::Snapshot(raw, _, tag) = request else {
            panic!("expected tagged snapshot, got {request:?}")
        };
        assert_eq!(raw, "7");
        dispatch(
            app,
            "relay",
            json!({"request_id": tag, "code": 200, "body": rows}),
        );
    };
    click_load(&mut app);
    complete_refresh(&mut app, vec![]);
    click_load(&mut app);
    assert_eq!(
        requests.lock().unwrap().pop(),
        Some(Request::Send("7".into(), "/matrix history".into()))
    );
    let mut live = line(
        10,
        "Live message while paging",
        json!(["matrix_text", "matrix_id_$live:example.org",
            "matrix_sender_@alice:example.org", "notify_message"]),
    );
    live["date"] = json!("2026-12-10T09:00:00Z");
    event(&mut app, "relay", "buffer_line_added", 7, live.clone());
    event(
        &mut app,
        "relay",
        "buffer_line_added",
        7,
        line(
            1,
            "matrix_history_page added=0 exhausted=1 state=unavailable",
            json!(["matrix_history_page", "matrix_smart_filter"]),
        ),
    );
    complete_refresh(&mut app, vec![live]);
    render(&mut app, vec![]);
    let out = render(&mut app, vec![]);
    assert!(shapes(&out, "No older messages").is_empty());
    assert!(!shapes(&out, "Live message while paging").is_empty());
    assert!(shapes(&out, "Load older messages").is_empty());
    assert!(!shapes(&out, "Loading older messages").is_empty());

    assert!(requests.lock().unwrap().is_empty());
    crate::fork::matrix::history::tick(
        &mut app,
        &ctx,
        std::time::Instant::now() + std::time::Duration::from_secs(20),
    );
    let out = render(&mut app, vec![]);
    assert!(!shapes(&out, "Retry").is_empty());
}

#[test]
fn matrix_space_paging_is_inside_the_transcript_below_the_topic() {
    assert_room_list_position("+space", true, true);
}

#[test]
fn unnamed_matrix_space_starts_at_the_top_while_irc_keeps_bottom_follow() {
    assert_room_list_position("!space:example.org", true, true);
    assert_room_list_position("+channel", false, false);
}

fn assert_room_list_position(name: &str, matrix: bool, starts_at_top: bool) {
    let ctx = egui::Context::default();
    let (mut app, _) = capture_relay(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
        ctx.clone(),
    )));
    app.update_check = false;
    app.available_fonts.clear();
    app.show_inline_images = false;
    app.show_link_previews = false;
    app.emoji_rendering = false;
    app.show_buffers = true;
    app.show_titlebar = true;
    let topic = "Space rooms: showing 80 of 80. Type to filter; press Enter on a number or unique name to open/join.";
    let mut room = if matrix { live_matrix_room(7) } else { irc_channel(7) };
    let plugin = if matrix { "matrix.home" } else { "irc.libera" };
    room["name"] = json!(format!("{plugin}.{name}"));
    room["short_name"] = json!(name);
    if matrix {
        room["local_variables"]["alias"] = json!("");
        if name.starts_with('!') {
            room["local_variables"]["room_id"] = json!(name);
        }
    }
    room["title"] = json!(topic);
    room["nicklist"] = json!(false);
    room["input_multiline"] = json!(false);
    buffers(&mut app, "relay", vec![room]);
    app.select_buffer("relay/7".into());
    snapshot(
        &mut app,
        "relay",
        7,
        (1..=80)
            .map(|i| {
                let mut row = line(
                    i,
                    &format!("{i:>3}  [open room] Child {i}  !child{i}:example.org"),
                    json!([]),
                );
                row["prefix"] = json!("");
                row["notify_level"] = json!(0);
                row
            })
            .collect(),
    );
    for height in [1080, 970, 650] {
        let mut frame = eframe::Frame::_new_kittest();
        let out = (0..3)
            .map(|_| {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            egui::vec2(1920.0, height as f32),
                        )),
                        ..Default::default()
                    },
                    |ui| eframe::App::ui(&mut app, ui, &mut frame),
                );
                out.textures_delta.clear();
                out
            })
            .last()
            .unwrap();
        let first = shapes(&out, "[open room] Child 1 ").into_iter().any(|(text, clip)| {
            clip.contains_rect(text.visual_bounding_rect())
        });
        assert_eq!(first, starts_at_top, "first entry at height {height} for {name}");
        if !starts_at_top {
            assert!(shapes(&out, "[open room] Child 80 ").into_iter().any(|(text, clip)| {
                clip.contains_rect(text.visual_bounding_rect())
            }));
            continue;
        }
        let (heading, _) = shapes(&out, topic)
            .into_iter()
            .next()
            .expect("painted topic");
        let (button, clip) = shapes(&out, "Load older messages")
            .into_iter()
            .next()
            .expect("painted history button");
        let button = button.visual_bounding_rect();
        assert!(
            clip.contains_rect(button) && button.top() > heading.visual_bounding_rect().bottom(),
            "height {height}; button {button:?}, chat clip {clip:?}, topic {:?}",
            heading.visual_bounding_rect()
        );
    }
}

pub(crate) fn space_view(ctx: &egui::Context, app: &mut WeeChatApp, count: i64) {
    let draw = |app: &mut WeeChatApp| render_with_events(ctx, app, 1480.0, vec![]);
    let visible = |out: &egui::FullOutput, name: &str| {
        shapes(out, name).into_iter().any(|(text, clip)| {
            clip.contains_rect(text.visual_bounding_rect())
        })
    };
    draw(app);
    assert!(visible(&draw(app), "[open room] Child 1 "), "entry 1 is absent on open");
    assert_eq!(app.buffer_by_id("relay/7").unwrap().messages.len(), count as usize);

    let (viewport, _) = app.fork.send_reveal.viewport().expect("painted transcript");
    let wheel = vec![
        Event::PointerMoved(viewport.center()),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -100_000.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        },
    ];
    render_with_events(ctx, app, 1480.0, wheel);
    let last = format!("[open room] Child {count} ");
    assert!((0..12).any(|_| visible(&draw(app), &last)), "last entry is unreachable");
}
