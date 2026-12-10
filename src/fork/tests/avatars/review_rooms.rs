use super::{draw, fixtures, harness, sidebar, sidebar_row, status, text};
use crate::fork::tests::identity::{render_with_events, text as rendered_text};
use crate::fork::ui::previews;
use egui::{epaint::ClippedShape, Context, Rect, Shape, TextureId};
use serde_json::json;
use std::{path::Path, time::Duration};

pub(super) fn image(shapes: &[ClippedShape]) -> Option<(TextureId, Rect)> {
    shapes.iter().find_map(|shape| match &shape.shape {
        Shape::Mesh(mesh) if mesh.texture_id != TextureId::default() => {
            Some((mesh.texture_id, mesh.calc_bounds()))
        }
        Shape::Rect(rect) => rect
            .brush
            .as_ref()
            .map(|brush| (brush.fill_texture_id, rect.rect)),
        _ => None,
    })
}

pub(super) fn write_png(path: &Path, color: [u8; 4]) {
    image::RgbaImage::from_pixel(8, 8, image::Rgba(color))
        .save_with_format(path, image::ImageFormat::Png)
        .unwrap();
}

#[tokio::test]
async fn identical_mxc_paints_distinct_textures_for_two_accounts_and_connections() {
    let mut harness = harness();
    let ctx = Context::default();
    let second = harness.another_relay("backup", 5);
    let mut dm = fixtures::live_matrix_room(8);
    dm["id"] = json!(8.0);
    dm["name"] = "matrix.work.!dm:example.org".into();
    dm["short_name"] = "Dana".into();
    dm["local_variables"]["room_id"] = "!dm:example.org".into();
    dm["local_variables"]["type"] = "private".into();
    dm["local_variables"]["server"] = "work".into();
    // The plugin resolved the DM avatar. The GUI roster cannot supply it.
    dm["local_variables"]["matrix_members_v1"] = "[]".into();
    fixtures::buffers(
        &mut harness.app,
        "relay",
        vec![fixtures::live_matrix_room(7), dm],
    );
    fixtures::buffers(
        &mut harness.app,
        "backup",
        vec![fixtures::live_matrix_room(7)],
    );
    let ids = ["relay/7", "relay/8", "backup/7"];
    for id in ids {
        assert!(
            text(&sidebar_row(&harness, &ctx, id, true), "…").is_some(),
            "{id}"
        );
    }
    let main_paths = super::requested_paths(&harness);
    assert_eq!(main_paths.len(), 2);
    let (commands, socket, real_id) = {
        let batches = second.lock().unwrap();
        assert_eq!(batches.len(), 1);
        (
            batches[0].commands.clone(),
            batches[0].session,
            batches[0].buffer_id,
        )
    };
    assert_eq!((socket, real_id), (5, 7));
    let backup_path: std::path::PathBuf = commands[0]
        .strip_prefix("/matrix media download mxc://example.org/room-avatar ")
        .unwrap()
        .into();
    let expected = [[210, 0, 0, 255], [0, 210, 0, 255], [0, 0, 210, 255]];
    let inputs = [
        ("relay", 7, &main_paths[0]),
        ("relay", 8, &main_paths[1]),
        ("backup", 7, &backup_path),
    ];
    for ((conn, id, path), color) in inputs.into_iter().zip(expected) {
        write_png(path, color);
        let diagnostic = format!(
            "matrix: Successfully downloaded media to {}",
            path.display()
        );
        fixtures::event(
            &mut harness.app,
            conn,
            "buffer_line_added",
            id,
            fixtures::line(30, &diagnostic, json!([])),
        );
        assert!(harness
            .app
            .buffer_by_id(&format!("{conn}/{id}"))
            .unwrap()
            .messages
            .is_empty());
    }
    let mut colors = std::collections::HashMap::new();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let mut painted = [None; 3];
            let mut output = ctx.run_ui(Default::default(), |ui| {
                previews::tick(&mut harness.app, &ctx);
                for (index, id) in ids.into_iter().enumerate() {
                    ui.horizontal(|ui| {
                        sidebar::leading(&harness.app, ui, harness.app.buffer_by_id(id).unwrap());
                        ui.label(format!("scope-{index}"));
                    });
                }
            });
            for (id, deltas) in &output.textures_delta.set {
                for delta in deltas {
                    let egui::ImageData::Color(image) = &delta.image;
                    colors.insert(
                        *id,
                        image.pixels[image.pixels.len() / 2 + image.size[0] / 2],
                    );
                }
            }
            for (index, shape) in output
                .shapes
                .iter()
                .filter_map(|shape| image(std::slice::from_ref(shape)))
                .enumerate()
            {
                painted[index] = Some(shape.0);
            }
            output.textures_delta.clear();
            if let [Some(a), Some(b), Some(c)] = painted {
                assert_ne!(a, b);
                assert_ne!(a, c);
                assert_ne!(b, c);
                for (id, color) in [a, b, c].into_iter().zip(expected) {
                    assert_eq!(
                        colors[&id],
                        egui::Color32::from_rgba_unmultiplied(
                            color[0], color[1], color[2], color[3]
                        )
                    );
                }
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    harness
        .app
        .handle_event("relay", crate::relay::backend::BackendEvent::Disconnected);
    assert!(backup_path.exists());
    assert!(image(&sidebar_row(&harness, &ctx, "backup/7", true)).is_some());
}

#[tokio::test]
async fn shared_mxc_exposes_only_the_manual_inline_control_until_clicked() {
    let mut harness = harness();
    let ctx = Context::default();
    let mxc = "mxc://example.org/room-avatar";
    let mut tags = fixtures::media_tags(mxc).as_array().unwrap().clone();
    tags.extend([json!("notify_none"), json!("no_highlight")]);
    fixtures::snapshot(
        &mut harness.app,
        "relay",
        7,
        vec![fixtures::matrix_backlog_line(1, "attachment", json!(tags))],
    );
    let line = harness.app.buffer_by_id("relay/7").unwrap().messages[0].clone();
    sidebar_row(&harness, &ctx, "relay/7", true);
    let paths = super::requested_paths(&harness);
    harness.app.show_inline_images = false;
    for failed in [false, true] {
        if failed {
            status(
                &mut harness,
                7,
                4,
                &format!(
                    "matrix: Error writing media to {}: fixture failure",
                    paths[0].display(),
                ),
            );
        }
        let shapes = draw(&ctx, |ui| {
            previews::after_body(&mut harness.app, ui, Some("relay/7"), &line)
        });
        let labels: Vec<_> = shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        assert_eq!(labels, ["Load Matrix image"]);
        assert_eq!(super::requested_paths(&harness), paths);
    }
    let render = |harness: &mut super::Harness, events| {
        ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| previews::after_body(&mut harness.app, ui, Some("relay/7"), &line),
        )
    };
    let first = render(&mut harness, vec![]);
    let button = rendered_text(&first, "Load Matrix image").unwrap();
    let at = button.pos + button.galley.rect.center().to_vec2();
    first.drop_without_applying_deltas();
    let pointer = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    render(
        &mut harness,
        vec![egui::Event::PointerMoved(at), pointer(true)],
    )
    .drop_without_applying_deltas();
    let clicked = render(&mut harness, vec![pointer(false)]);
    assert!(rendered_text(&clicked, "Loading Matrix image…").is_some());
    clicked.drop_without_applying_deltas();
    assert_eq!(super::requested_paths(&harness).len(), 2);
    harness.app.show_inline_images = true;
    // The inline request must not clear the avatar's own error.
    assert!(text(&sidebar_row(&harness, &ctx, "relay/7", true), "!").is_some());
}

