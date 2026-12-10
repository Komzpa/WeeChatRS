mod review_members;
mod review_rooms;

use std::{path::PathBuf, time::Duration};

use egui::{epaint::ClippedShape, Context, Pos2, Shape, Ui};
use serde_json::json;

use crate::fork::{
    matrix::media::Cache,
    ui::{attach::tests::Harness, avatars, previews, sidebar},
};

use super::fixtures;

fn draw(ctx: &Context, draw: impl FnMut(&mut Ui)) -> Vec<ClippedShape> {
    let mut output = ctx.run_ui(Default::default(), draw);
    output.textures_delta.clear();
    output.shapes
}

fn text(shapes: &[ClippedShape], label: &str) -> Option<Pos2> {
    fn anchor(shape: &Shape, label: &str) -> Option<Pos2> {
        match shape {
            Shape::Text(text) if text.galley.text() == label => Some(text.pos),
            Shape::Vec(shapes) => shapes.iter().find_map(|shape| anchor(shape, label)),
            _ => None,
        }
    }
    shapes.iter().find_map(|shape| anchor(&shape.shape, label))
}

fn sidebar_row(harness: &Harness, ctx: &Context, id: &str, enabled: bool) -> Vec<ClippedShape> {
    let buffer = harness.app.buffer_by_id(id).unwrap();
    draw(ctx, |ui| {
        ui.horizontal(|ui| {
            if enabled {
                sidebar::leading(&harness.app, ui, buffer);
            }
            ui.label("Room label");
        });
    })
}

fn harness() -> Harness {
    let mut harness = Harness::new();
    harness.app.fork.previews = Cache::for_test().into();
    harness.app.show_inline_images = true;
    harness
}

fn requested_paths(harness: &Harness) -> Vec<PathBuf> {
    harness
        .batches
        .lock()
        .unwrap()
        .iter()
        .map(|batch| {
            assert_eq!(batch.session, 5);
            let command = &batch.commands[0];
            assert!(command.starts_with("/matrix media download mxc://example.org/"));
            PathBuf::from(command.split_ascii_whitespace().last().unwrap())
        })
        .collect()
}

fn status(harness: &mut Harness, buffer: i64, id: i64, message: &str) {
    fixtures::event(
        &mut harness.app,
        "relay",
        "buffer_line_added",
        buffer,
        fixtures::line(id, message, json!([])),
    );
    assert!(harness
        .app
        .buffer_by_id(&format!("relay/{buffer}"))
        .unwrap()
        .messages
        .iter()
        .all(|line| line.plain_message != message));
}

#[test]
fn sidebar_avatars_apply_only_to_matrix_chat_rows() {
    let ctx = Context::default();
    let mut harness = harness();
    harness.app.show_inline_images = false;
    let mut room = fixtures::matrix_room(7);
    room["short_name"] = "#Crater".into();
    room["local_variables"]["alias"] = "".into();
    let mut dm = fixtures::matrix_room(8);
    dm["id"] = json!(8.0);
    dm["name"] = "matrix.home.!plain:example.org".into();
    dm["short_name"] = "@Dana".into();
    dm["local_variables"]["room_id"] = "!plain:example.org".into();
    dm["local_variables"]["type"] = "private".into();
    dm["local_variables"]["alias"] = "".into();
    dm["local_variables"]["matrix_avatar_mxc"] = "".into();
    let mut irc = fixtures::irc_channel(10);
    irc["local_variables"]["matrix_avatar_mxc"] = "mxc://example.org/wrong".into();
    // A room_id and avatar are insufficient without Matrix plugin metadata.
    irc["local_variables"]["room_id"] = "!irc:example.org".into();
    fixtures::buffers(
        &mut harness.app,
        "relay",
        vec![
            room,
            dm,
            fixtures::matrix_thread(9),
            irc,
            json!({"id":11,"number":11,"name":"matrix.server.home","short_name":"home",
            "local_variables":{"plugin":"matrix","type":"server","server":"home"}}),
            json!({"id":12,"number":12,"name":"core.weechat","short_name":"weechat",
            "local_variables":{"plugin":"core","name":"weechat"}}),
        ],
    );

    for (id, expected) in [
        (7, Some("C")),
        (8, Some("D")),
        (9, None),
        (10, None),
        (11, None),
        (12, None),
    ] {
        let id = format!("relay/{id}");
        let baseline = text(&sidebar_row(&harness, &ctx, &id, false), "Room label").unwrap();
        let painted = sidebar_row(&harness, &ctx, &id, true);
        let label = text(&painted, "Room label").unwrap();
        assert_eq!(label.y, baseline.y, "{id}");
        if let Some(initial) = expected {
            assert!(text(&painted, initial).is_some(), "{id}");
            assert!(label.x > baseline.x, "{id}");
        } else {
            assert_eq!(label, baseline, "{id}");
            assert!(
                !painted
                    .iter()
                    .any(|shape| matches!(shape.shape, Shape::Circle(_))),
                "{id}"
            );
        }
        draw(&ctx, |ui| {
            let width =
                sidebar::leading_width(&harness.app, ui, harness.app.buffer_by_id(&id).unwrap());
            assert!((width - (label.x - baseline.x)).abs() <= 0.5, "{id}");
        });
    }
    assert!(requested_paths(&harness).is_empty());
}

