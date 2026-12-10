use egui::{Color32, Context, Event, Pos2, Rect};

use crate::fork::ui::panels::{self, PanelBudget, Side, Visibility};

use super::fixtures::{buffers, irc_channel, matrix_room, matrix_thread};

fn frame_input(width: f32, events: Vec<Event>) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 500.0))),
        events,
        ..Default::default()
    }
}

struct Widths {
    buffers: Option<f32>,
    nicklist: Option<f32>,
    thread: Option<f32>,
}

fn solve(width: f32, buffers: Option<f32>, nicklist: Option<f32>, thread: Option<f32>) -> Widths {
    let budget = PanelBudget::new(width, thread).with_thread_visibility(&Visibility::default());
    let buffers = buffers
        .and_then(|w| budget.buffers_width(w))
        .map(|w| w.min((width * 0.40).max(80.0)));
    let remaining = width - buffers.unwrap_or_default();
    let nicklist = nicklist
        .filter(|_| budget.nicklist_visible(true, remaining, &Visibility::default()))
        .map(|w| budget.nicklist_width(remaining, w, (width * 0.30).max(80.0)));
    Widths {
        buffers,
        nicklist,
        thread: budget.fit_thread(remaining - nicklist.unwrap_or_default()),
    }
}

fn chat_width(width: f32, budget: &Widths) -> f32 {
    width
        - budget.buffers.unwrap_or_default()
        - budget.nicklist.unwrap_or_default()
        - budget.thread.unwrap_or_default()
}

#[test]
fn supplied_767px_failure_hides_buffers_instead_of_crushing_messages() {
    let budget = solve(767.0, Some(400.0), Some(180.0), Some(367.0));
    assert_eq!(budget.buffers, None);
    assert_eq!(budget.nicklist, None);
    assert!(budget.thread.unwrap() >= 360.0);
    assert!(chat_width(767.0, &budget) >= 398.0);
}

#[test]
fn nicklist_hides_after_it_reaches_its_minimum_width() {
    let budget = solve(400.0, None, Some(180.0), None);
    assert_eq!(budget.nicklist, None);
    assert_eq!(chat_width(400.0, &budget), 400.0);
    let budget = solve(490.0, None, Some(180.0), None);
    assert_eq!(budget.nicklist, Some(80.0));
    assert_eq!(chat_width(490.0, &budget), 410.0);
    let budget = solve(640.0, None, Some(180.0), None);
    assert_eq!(budget.nicklist, Some(96.0));
    assert_eq!(chat_width(640.0, &budget), 544.0);
}

#[test]
fn passive_sidebars_yield_to_chat_on_phone_sized_windows() {
    let narrow = solve(400.0, Some(400.0), Some(180.0), None);
    assert_eq!(narrow.buffers, None);
    assert_eq!(narrow.nicklist, None);
    assert_eq!(chat_width(400.0, &narrow), 400.0);

    let wide = solve(840.0, Some(240.0), Some(120.0), None);
    assert_eq!(wide.buffers, Some(126.0));
    assert_eq!(wide.nicklist, None);
    assert_eq!(chat_width(840.0, &wide), 714.0);
}