#[tokio::test]
async fn real_sidebar_auto_width_keeps_badge_and_label_aligned_at_fractional_scale() {
    let ctx = Context::default();
    ctx.set_pixels_per_point(1.5);
    let mut harness = super::Harness::with_context(ctx.clone());
    harness.app.fork.previews = super::Cache::for_test().into();
    harness.app.show_inline_images = true;
    let app = &mut harness.app;
    app.show_buffers = true;
    app.show_nicklist = false;
    app.update_check = false;
    app.emoji_rendering = false;
    app.available_fonts.clear();
    let label = "Calibrated camera configuration";
    let mut room = fixtures::live_matrix_room(7);
    room["short_name"] = label.into();
    room["local_variables"]["alias"] = "".into();
    fixtures::buffers(app, "relay", vec![room]);
    app.buffer_by_id_mut("relay/7").unwrap().unread_count = 135;

    let render =
        |harness: &mut super::Harness| render_with_events(&ctx, &mut harness.app, 1200.0, vec![]);
    let geometry = |output: &egui::FullOutput| {
        let label = rendered_text(output, label).expect("sidebar label fits");
        let badge = rendered_text(output, "99+").expect("unread badge visible");
        assert!(
            !label.galley.elided,
            "sidebar auto width truncated the room name"
        );
        assert!(label.pos.x + label.galley.rect.width() <= badge.pos.x);
        (label.pos, badge.pos, label.galley.rect)
    };
    for _ in 0..3 {
        render(&mut harness);
    }
    let before = geometry(&render(&mut harness));
    let paths = super::requested_paths(&harness);
    assert_eq!(paths.len(), 1);
    write_png(&paths[0], [40, 20, 110, 255]);
    status(
        &mut harness,
        7,
        21,
        &format!(
            "matrix: Successfully downloaded media to {}",
            paths[0].display(),
        ),
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let output = render(&mut harness);
            if let Some((_, rect)) = image(&output.shapes) {
                assert_eq!(geometry(&output), before);
                for value in [rect.min.x, rect.min.y, rect.max.x, rect.max.y] {
                    let px = value * output.pixels_per_point;
                    assert!((px - px.round()).abs() < 0.001, "{rect:?}");
                }
                assert_eq!(output.pixels_per_point, 1.5);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn late_sidebar_completion_waits_for_its_avatar_to_return_to_the_viewport() {
    let ctx = Context::default();
    let mut harness = harness();
    let mut next = fixtures::live_matrix_room(8);
    next["name"] = "matrix.home.!next:example.org".into();
    next["short_name"] = "Next".into();
    next["local_variables"]["room_id"] = "!next:example.org".into();
    next["local_variables"]["alias"] = "".into();
    next["local_variables"]["matrix_avatar_mxc"] = "".into();
    fixtures::buffers(
        &mut harness.app,
        "relay",
        vec![fixtures::live_matrix_room(7), next],
    );
    sidebar_row(&harness, &ctx, "relay/7", true);
    sidebar_row(&harness, &ctx, "relay/8", true);
    let paths = super::requested_paths(&harness);
    write_png(&paths[0], [66, 77, 88, 255]);
    status(
        &mut harness,
        7,
        4,
        &format!(
            "matrix: Successfully downloaded media to {}",
            paths[0].display()
        ),
    );
    for _ in 0..6 {
        previews::tick(&mut harness.app, &ctx);
        assert!(text(&sidebar_row(&harness, &ctx, "relay/8", true), "N").is_some());
        assert_eq!(harness.app.fork.previews.borrow().avatar_texture_count(), 0);
        tokio::task::yield_now().await;
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            previews::tick(&mut harness.app, &ctx);
            if image(&sidebar_row(&harness, &ctx, "relay/7", true)).is_some() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(super::requested_paths(&harness), paths);
}

#[tokio::test]
async fn upgraded_sidebar_uses_the_visible_rooms_alias_avatar_and_inherited_badge() {
    let ctx = Context::default();
    let mut harness = super::Harness::with_context(ctx.clone());
    let app = &mut harness.app;
    app.fork.previews = super::Cache::for_test().into();
    app.show_buffers = true;
    app.show_nicklist = false;
    app.show_hidden_buffers = false;
    app.show_inline_images = true;
    app.update_check = false;
    app.emoji_rendering = false;

    let mut old = fixtures::matrix_room(7);
    old["local_variables"]["alias"] = "#Archived:example.org".into();
    old["local_variables"]["matrix_avatar_mxc"] = "mxc://example.org/predecessor".into();
    let mut current = fixtures::live_matrix_room(8);
    current["short_name"] = "Wrong initial".into();
    current["name"] = "matrix.home.!new:example.org".into();
    current["local_variables"]["room_id"] = "!new:example.org".into();
    current["local_variables"]["matrix_predecessor_room_id"] = "!room:example.org".into();
    current["local_variables"]["alias"] = "#New:example.org".into();
    current["local_variables"]["matrix_avatar_mxc"] = "".into();
    fixtures::buffers(app, "relay", vec![old, current.clone()]);
    app.select_buffer_automatically("relay/8".into());

    let render =
        |app: &mut crate::ui::app::WeeChatApp| render_with_events(&ctx, app, 1200.0, vec![]);
    render(app);
    let output = render(app);
    assert!(rendered_text(&output, "#Archived").is_none());
    assert!(rendered_text(&output, "#New").is_some());
    assert!(rendered_text(&output, "N").is_some());
    assert!(rendered_text(&output, "W").is_none());
    assert!(harness.batches.lock().unwrap().is_empty());
    let width_measurements = harness.app.fork.sidebar_width.measurements.get();

    current["local_variables"]["alias"] = "#Successor:example.org".into();
    current["local_variables"]["matrix_avatar_mxc"] = "mxc://example.org/successor".into();
    fixtures::event(
        &mut harness.app,
        "relay",
        "buffer_localvar_changed",
        8,
        current,
    );
    fixtures::dispatch(
        &mut harness.app,
        "relay",
        json!({"request_id": "_hotlist_poll", "code": 200, "body": [
            {"buffer_id": 7.0, "priority": 1, "count": [0, 12, 0, 0]}
        ]}),
    );
    let output = render(&mut harness.app);
    assert!(rendered_text(&output, "#Successor").is_some());
    assert!(rendered_text(&output, "12").is_some());
    assert!(harness.app.fork.sidebar_width.measurements.get() > width_measurements);
    let batches = harness.batches.lock().unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].buffer_id, 8);
    assert!(
        batches[0].commands[0].starts_with("/matrix media download mxc://example.org/successor ")
    );
}