#[test]
fn sidebar_avatar_fallback_ignores_matrix_name_sigils() {
    for (name, expected) in [
        ("#PostGIS", "P"),
        ("+Open Space", "O"),
        ("!房間", "房"),
        ("@élise", "É"),
        ("!!!", "?"),
    ] {
        assert_eq!(avatars::initial(name), expected);
    }
}

#[test]
fn avatar_thumbnail_center_crops_then_lanczos_prefilters_at_device_scale() {
    let source = image::RgbaImage::from_fn(132, 96, |x, y| {
        if !(18..114).contains(&x) {
            image::Rgba([255, 0, 0, 255])
        } else {
            let gray = if (x + y) % 2 == 0 { 0 } else { 254 };
            image::Rgba([0, gray, gray, 255])
        }
    });
    for (scale, expected) in [(1.0, 16), (1.5, 24)] {
        let edge = avatars::pixel_edge(16.0, scale);
        assert_eq!(edge, expected);
        let image = avatars::thumbnail(
            &image::DynamicImage::ImageRgba8(source.clone()),
            edge.into(),
        );
        let n = usize::from(edge);
        assert_eq!(image.size, [n, n]);
        assert_eq!(image.pixels[0], egui::Color32::TRANSPARENT);
        let center = image.pixels[(n / 2) * n + n / 2];
        assert!((121..=133).contains(&center.g()), "{center:?}");
        assert_eq!(center.r(), 0);
        assert_eq!(center.a(), 255);
        assert_eq!(
            image.pixels[(n / 2) * n].r(),
            0,
            "crop must exclude the red sides"
        );
    }
}

#[test]
fn avatar_filter_ignores_hidden_rgb_under_transparency() {
    let source = image::RgbaImage::from_fn(96, 96, |x, y| {
        if (x + y) % 2 == 0 {
            image::Rgba([255, 0, 0, 0])
        } else {
            image::Rgba([0, 255, 0, 255])
        }
    });
    let thumb = avatars::thumbnail(&image::DynamicImage::ImageRgba8(source), 24);
    let center = thumb.pixels[12 * 24 + 12];
    assert_eq!(center.r(), 0, "{center:?}");
    assert!((124..=131).contains(&center.a()), "{center:?}");
    assert_eq!(center.g(), center.a(), "{center:?}");
}