#[test]
fn thread_layout_never_starves_the_chat_at_supported_sizes() {
    for width in [1366.0_f32, 1024.0, 900.0, 767.0, 640.0, 400.0] {
        let budget = solve(width, Some(400.0), Some(180.0), Some(380.0));
        assert!(chat_width(width, &budget) + 0.01 >= 360.0);
        assert_eq!(budget.thread.is_some(), width >= 580.0);
        assert_eq!(budget.nicklist.is_some(), width == 1366.0);
    }
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn temporary_side_panel_clamp_does_not_survive_window_expansion() {
    fn render(ctx: &Context, preferred: &mut f32, width: f32, events: Vec<Event>) -> f32 {
        let mut rendered = 0.0;
        ctx.run_ui(frame_input(width, events), |ui| {
            let budget = solve(width, Some(*preferred), None, None);
            let panel = panels::size(
                egui::Panel::left("buffers_panel").frame(egui::Frame::NONE.fill(Color32::BLACK)),
                budget.buffers.unwrap(),
            );
            let response = panel.show(ui, |_| {}).response;
            rendered = response.rect.width();
            Side::Buffers.resize(ui, response.rect, preferred);
        })
        .drop_without_applying_deltas();
        rendered
    }

    let ctx = Context::default();
    let mut preferred = 230.0;
    let start = egui::pos2(230.0, 200.0);
    let end = egui::pos2(350.0, 200.0);
    assert_eq!(render(&ctx, &mut preferred, 1600.0, vec![]), 230.0);
    render(
        &ctx,
        &mut preferred,
        1600.0,
        vec![Event::PointerMoved(start)],
    );
    render(&ctx, &mut preferred, 1600.0, vec![pointer(start, true)]);
    render(&ctx, &mut preferred, 1600.0, vec![Event::PointerMoved(end)]);
    render(&ctx, &mut preferred, 1600.0, vec![pointer(end, false)]);
    assert_eq!(preferred, 350.0);
    assert_eq!(render(&ctx, &mut preferred, 600.0, vec![]), 90.0);
    assert_eq!(preferred, 350.0);
    assert_eq!(render(&ctx, &mut preferred, 1600.0, vec![]), 350.0);
    let past_fixed_edge = egui::pos2(-120.0, 200.0);
    render(&ctx, &mut preferred, 1600.0, vec![Event::PointerMoved(end)]);
    render(&ctx, &mut preferred, 1600.0, vec![pointer(end, true)]);
    render(
        &ctx,
        &mut preferred,
        1600.0,
        vec![Event::PointerMoved(past_fixed_edge)],
    );
    render(
        &ctx,
        &mut preferred,
        1600.0,
        vec![pointer(past_fixed_edge, false)],
    );
    assert_eq!(preferred, 80.0);
}

#[test]
fn narrow_rows_stack_metadata_above_full_width_message_content() {
    fn render(width: f32) -> (Rect, Rect, f32) {
        let mut observed = None;
        Context::default()
            .run_ui(frame_input(width, vec![]), |ui| {
                let left = ui.max_rect().left();
                let layout = egui::Layout::left_to_right(egui::Align::TOP);
                ui.with_layout(
                    panels::message_layout(layout, panels::stacked(width)),
                    |ui| {
                        let mut meta = Rect::NOTHING;
                        panels::row_metadata(ui, |ui| {
                            meta = ui.label("12:00 Alice").rect;
                        });
                        let msg = ui.allocate_space(egui::vec2(ui.available_width(), 15.0)).1;
                        observed = Some((meta, msg, left));
                    },
                );
            })
            .drop_without_applying_deltas();
        observed.unwrap()
    }
    let (meta, msg, left) = render(400.0);
    assert!(msg.top() >= meta.bottom());
    assert_eq!(msg.left(), left);
    assert!(msg.width() >= 390.0);

    let (meta, msg, _) = render(640.0);
    assert!(msg.left() >= meta.right());
    assert_eq!(msg.top(), meta.top());
}

#[test]
fn sidebar_visibility_excludes_threads_hidden_rows_and_collapsed_children() {
    let ctx = Context::default();
    let mut app =
        crate::ui::app::WeeChatApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    app.update_check = false;
    let mut server = matrix_room(1);
    server["short_name"] = "home".into();
    server["local_variables"]["type"] = "server".into();
    let mut room = matrix_room(2);
    room["short_name"] = "#a-deliberately-long-matrix-room-name".into();
    room["local_variables"]["alias"] = "".into();
    let mut hidden = irc_channel(4);
    hidden["short_name"] = "#hidden".into();
    hidden["hidden"] = true.into();
    let mut control = irc_channel(5);
    control["short_name"] = "#irc".into();
    buffers(
        &mut app,
        "relay",
        vec![server, room, matrix_thread(3), hidden, control],
    );
    app.show_buffers = true;
    app.show_hidden_buffers = false;
    let mut frame = eframe::Frame::_new_kittest();
    let mut render = |app: &mut crate::ui::app::WeeChatApp| {
        let mut width = 0.0;
        let mut output = ctx.run_ui(frame_input(1300.0, vec![]), |ui| {
            eframe::App::ui(app, ui, &mut frame);
            let panel_id = ui.scope_id().with_salt(egui::IdSalt::new("buffers_panel"));
            width = egui::containers::panel::PanelState::load(ui.ctx(), panel_id)
                .unwrap()
                .size()
                .x;
            let glyphs = [crate::ui::icons::CARET_DOWN, crate::ui::icons::CARET_RIGHT].concat();
            assert!(
                ui.fonts_mut(|fonts| fonts.has_glyphs(&egui::FontId::proportional(8.0), &glyphs))
            );
        });
        output.textures_delta.clear();
        (width, output.shapes)
    };

    render(&mut app); // Apply the font definitions queued during app setup.
    let (expanded, shapes) = render(&mut app);
    let painted = |shapes: &[egui::epaint::ClippedShape], label: &str| {
        shapes
            .iter()
            .any(|shape| anchor(&shape.shape, label).is_some())
    };
    assert!(painted(&shapes, "#a-deliberately-long-matrix-room-name"));
    assert!(painted(&shapes, "#irc"));
    assert!(!painted(&shapes, "thread root"));
    assert!(!painted(&shapes, "#hidden"));
    assert_eq!(app.buffers_width, 0.0, "automatic width stays automatic");
    let measured = app.fork.sidebar_width.measurements.get();
    assert_eq!(render(&mut app).0, expanded);
    assert_eq!(app.fork.sidebar_width.measurements.get(), measured);
    app.font_size += 2.0;
    let expanded = render(&mut app).0;
    assert!(app.fork.sidebar_width.measurements.get() > measured);

    let group = crate::ui::app::group_key(app.buffer_by_id("relay/1").unwrap());
    app.collapsed_servers.insert(group);
    let (collapsed, shapes) = render(&mut app);
    assert!(collapsed < expanded);
    assert!(!painted(&shapes, "#a-deliberately-long-matrix-room-name"));
    assert!(painted(&shapes, "#irc"));
    app.buffers_width = 220.0;
    assert_eq!(render(&mut app).0, 220.0);
}

fn anchor(shape: &egui::Shape, text: &str) -> Option<Pos2> {
    match shape {
        egui::Shape::Text(shape) if shape.galley.text() == text => Some(shape.pos),
        egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| anchor(shape, text)),
        _ => None,
    }
}