#[test]
fn visible_sidebar_avatar_has_stable_loading_failure_and_disabled_states() {
    let ctx = Context::default();
    let mut harness = harness();
    let room = "relay/7";
    harness.app.show_inline_images = false;
    assert!(text(&sidebar_row(&harness, &ctx, room, true), "R").is_some());
    assert!(requested_paths(&harness).is_empty());

    harness.app.show_inline_images = true;
    for _ in 0..3 {
        assert!(text(&sidebar_row(&harness, &ctx, room, true), "…").is_some());
    }
    let paths = requested_paths(&harness);
    assert_eq!(paths.len(), 1);
    status(
        &mut harness,
        7,
        40,
        &format!(
            "matrix: Error writing media to {}: test error",
            paths[0].display()
        ),
    );
    for _ in 0..3 {
        assert!(text(&sidebar_row(&harness, &ctx, room, true), "!").is_some());
    }
    assert_eq!(requested_paths(&harness), paths);

    harness.app.show_inline_images = false;
    assert!(text(&sidebar_row(&harness, &ctx, room, true), "R").is_some());
    assert_eq!(requested_paths(&harness), paths);
}

#[tokio::test]
async fn sidebar_and_inline_image_share_one_private_download_and_separate_textures() {
    let ctx = Context::default();
    let mut harness = harness();
    let mxc = "mxc://example.org/room-avatar";
    let mut tags = fixtures::media_tags(mxc).as_array().unwrap().clone();
    tags.extend([json!("notify_none"), json!("no_highlight")]);
    fixtures::snapshot(
        &mut harness.app,
        "relay",
        7,
        vec![fixtures::matrix_backlog_line(1, "attachment", json!(tags))],
    );
    let inline = |harness: &mut Harness| {
        let line = harness.app.buffer_by_id("relay/7").unwrap().messages[0].clone();
        draw(&ctx, |ui| {
            previews::after_body(&mut harness.app, ui, Some("relay/7"), &line)
        })
    };
    sidebar_row(&harness, &ctx, "relay/7", true);
    inline(&mut harness);
    let paths = requested_paths(&harness);
    assert_eq!(paths.len(), 1);
    image::RgbaImage::from_pixel(60, 40, image::Rgba([10, 40, 120, 255]))
        .save_with_format(&paths[0], image::ImageFormat::Png)
        .unwrap();
    status(
        &mut harness,
        7,
        40,
        &format!(
            "matrix: Successfully downloaded media to {}",
            paths[0].display()
        ),
    );

    let texture_id = |shapes: Vec<ClippedShape>| {
        shapes.into_iter().find_map(|shape| match shape.shape {
            Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default() => {
                Some(mesh.texture_id)
            }
            Shape::Rect(rect) => rect.brush.map(|brush| brush.fill_texture_id),
            _ => None,
        })
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let avatar = texture_id(sidebar_row(&harness, &ctx, "relay/7", true));
            let image = texture_id(inline(&mut harness));
            if let (Some(avatar), Some(image)) = (avatar, image) {
                assert_ne!(avatar, image);
                break;
            }
            previews::tick(&mut harness.app, &ctx);
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(requested_paths(&harness), paths);
    harness
        .app
        .handle_event("relay", crate::relay::backend::BackendEvent::Disconnected);
    assert_eq!(harness.app.fork.previews.borrow().avatar_texture_count(), 0);
    assert!(!paths[0].exists());
    // The plugin download can finish after the client loses its relay socket.
    fixtures::buffers(&mut harness.app, "relay", vec![fixtures::matrix_room(7)]);
    std::fs::write(&paths[0], b"late write").unwrap();
    status(
        &mut harness,
        7,
        41,
        &format!(
            "matrix: Successfully downloaded media to {}",
            paths[0].display()
        ),
    );
    assert!(!paths[0].exists());
}

fn member_harness(ctx: &Context) -> Harness {
    let mut harness = Harness::with_context(ctx.clone());
    let app = &mut harness.app;
    app.fork.previews = Cache::for_test().into();
    app.show_buffers = false;
    app.show_nicklist = false;
    app.show_timestamps = false;
    app.update_check = false;
    app.emoji_rendering = false;
    app.available_fonts.clear();
    app.show_inline_images = true;
    fixtures::buffers(
        app,
        "relay",
        vec![
            fixtures::live_matrix_room(7),
            fixtures::matrix_thread(9),
            fixtures::irc_channel(10),
        ],
    );
    app.select_buffer("relay/7".into());
    harness
}

#[test]
fn message_avatars_follow_verified_group_heads_and_keep_the_author_column_capped() {
    use super::identity::{matrix_line, render_with_events};
    let ctx = Context::default();
    let mut harness = member_harness(&ctx);
    harness.app.show_inline_images = false;
    harness.app.group_messages = true;
    harness.app.prefix_align_max = 9;
    let long = "LongIdentity".repeat(4);
    let sender = "@alice:example.org";
    fixtures::snapshot(
        &mut harness.app,
        "relay",
        7,
        vec![
            matrix_line(1, "alice", "alice", Some(sender), "first body"),
            matrix_line(2, "alice", "alice", Some(sender), "grouped body"),
            matrix_line(3, "Alice", "alice", None, "untagged body"),
            matrix_line(4, &long, &long, Some("@other:example.org"), "wide body"),
        ],
    );

    for width in [900.0, 400.0] {
        for _ in 0..2 {
            render_with_events(&ctx, &mut harness.app, width, vec![]);
        }
        let output = render_with_events(&ctx, &mut harness.app, width, vec![]);
        let avatar_count = |initial| {
            output.shapes.iter().filter(|item| matches!(
            &item.shape, Shape::Text(shape) if shape.galley.text() == initial
                && shape.galley.job.sections[0].format.font_id.size < harness.app.font_size * 0.75
        )).count()
        };
        assert_eq!(
            avatar_count("A"),
            1,
            "one avatar for the verified group head at {width}"
        );
        assert_eq!(avatar_count("L"), 1, "{width}");
        let first = text(&output.shapes, "first body").unwrap();
        let wide = text(&output.shapes, "wide body").unwrap();
        let grouped = text(&output.shapes, "grouped body").unwrap();
        assert_eq!(first.x, wide.x);
        assert_eq!(first.x, grouped.x);
        assert!(first.x < width * 0.40, "body x={:?}", first.x);
        if width == 400.0 {
            let author = text(&output.shapes, "alice").unwrap();
            assert!(author.y < first.y, "compact metadata stays above the body");
        }
    }
    assert!(requested_paths(&harness).is_empty());
}

#[tokio::test]
async fn profile_card_and_thread_share_the_verified_members_download() {
    use super::identity::{matrix_line, render_with_events};
    use crate::fork::{matrix::threads::OpenThread, ui::profile_card::from_line};
    let ctx = Context::default();
    let mut harness = member_harness(&ctx);
    // Use a room line without a verified author so only the thread can start the request.
    fixtures::snapshot(
        &mut harness.app,
        "relay",
        7,
        vec![matrix_line(1, "alice", "alice", None, "room body")],
    );
    fixtures::snapshot(
        &mut harness.app,
        "relay",
        9,
        vec![matrix_line(
            2,
            "alice",
            "alice",
            Some("@alice:example.org"),
            "thread body",
        )],
    );
    let key = harness
        .app
        .fork
        .matrix
        .buffer("relay/9")
        .unwrap()
        .thread_key(&"relay".into())
        .unwrap();
    harness.app.fork.thread = Some(OpenThread::new(key, "Room".into()));
    for _ in 0..3 {
        render_with_events(&ctx, &mut harness.app, 1200.0, vec![]);
    }
    let paths = requested_paths(&harness);
    assert_eq!(
        paths.len(),
        1,
        "the thread requests its verified author's avatar"
    );
    {
        let batches = harness.batches.lock().unwrap();
        assert_eq!(batches[0].buffer_id, 7);
        assert!(batches[0].commands[0]
            .starts_with("/matrix media download mxc://example.org/alice-avatar "));
    }

    let thread = harness.app.buffer_by_id("relay/9").unwrap();
    harness.app.fork.profile_card = from_line(
        &harness.app,
        Some(&thread.id),
        &thread.messages[0],
        egui::pos2(350.0, 200.0),
    );
    assert!(harness.app.fork.profile_card.is_some());
    image::RgbaImage::from_pixel(48, 64, image::Rgba([95, 20, 160, 255]))
        .save_with_format(&paths[0], image::ImageFormat::Png)
        .unwrap();
    status(
        &mut harness,
        7,
        40,
        &format!(
            "matrix: Successfully downloaded media to {}",
            paths[0].display()
        ),
    );

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let out = render_with_events(&ctx, &mut harness.app, 1200.0, vec![]);
            let images: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|item| match &item.shape {
                    Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default() => {
                        Some((mesh.texture_id, mesh.calc_bounds().width()))
                    }
                    _ => None,
                })
                .collect();
            if let Some((profile, _)) = images.iter().find(|(_, width)| *width == 36.0) {
                assert!(
                    images
                        .iter()
                        .any(|(id, width)| id != profile && *width <= 18.0),
                    "{images:?}"
                );
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(requested_paths(&harness), paths);
}

fn large_roster(harness: &mut Harness) {
    let mut room = fixtures::live_matrix_room(7);
    let members: Vec<_> = (0..512)
        .map(|i| {
            json!({
                "user_id": format!("@member{i}:example.org"),
                "display_name": format!("Member {i:04}"),
                "nick": format!("Member {i:04}"),
                "membership": "join", "role": "member", "power_level": 0,
                "avatar_mxc": format!("mxc://example.org/member{i}"),
            })
        })
        .collect();
    room["local_variables"]["matrix_members_v1"] = json!(serde_json::to_string(&members).unwrap());
    fixtures::buffers(&mut harness.app, "relay", vec![room]);
    let nicks: Vec<_> = (0..5000)
        .map(|i| {
            json!({
                "id": 10000 + i, "parent_group_id": 1, "name": format!("Member {i:04}"),
                "prefix": " ", "color": "", "visible": true,
            })
        })
        .collect();
    fixtures::dispatch(
        &mut harness.app,
        "relay",
        json!({
            "request_id": "_nicks:7", "code": 200, "body": {
                "id": 0, "parent_group_id": -1, "name": "root", "visible": false, "nicks": [],
                "groups": [{"id": 1.0, "parent_group_id": 0, "name": "Users", "visible": true,
                    "groups": [], "nicks": nicks}],
            },
        }),
    );
    assert_eq!(
        harness.app.buffer_by_id("relay/7").unwrap().nicks.len(),
        5000
    );
}

fn nick_rows(
    harness: &mut Harness,
    ctx: &Context,
    range: std::ops::Range<usize>,
    clip: Option<egui::Rect>,
) -> (Vec<ClippedShape>, Vec<usize>) {
    let nicks = harness.app.buffer_by_id("relay/7").unwrap().nicks.clone();
    let mut visible = Vec::new();
    let shapes = draw(ctx, |ui| {
        ui.set_max_width(220.0);
        if let Some(clip) = clip {
            ui.set_clip_rect(clip);
        }
        for index in range.clone() {
            let nick = &nicks[index];
            let mut job = egui::text::LayoutJob::simple(
                nick.name.clone(),
                egui::FontId::proportional(14.0),
                egui::Color32::WHITE,
                f32::INFINITY,
            );
            let response = crate::fork::ui::nicklist::label(
                &mut harness.app,
                ui,
                Some("relay/7"),
                nick,
                &mut job,
            )
            .unwrap();
            if ui.is_rect_visible(response.rect) {
                visible.push(index);
            }
        }
    });
    (shapes, visible)
}

#[test]
fn five_thousand_nicks_request_only_visible_avatars_and_hold_four_slots() {
    let ctx = Context::default();
    let mut harness = member_harness(&ctx);
    large_roster(&mut harness);
    let clip = egui::Rect::from_min_size(egui::pos2(0.0, 2600.0), egui::vec2(220.0, 160.0));
    let (_, visible) = nick_rows(&mut harness, &ctx, 0..5000, Some(clip));
    assert!(visible.len() > 4 && visible.len() < 20, "{visible:?}");
    assert!(visible[0] > 50 && *visible.last().unwrap() < 512);
    for _ in 0..2 {
        nick_rows(&mut harness, &ctx, 0..5000, Some(clip));
    }
    let batches = harness.batches.lock().unwrap();
    assert_eq!(batches.len(), 4);
    for batch in batches.iter() {
        let uri = batch.commands[0].split_whitespace().nth(3).unwrap();
        let index: usize = uri
            .strip_prefix("mxc://example.org/member")
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            visible.contains(&index),
            "requested offscreen {index}, visible={visible:?}"
        );
    }
}