#[test]
fn nicklist_and_message_rows_use_the_same_compact_breakpoint() {
    use super::{
        fixtures::{line, snapshot},
        ui::irc_capture,
    };
    use crate::ui::app::WeeChatApp;

    let ctx = Context::default();
    let (mut app, _) = irc_capture(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
        ctx.clone(),
    )));
    app.show_nicklist = true;
    app.nicklist_width = 180.0;
    app.update_check = false;
    snapshot(
        &mut app,
        "relay",
        7,
        vec![line(
            1,
            "chat width witness",
            serde_json::json!(["irc_privmsg", "nick_alice"]),
        )],
    );
    let mut frame = eframe::Frame::_new_kittest();
    let mut render = |width| {
        app.show_buffers = width <= 400.0;
        let mut output = ctx.run_ui(frame_input(width, vec![]), |ui| {
            eframe::App::ui(&mut app, ui, &mut frame);
        });
        output.textures_delta.clear();
        let find = |text| {
            output
                .shapes
                .iter()
                .find_map(|shape| anchor(&shape.shape, text))
        };
        (
            find("USERS (0)").is_some(),
            find("BUFFERS").is_some(),
            find("alice").unwrap(),
            find("chat width witness").unwrap(),
        )
    };

    let (nicklist, _, author, body) = render(640.0);
    assert!(nicklist);
    assert!(
        (author.y - body.y).abs() < 3.0,
        "nicklist should leave a whole inline chat row"
    );
    assert!(body.x > author.x);
    let (nicklist, buffers, author, body) = render(400.0);
    assert!(!nicklist);
    assert!(!buffers);
    assert!(
        body.y > author.y + 4.0,
        "phone layout stacks the body below the author"
    );
}

#[test]
fn budget_hiding_restores_with_spare_width_and_respects_preferences() {
    let state = Visibility::default();
    for (width, enabled, expected) in [
        (440.0, true, true),
        (439.0, true, false),
        (440.0, true, false),
        (463.0, true, false),
        (464.0, true, true),
        (900.0, false, false),
        (440.0, true, true),
    ] {
        assert_eq!(
            PanelBudget::new(width, None).buffers_visible(enabled, &state),
            expected
        );
    }
    for (width, enabled, expected) in [
        (440.0, true, true),
        (439.0, true, false),
        (440.0, true, false),
        (463.0, true, false),
        (464.0, true, true),
        (900.0, false, false),
        (440.0, true, true),
    ] {
        assert_eq!(
            PanelBudget::new(width, None).nicklist_visible(enabled, width, &state),
            expected
        );
    }
}

#[test]
fn open_thread_yields_only_to_chat_and_keeps_its_draft_across_resize() {
    use super::{fixtures::live_matrix_room, ui::irc_capture};
    use crate::{fork::matrix::threads::OpenThread, ui::app::WeeChatApp};
    use egui::containers::panel::PanelState;

    let ctx = Context::default();
    let (mut app, _) = irc_capture(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
        ctx.clone(),
    )));
    buffers(
        &mut app,
        "relay",
        vec![live_matrix_room(8), matrix_thread(9)],
    );
    app.select_buffer("relay/8".into());
    app.update_check = false;
    app.show_buffers = true;
    app.show_nicklist = true;
    app.buffers_width = 110.0;
    app.nicklist_width = 180.0;
    let key = app
        .fork
        .matrix
        .buffer("relay/9")
        .unwrap()
        .thread_key(&"relay".into())
        .unwrap();
    let mut thread = OpenThread::new(key, "#room".into());
    thread.draft = "Keep this draft".into();
    app.fork.thread = Some(thread);

    let mut frame = eframe::Frame::_new_kittest();
    let mut panel_ids = [egui::Id::NULL; 3];
    for (width, expected) in [
        (1366.0, [true, true, true]),
        (900.0, [false, false, true]),
        (640.0, [false, false, true]),
        (400.0, [false, false, false]),
        (580.0, [true, false, false]),
        (640.0, [false, false, true]),
        (1366.0, [true, true, true]),
    ] {
        let names = ["buffers_panel", "nicks_panel_2", "matrix-thread"];
        for id in panel_ids {
            ctx.data_mut(|data| data.remove::<PanelState>(id));
        }
        let output = ctx.run_ui(frame_input(width, vec![]), |ui| {
            panel_ids = names.map(|name| ui.scope_id().with_salt(egui::IdSalt::new(name)));
            eframe::App::ui(&mut app, ui, &mut frame);
        });
        output.drop_without_applying_deltas();
        let rendered = panel_ids.map(|id| PanelState::load(&ctx, id));
        assert_eq!(
            rendered.map(|panel| panel.is_some()),
            expected,
            "window={width}"
        );
        let chat = width
            - rendered
                .iter()
                .flatten()
                .map(|panel| panel.size().x)
                .sum::<f32>();
        assert!(chat >= 359.0, "window={width}, chat={chat}");
        let thread = app.fork.thread.as_ref().unwrap();
        assert_eq!(thread.composer_id.is_some(), expected[2]);
        assert_eq!(thread.draft, "Keep this draft");
    }
}

#[tokio::test]
async fn stacked_matrix_row_keeps_reply_image_author_link_and_menu() {
    use super::{
        fixtures::{event, line, live_matrix_room, media_tags, reply_tags, snapshot},
        ui::capture_matrix_batches,
    };
    use crate::fork::matrix::media::Cache;
    use crate::{
        fork::ui::text::twemoji_url,
        ui::app::{ImageState, WeeChatApp},
    };
    use serde_json::json;
    use std::time::Duration;
    let ctx = Context::default();
    let (mut app, batches, _) = capture_matrix_batches(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    buffers(&mut app, "relay", vec![irc_channel(7), live_matrix_room(8)]);
    app.select_buffer("relay/8".into());
    app.update_check = false;
    app.show_inline_images = true;
    app.fork.previews = Cache::for_test().into();
    app.show_link_previews = false;
    app.emoji_rendering = true;
    let texture = ctx.load_texture(
        "synthetic author emoji",
        egui::ColorImage::filled([1, 1], Color32::WHITE),
        egui::TextureOptions::LINEAR,
    );
    let texture_id = texture.id();
    app.image_cache
        .insert(twemoji_url("🇬🇪"), ImageState::Loaded(texture));
    let url = "https://example.org/stacked";
    let mut tags = media_tags("mxc://example.org/stacked-photo")
        .as_array()
        .unwrap()
        .clone();
    tags[0] = json!("matrix_id_$reply:example.org");
    tags.extend([
        json!("matrix_sender_@stacked:example.org"),
        json!("nick_🇬🇪 Alice"),
        json!("prefix_nick_alice"),
        json!("notify_none"),
        json!("no_highlight"),
    ]);
    let mut message = super::fixtures::matrix_backlog_line(42, url, json!(tags));
    message["prefix"] = "🇬🇪 Alice".into();
    message["highlight"] = true.into();
    let mut header = reply_tags().as_array().unwrap().clone();
    // Keep the synthetic header legible without an additional emoji texture.
    header.retain(|tag| {
        !tag.as_str()
            .unwrap()
            .starts_with("matrix_reply_sender_hex_")
    });
    header.extend([
        json!("matrix_reply_sender_hex_416c696365"),
        json!("notify_none"),
        json!("no_highlight"),
    ]);
    snapshot(
        &mut app,
        "relay",
        8,
        vec![
            line(40, "read message", json!([])),
            super::fixtures::matrix_backlog_line(41, "Reply to Alice:", json!(header)),
            message,
        ],
    );
    app.buffer_by_id_mut("relay/8").unwrap().visit_start_marker_id = Some("40".into());
    let mut frame = eframe::Frame::_new_kittest();
    let mut render = |app: &mut WeeChatApp, events| {
        ctx.run_ui(frame_input(400.0, events), |ui| {
            eframe::App::ui(app, ui, &mut frame)
        })
    };
    render(&mut app, vec![]).drop_without_applying_deltas();
    render(&mut app, vec![]).drop_without_applying_deltas();
    let batch = batches
        .lock()
        .unwrap()
        .pop()
        .expect("stacked row requests Matrix media");
    assert_eq!(batch.buffer_id, 8);
    let path = batch.commands[0].split_ascii_whitespace().last().unwrap();
    image::RgbImage::from_pixel(90, 54, image::Rgb([13, 120, 230]))
        .save_with_format(path, image::ImageFormat::Png)
        .unwrap();
    event(
        &mut app,
        "relay",
        "buffer_line_added",
        8,
        line(
            43,
            &format!("matrix: Successfully downloaded media to {path}"),
            json!([]),
        ),
    );
    batch.sent.send(Ok(())).unwrap_or_default();
    let mut output = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let output = render(&mut app, vec![]);
            let texture = ctx
                .tex_manager()
                .read()
                .allocated()
                .find_map(|(id, meta)| (meta.name == "Matrix image").then_some(*id));
            if ctx.tessellate(output.shapes.clone(), output.pixels_per_point).iter().any(|p| matches!(
                &p.primitive, egui::epaint::Primitive::Mesh(mesh) if Some(mesh.texture_id) == texture && p.clip_rect.intersects(mesh.calc_bounds())
            )) {
                break output;
            }
            output.drop_without_applying_deltas();
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the stacked row must paint the decoded Matrix image");
    output.textures_delta.clear();
    assert!(
        output
            .shapes
            .iter()
            .any(|s| anchor(&s.shape, "Reply to Alice").is_some()),
        "the stacked row paints the reply card"
    );
    let link = output.shapes.iter().find_map(|s| anchor(&s.shape, url));
    let author = output.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Mesh(mesh) if mesh.texture_id == texture_id => Some(mesh.calc_bounds()),
        _ => None,
    });
    let link = link.expect("the stacked row paints a link");
    let card = output.shapes.iter().find_map(|s| anchor(&s.shape, "Reply to Alice")).unwrap();
    let divider = output.shapes.iter().find_map(|s| anchor(&s.shape, "Unread messages")).unwrap();
    let media_texture = ctx.tex_manager().read().allocated()
        .find_map(|(id, meta)| (meta.name == "Matrix image").then_some(*id)).unwrap();
    let preview = ctx.tessellate(output.shapes.clone(), output.pixels_per_point).iter().find_map(|p| {
        match &p.primitive {
            egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == media_texture
                && p.clip_rect.intersects(mesh.calc_bounds()) => Some(mesh.calc_bounds()),
            _ => None,
        }
    }).unwrap();
    let bar = output.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Rect(rect) if rect.fill.a() == 210 && rect.rect.width() == 3.0 => Some(rect.rect),
        _ => None,
    }).expect("the stacked row paints the attention bar");
    let tint = output.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Rect(rect) if rect.fill.a() == 18 && rect.rect.contains(link) => Some(rect.rect),
        _ => None,
    }).expect("the stacked row paints the attention background");
    assert_eq!(bar.y_range(), tint.y_range());
    assert!(bar.top() > divider.y);
    assert!(bar.top() <= author.unwrap().top());
    assert!(bar.y_range().contains(card.y));
    assert!(bar.bottom() >= preview.bottom() - 1.0);
    output.drop_without_applying_deltas();
    let author = author.expect("Matrix author seam paints the emoji texture");
    assert!(
        author.bottom() <= link.y + 1.0,
        "the author is above the body"
    );
    let position = link + egui::vec2(8.0, 6.0);
    render(&mut app, vec![Event::PointerMoved(position)]).drop_without_applying_deltas();
    let mut click = |app: &mut WeeChatApp, button| {
        let event = |pressed| Event::PointerButton {
            pos: position,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        render(app, vec![event(true)]).drop_without_applying_deltas();
        render(app, vec![event(false)])
    };
    let opened = click(&mut app, egui::PointerButton::Primary);
    assert!(opened
        .platform_output
        .commands
        .iter()
        .any(|cmd| matches!(cmd,
        egui::OutputCommand::OpenUrl(open) if open.url == url)));
    opened.drop_without_applying_deltas();
    click(&mut app, egui::PointerButton::Secondary).drop_without_applying_deltas();
    let target = app
        .fork
        .row_menu
        .as_ref()
        .expect("right click captures the Matrix row");
    assert_eq!(target.buffer_id, "relay/8");
    assert_eq!(target.line_id, "42");
}
#[test]
fn saved_panel_widths_yield_to_the_chat_and_message_body() {
    use super::{
        fixtures::{app as make_app, line, live_matrix_room, snapshot},
        ui::capture_relay,
    };
    use egui::containers::panel::PanelState;
    use serde_json::json;

    let (mut app, _) = capture_relay(make_app());
    app.update_check = false;
    app.buffers_width = 400.0;
    app.nicklist_width = 530.0;
    app.show_buffers = true;
    app.show_nicklist = true;
    app.show_timestamps = true;
    app.prefix_align_max = 0;
    let name = "The extremely long sender name that cannot occupy half of the transcript";
    let mut room = live_matrix_room(7);
    room["local_variables"]["matrix_members_v1"] = json!([{
        "user_id":"@alice:example.org", "display_name":name, "nick":"alice",
        "membership":"join", "role":"member", "power_level":0,
        "avatar_mxc":"mxc://example.org/long-name"
    }])
    .to_string()
    .into();
    buffers(&mut app, "relay", vec![room]);
    let mut row = line(
        1,
        "Message width witness",
        json!([
            "matrix_text",
            "matrix_id_$line:example.org",
            "matrix_sender_@alice:example.org"
        ]),
    );
    row["prefix"] = name.into();
    snapshot(&mut app, "relay", 7, vec![row]);
    app.select_buffer("relay/7".into());

    let ctx = Context::default();
    crate::ui::fonts::apply(&ctx, "", 0);
    let mut frame = eframe::Frame::_new_kittest();
    let mut panel_ids = [egui::Id::NULL; 2];
    for width in [1920.0_f32, 1440.0, 1100.0, 800.0, 1920.0] {
        let mut render = |app: &mut crate::ui::app::WeeChatApp, panel_ids: &mut [egui::Id; 2]| {
            ctx.run_ui(frame_input(width, vec![]), |ui| {
                *panel_ids = ["buffers_panel", "nicks_panel_2"]
                    .map(|name| ui.scope_id().with_salt(egui::IdSalt::new(name)));
                eframe::App::ui(app, ui, &mut frame);
            })
        };
        render(&mut app, &mut panel_ids).drop_without_applying_deltas();
        for id in panel_ids {
            ctx.data_mut(|data| data.remove::<PanelState>(id));
        }
        let mut output = render(&mut app, &mut panel_ids);
        output.textures_delta.clear();
        let chat = width
            - panel_ids
                .iter()
                .filter_map(|id| PanelState::load(&ctx, *id))
                .map(|state| state.size().x)
                .sum::<f32>();
        let left = PanelState::load(&ctx, panel_ids[0]).unwrap().size().x;
        let nicklist = PanelState::load(&ctx, panel_ids[1]).map(|state| state.size().x);
        assert!(
            chat + 1.0 >= 480.0_f32.min(0.45 * width),
            "window={width}, chat={chat}"
        );
        assert_eq!(
            left,
            match width as u32 {
                800 => 120.0,
                1100 => 165.0,
                1440 => 335.0,
                _ => 400.0,
            }
        );
        if width == 800.0 {
            assert_eq!(nicklist, None);
        } else if width == 1920.0 {
            assert_eq!(nicklist, Some(530.0));
        }
        let viewport = app.fork.send_reveal.viewport().unwrap().0;
        let body = output
            .shapes
            .iter()
            .find_map(|shape| anchor(&shape.shape, "Message width witness"))
            .expect("the message remains legible");
        let usable_body = viewport.right() - 16.0 - body.x;
        assert!(
            usable_body + 2.0 >= viewport.width() * 0.55,
            "window={width}, body={usable_body}, viewport={viewport:?}"
        );
        assert_eq!((app.buffers_width, app.nicklist_width), (400.0, 530.0));
    }
}
#[test]
fn resize_tooltip_follows_the_hover_point_and_closes_during_and_after_a_drag() {
    let ctx = Context::default();
    ctx.global_style_mut(|style| style.interaction.tooltip_delay = 0.1);
    let mut time = 0.0;
    let mut preferred = 230.0;
    let mut render = |events| {
        time += 0.2;
        let mut input = frame_input(900.0, events);
        input.time = Some(time);
        let mut output = ctx.run_ui(input, |ui| {
            let panel = panels::size(egui::Panel::left("buffers_panel"), preferred);
            let rect = panel.show(ui, |_| {}).response.rect;
            Side::Buffers.resize(ui, rect, &mut preferred);
        });
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .find_map(|shape| anchor(&shape.shape, "Resize buffer list"))
    };

    let start = egui::pos2(230.0, 130.0);
    let end = egui::pos2(340.0, 130.0);
    render(vec![]);
    render(vec![Event::PointerMoved(start)]);
    render(vec![]);
    let tip = render(vec![]).expect("hover shows the divider tooltip");
    assert!(
        (tip.y - start.y).abs() < 60.0,
        "pointer={start:?}, tooltip={tip:?}"
    );
    assert!(render(vec![pointer(start, true)]).is_none());
    assert!(render(vec![Event::PointerMoved(end)]).is_none());
    assert!(render(vec![pointer(end, false)]).is_none());
    for _ in 0..6 {
        assert!(render(vec![]).is_none(), "resting on the released divider");
    }
    assert!(render(vec![Event::PointerMoved(egui::pos2(650.0, 400.0))]).is_none());
    assert!(render(vec![]).is_none());
    render(vec![Event::PointerMoved(end)]);
    render(vec![]);
    assert!(render(vec![]).is_some(), "leaving and re-entering restores help");
    assert_eq!(preferred, 340.0, "the divider still resizes the panel");
}