#[tokio::test]
async fn nick_avatar_textures_are_lru_bounded_and_reload_from_shared_disk_cache() {
    let ctx = Context::default();
    let mut harness = member_harness(&ctx);
    large_roster(&mut harness);
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(8, 8, image::Rgba([100, 40, 120, 255]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    let bytes = bytes.into_inner();

    async fn load_visible(harness: &mut Harness, ctx: &Context, range: std::ops::Range<usize>) {
        let expected = range.len();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let (shapes, _) = nick_rows(harness, ctx, range.clone(), None);
                let textures = shapes.iter().filter(|shape| matches!(
                    &shape.shape, Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default()
                )).count();
                if textures == expected {
                    break;
                }
                previews::tick(&mut harness.app, ctx);
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    for first in (0..144).step_by(4) {
        let range = first..first + 4;
        nick_rows(&mut harness, &ctx, range.clone(), None);
        nick_rows(&mut harness, &ctx, range.clone(), None);
        let paths = requested_paths(&harness);
        assert_eq!(paths.len(), range.end);
        for i in range.clone() {
            let path = &paths[i];
            std::fs::write(path, &bytes).unwrap();
            status(
                &mut harness,
                7,
                (2000 + i) as i64,
                &format!(
                    "matrix: Successfully downloaded media to {}",
                    path.display()
                ),
            );
        }
        load_visible(&mut harness, &ctx, range).await;
    }
    assert_eq!(
        harness.app.fork.previews.borrow().avatar_texture_count(),
        128
    );
    let (evicted, _) = nick_rows(&mut harness, &ctx, 0..4, None);
    assert!(
        text(&evicted, "…").is_some(),
        "least recently used texture was evicted"
    );
    load_visible(&mut harness, &ctx, 0..4).await;
    assert_eq!(
        requested_paths(&harness).len(),
        144,
        "reload must use the disk file"
    );
}

#[test]
fn sidebar_paints_initials_from_the_final_matrix_label() {
    let ctx = Context::default();
    let mut harness = harness();
    for (label, alias, initial) in [
        ("#room", "#room:example.org", "R"),
        ("!abc:server", "", "A"),
        ("@user", "", "U"),
    ] {
        let mut room = fixtures::live_matrix_room(7);
        let short_name = if alias.is_empty() { label } else { "Unaliased title" };
        room["short_name"] = json!(short_name);
        room["local_variables"]["alias"] = json!(alias);
        room["local_variables"]["matrix_avatar_mxc"] = json!("");
        if label.starts_with('!') {
            room["local_variables"]["room_id"] = json!(label);
        }
        if label.starts_with('@') {
            room["local_variables"]["type"] = json!("private");
        }
        fixtures::buffers(&mut harness.app, "relay", vec![room]);
        let buffer = harness.app.buffer_by_id("relay/7").unwrap();
        assert_eq!(sidebar::label(&harness.app, buffer), label);
        let paint = sidebar_row(&harness, &ctx, "relay/7", true);
        assert!(text(&paint, initial).is_some(), "missing {initial} for {label}");
        assert!(text(&paint, "!").is_none());
    }
    assert!(requested_paths(&harness).is_empty());
}