#[test]
fn matrix_direct_chat_has_the_sidebar_name_as_its_title() {
    use super::fixtures::live_matrix_room;
    use super::ui::capture_relay;
    use crate::ui::app::WeeChatApp;
    use serde_json::json;

    let ctx = Context::default();
    let (mut app, _) = capture_relay(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
        ctx.clone(),
    )));
    app.update_check = false;
    app.show_buffers = true;
    app.show_titlebar = true;
    app.buffers_width = 230.0;
    let mut matrix = live_matrix_room(7);
    matrix["local_variables"]["type"] = json!("private");
    matrix["local_variables"]["alias"] = json!("");
    matrix["title"] = json!("");
    matrix["short_name"] = json!("Alice Example");
    let mut irc = irc_channel(8);
    irc["local_variables"]["type"] = json!("private");
    irc["title"] = json!("");
    irc["short_name"] = json!("IRC peer");
    buffers(&mut app, "relay", vec![matrix, irc]);

    let mut frame = eframe::Frame::_new_kittest();
    for (id, expected_name, expected_title) in [
        ("relay/7", "Alice Example", true),
        ("relay/8", "IRC peer", false),
    ] {
        app.select_buffer(id.into());
        let mut panel_id = egui::Id::NULL;
        let mut render = || {
            ctx.run_ui(frame_input(900.0, vec![]), |ui| {
                panel_id = ui.scope_id().with_salt(egui::IdSalt::new("buffers_panel"));
                eframe::App::ui(&mut app, ui, &mut frame);
            })
        };
        render().drop_without_applying_deltas();
        let mut output = render();
        output.textures_delta.clear();
        let labels = output
            .shapes
            .iter()
            .filter_map(|shape| anchor(&shape.shape, expected_name));
        let locations = labels.collect::<Vec<_>>();
        let divider = egui::containers::panel::PanelState::load(&ctx, panel_id)
            .unwrap()
            .size()
            .x;
        assert!(locations.iter().any(|pos| pos.x < divider));
        assert_eq!(
            locations.iter().any(|pos| pos.x > divider),
            expected_title,
            "chat title for {id}"
        );
    }
}

#[tokio::test]
async fn resized_topic_and_dm_composers_keep_their_drafts_and_painted_attachment_target() {
    use super::{fixtures::live_matrix_room, ui::capture_matrix_batches};
    use crate::{
        fork::ui::composer,
        ui::{app::WeeChatApp, input::input_id},
    };
    use serde_json::json;
    use std::{
        path::{Path, PathBuf},
        sync::Arc,
        time::Duration,
    };

    #[derive(Debug)]
    struct DropFile(PathBuf);
    impl egui::DroppedFile for DropFile {
        fn path(&self) -> &Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            panic!("a file with a path should use the path")
        }
    }

    let ctx = Context::default();
    let (mut app, batches, _) = capture_matrix_batches(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    app.show_titlebar = true;
    app.show_buffers = true;
    app.show_nicklist = true;
    app.show_inline_images = false;
    app.show_link_previews = false;
    app.buffers_width = 400.0;
    app.nicklist_width = 530.0;

    let mut room = live_matrix_room(7);
    room["title"] = json!("Synthetic room topic ".repeat(10));
    let mut dm = live_matrix_room(8);
    dm["name"] = json!("matrix.home.layout-dm");
    dm["short_name"] = json!("Layout peer");
    dm["title"] = json!("");
    dm["local_variables"]["alias"] = json!("");
    dm["local_variables"]["type"] = json!("private");
    dm["local_variables"]["room_id"] = json!("!layout-dm:example.org");
    buffers(&mut app, "relay", vec![room, dm]);
    app.select_buffer("relay/8".into());
    app.input_text = "DM draft".into();
    let dm_editor = composer::input_id(&app, input_id());
    app.select_buffer("relay/7".into());
    app.input_text = "Room draft".into();
    let room_editor = composer::input_id(&app, input_id());
    assert_ne!(dm_editor, room_editor);

    let mut frame = eframe::Frame::_new_kittest();
    let mut render = |app: &mut WeeChatApp, width, events, files| {
        let mut input = frame_input(width, events);
        input.dropped_files = files;
        let mut output = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
        output.textures_delta.clear();
        output
    };
    render(&mut app, 1920.0, vec![], vec![]);
    render(&mut app, 800.0, vec![], vec![]);
    let narrow = render(&mut app, 800.0, vec![], vec![]);
    assert_eq!(composer::input_id(&app, input_id()), room_editor);
    let send = narrow
        .shapes
        .iter()
        .find_map(|shape| anchor(&shape.shape, "Send"))
        .unwrap();
    let send = send + egui::vec2(8.0, 6.0);
    render(&mut app, 800.0, vec![Event::PointerMoved(send)], vec![]);
    for pressed in [true, false] {
        render(&mut app, 800.0, vec![pointer(send, pressed)], vec![]);
    }
    let send = batches
        .lock()
        .unwrap()
        .pop()
        .expect("the visible room sent its draft");
    assert_eq!(send.buffer_id, 7);
    assert_eq!(send.commands, ["Room draft"]);
    send.ack.unwrap().resolve(Ok(()));
    send.sent.send(Ok(())).unwrap();
    render(&mut app, 800.0, vec![], vec![]);

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    app.select_buffer("relay/8".into());
    render(
        &mut app,
        1920.0,
        vec![],
        vec![Arc::new(DropFile(path.clone()))],
    );
    assert!(
        !app.fork.attachments.in_progress(),
        "a drop from the previous room must be refused"
    );
    let wide = render(&mut app, 1920.0, vec![], vec![]);
    assert!(wide
        .shapes
        .iter()
        .any(|shape| anchor(&shape.shape, "Layout peer").is_some_and(|pos| pos.x > 400.0)));
    assert_eq!(composer::input_id(&app, input_id()), dm_editor);
    assert_eq!(app.input_text, "DM draft");
    render(&mut app, 1100.0, vec![], vec![Arc::new(DropFile(path))]);
    let upload = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            render(&mut app, 1100.0, vec![], vec![]);
            if let Some(batch) = batches.lock().unwrap().pop() {
                break batch;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the painted DM received the drop after resize");
    assert_eq!(upload.buffer_id, 8);
    assert!(upload.upload.is_some());
    assert_eq!(app.input_text, "DM draft");
}

#[test]
fn restored_room_scrolls_into_view_once_and_leaves_manual_scrolling_alone() {
    use super::{
        fixtures::{dispatch, live_matrix_room, matrix_backlog_line, snapshot},
        ui::{capture_relay_details, Request},
    };
    use crate::relay::models::BufferActivity;
    use crate::{fork::session::SelectionRestore, ui::app::WeeChatApp};
    use egui::{Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase};
    use serde_json::json;

    let ctx = Context::default();
    let (mut app, requests) = capture_relay_details(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
        ctx.clone(),
    )));
    app.update_check = false;
    app.sync_read_weechat = true;
    app.follow_weechat = true;
    app.show_buffers = true;
    app.buffers_width = 230.0;
    app.show_nicklist = false;

    let mut rows = (1..=45)
        .map(|number| {
            let mut row = live_matrix_room(number);
            row["name"] = json!(format!("matrix.home.room-{number}"));
            row["short_name"] = json!(format!("room-{number}"));
            row["local_variables"]["room_id"] = json!(format!("!room-{number}:example.org"));
            row["local_variables"]["alias"] = json!("");
            row
        })
        .collect::<Vec<_>>();
    let target = rows.pop().unwrap();
    let mut hidden = target.clone();
    hidden["hidden"] = json!(true);
    rows.push(hidden);
    buffers(&mut app, "relay", rows);
    // Stage the pending selection after preparing the offscreen sidebar fixture.
    app.fork.selection_restore = SelectionRestore::new(Some("relay/matrix.home.room-45".into()));
    snapshot(
        &mut app,
        "relay",
        45,
        vec![matrix_backlog_line(10, "Unread after restore", json!([
            "matrix_text", "matrix_id_$restore:example.org", "matrix_sender_@alice:example.org",
            "nick_alice", "notify_none", "no_highlight"
        ]))],
    );
    dispatch(&mut app, "relay", json!({"request_id":"_hotlist", "code":200, "body":[
        {"buffer_id":45.0, "priority":3, "count":[0,1,0,1]}
    ]}));
    let badge = |app: &WeeChatApp| {
        let room = app.buffer_by_id("relay/45").unwrap();
        (room.activity, room.unread_count)
    };
    assert_eq!(badge(&app), (BufferActivity::Highlight, 2));
    assert_ne!(app.selected_buffer_id.as_deref(), Some("relay/45"));

    let mut frame = eframe::Frame::_new_kittest();
    let mut time = 0.0;
    let mut render = |app: &mut WeeChatApp, events, focused| {
        time += 0.1;
        let mut input = frame_input(900.0, events);
        input.time = Some(time);
        input.focused = focused;
        let mut output = ctx.run_ui(input, |ui| {
            eframe::App::ui(app, ui, &mut frame);
        });
        output.textures_delta.clear();
        let visible = |text| {
            output.shapes.iter().any(|shape| {
                anchor(&shape.shape, text)
                    .is_some_and(|pos| shape.clip_rect.expand(1.0).contains(pos))
            })
        };
        (visible("room-1"), visible("• room-45") || visible("room-45"))
    };
    for _ in 0..4 {
        render(&mut app, vec![], false);
    }
    assert_eq!(render(&mut app, vec![], false), (true, false));

    requests.lock().unwrap().clear();
    app.collapsed_servers.insert("relay|home".into());
    let mut unhidden = target;
    unhidden["hidden"] = json!(false);
    dispatch(&mut app, "relay", json!({
        "event_name":"buffer_unhidden", "buffer_id":45, "body":unhidden
    }));
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/45"));
    for _ in 0..4 {
        render(&mut app, vec![], false);
    }
    assert_eq!(render(&mut app, vec![], false), (false, true));
    assert_eq!(badge(&app), (BufferActivity::Highlight, 2));

    render(
        &mut app,
        vec![
            Event::PointerMoved(egui::pos2(90.0, 180.0)),
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: egui::vec2(0.0, 4000.0),
                phase: TouchPhase::Move,
                source: MouseWheelSource::Wheel,
                modifiers: Modifiers::NONE,
            },
        ],
        false,
    );
    for _ in 0..10 {
        render(&mut app, vec![], false);
    }
    assert_eq!(render(&mut app, vec![], false), (true, false));
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/45"));
    assert_eq!(badge(&app), (BufferActivity::Highlight, 2));
    assert!(app.fork.session.read_markers.is_empty());
    crate::fork::read_state::sync_tick(
        &mut app,
        &ctx,
        std::time::Instant::now() + std::time::Duration::from_secs(3),
    );
    {
        let before_focus = requests.lock().unwrap();
        assert!(before_focus.iter().any(|request| matches!(request, Request::Selection(id, _) if id == "45")));
        assert!(before_focus.iter().all(|request| matches!(request, Request::Selection(..))));
    }
    for _ in 0..3 {
        render(&mut app, vec![], true);
    }
    assert_eq!(badge(&app), (BufferActivity::None, 0));
    assert_eq!(app.buffer_by_id("relay/45").unwrap().last_read_id.as_deref(), Some("10"));
    crate::fork::read_state::sync_tick(
        &mut app,
        &ctx,
        std::time::Instant::now() + std::time::Duration::from_secs(3),
    );
    let writes: Vec<_> = requests.lock().unwrap().iter()
        .filter(|request| !matches!(request, Request::Selection(..)))
        .cloned()
        .collect();
    assert_eq!(writes, [
        Request::Send("45".into(), "/buffer set hotlist -1".into()),
        Request::Send("45".into(), "/buffer matrix.home.room-45".into()),
    ]);
}
