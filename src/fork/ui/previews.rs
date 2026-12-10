use std::time::Instant;

use egui::{Context, Image, Sense, Ui, Vec2};
use serde_json::{Map, Value};

use crate::{
    fork::matrix::{
        keys::ConnId,
        media::{image_mxc, MediaKey, Preview},
        meta::tags,
    },
    relay::models::Line,
    ui::app::WeeChatApp,
};

use super::row::RowContext;

pub(super) struct Source<'a> {
    pub key: MediaKey,
    pub client: &'a dyn crate::relay::backend::BackendClient,
    pub buffer: &'a str,
    pub target: std::sync::Weak<()>,
}

pub(super) fn source<'a>(
    app: &'a WeeChatApp, buffer: &'a str, conn: &str, uri: &str,
) -> Option<Source<'a>> {
    let matrix = &app.fork.matrix;
    let meta = matrix.buffer(buffer)?;
    let account = meta.server.as_ref()?;
    let buffer = if meta.is_thread() { matrix.parent_room(buffer)?.0 } else { buffer };
    let client = &*app.connections.iter().find(|handle| handle.prefix == conn)?.client;
    let session = matrix.input_session(conn)
        .filter(|session| client.matrix_input_session() == Some(*session))?;
    let target = matrix.relay_target(buffer)?;
    let key = MediaKey {
        conn: ConnId::from(conn),
        session,
        account: account.clone(),
        own_mxid: meta.account_mxid.clone(),
        uri: uri.to_owned(),
    };
    Some(Source { key, client, buffer, target })
}

fn display_size(original: Vec2, available: Vec2, expanded: bool) -> Vec2 {
    let limit = if expanded {
        egui::vec2(900., 720.)
    } else {
        egui::vec2(360., 240.)
    };
    let bounds = available.min(limit);
    let scale = (bounds.x / original.x)
        .min(bounds.y / original.y)
        .clamp(0., 1.);
    original * scale
}

pub fn after_body(app: &mut WeeChatApp, ui: &mut Ui, buffer_id: Option<&str>, line: &Line) {
    let Some(row) = RowContext::lookup(app, buffer_id, line) else {
        return;
    };
    let Some(uri) = row.meta.and_then(image_mxc) else {
        return;
    };
    let Some(source) = source(app, &row.buffer.id, row.connection, uri) else {
        if app.fork.matrix.buffer(&row.buffer.id).is_some_and(|meta| meta.is_thread())
            && app.fork.matrix.parent_room(&row.buffer.id).is_none()
        {
            ui.small("Matrix image preview unavailable: the parent room is missing.");
        }
        return;
    };
    let Source { key, client, buffer, target } = source;

    let available = egui::vec2(ui.available_width(), ui.ctx().content_rect().height() - 24.);
    let visible = ui.is_rect_visible(egui::Rect::from_min_size(
        ui.cursor().min,
        egui::vec2(available.x, ui.text_style_height(&egui::TextStyle::Small)),
    ));
    let id = ui.make_persistent_id(("matrix-preview", &row.buffer.id, &line.id, &key));
    let expanded_id = id.with("expanded");
    let expanded: bool = ui
        .ctx()
        .data(|data| data.get_temp(expanded_id))
        .unwrap_or(false);
    let requested_id = id.with("requested");
    let requested: bool = ui
        .ctx()
        .data(|data| data.get_temp(requested_id))
        .unwrap_or(false);
    if !app.show_inline_images && !requested && !app.fork.previews.borrow().contains_inline(&key) {
        if !visible {
            return;
        }
        let button = ui.small_button("Load Matrix image");
        if button.clicked() || super::link_click::primary_hit(&button) {
            ui.ctx()
                .data_mut(|data| data.insert_temp(requested_id, true));
        } else {
            return;
        }
    }
    match app
        .fork
        .previews
        .borrow_mut()
        .preview(ui.ctx(), key, client, buffer, target, visible)
    {
        Preview::Offscreen => {}
        Preview::Space(size) => {
            ui.allocate_space(display_size(size, available, expanded));
        }
        Preview::Waiting => {
            ui.small("Waiting to request Matrix image…");
        }
        Preview::Loading => {
            ui.small("Loading Matrix image…");
        }
        Preview::Failed(reason) => {
            ui.small(format!("Matrix image preview unavailable: {reason}"));
        }
        Preview::Image(texture) => {
            draw_image(ui, texture, available, expanded_id, expanded);
        }
    }
}

fn draw_image(
    ui: &mut Ui,
    texture: &egui::TextureHandle,
    available: Vec2,
    id: egui::Id,
    expanded: bool,
) -> egui::Response {
    let source = texture.size_vec2();
    let size = display_size(source, available, expanded);
    let can_expand =
        display_size(source, available, false) != display_size(source, available, true);
    let image = Image::new((texture.id(), size)).fit_to_exact_size(size);
    if !can_expand {
        return ui.add(image);
    }
    let response = ui
        .add(image.sense(Sense::click()))
        .on_hover_text(if expanded {
            "Click to shrink"
        } else {
            "Click to enlarge"
        });
    if response.clicked() || super::link_click::primary_hit(&response) {
        ui.ctx().data_mut(|data| data.insert_temp(id, !expanded));
        ui.ctx().request_repaint();
    }
    response
}

pub fn tick(app: &mut WeeChatApp, ctx: &Context) {
    app.fork.previews.get_mut().initialize();
    app.fork.previews.get_mut().tick(ctx, Instant::now());
}

pub fn handle_status(
    app: &mut WeeChatApp,
    buffer_id: &str,
    line: &Line,
    obj: &Map<String, Value>,
) -> bool {
    is_diagnostic(app, buffer_id, &line.plain_message, obj)
}

pub fn handle_status_change(
    app: &mut WeeChatApp,
    buffer_id: &str,
    line_id: &str,
    obj: &Map<String, Value>,
) -> bool {
    let Some(message) = obj.get("message").and_then(Value::as_str) else {
        return false;
    };
    // A rewrite that omits its tags cannot be told from an edited chat message
    // quoting a download line, so it never removes a row.
    if !obj.contains_key("tags") {
        return false;
    }
    if !is_diagnostic(app, buffer_id, &WeeChatApp::strip_ansi(message), obj) {
        return false;
    }
    app.fork.matrix.remove_line(buffer_id, line_id);
    app.fork.read_state.hide_slot(buffer_id, line_id);
    if let Some(buffer) = app.buffer_by_id_mut(buffer_id) {
        if let Some(index) = buffer.messages.iter().position(|line| line.id == line_id) {
            std::sync::Arc::make_mut(&mut buffer.messages).remove(index);
        }
    }
    true
}

fn is_diagnostic(
    app: &mut WeeChatApp,
    buffer_id: &str,
    message: &str,
    obj: &Map<String, Value>,
) -> bool {
    may_be_diagnostic(app, buffer_id, message, obj)
        && app.fork.previews.get_mut().status_line(buffer_id, message)
}

fn may_be_diagnostic(
    app: &WeeChatApp,
    buffer_id: &str,
    message: &str,
    obj: &Map<String, Value>,
) -> bool {
    message.starts_with("matrix: ")
        && !obj
            .get("tags")
            .is_some_and(|raw| tags(raw).next().is_some())
        && app.fork.matrix.buffer(buffer_id).is_some()
}

/// The physical read tail is calculated from raw rows in relay order.
pub(crate) fn hides_snapshot_row(app: &WeeChatApp, buffer_id: &str, row: &Value) -> bool {
    let Some(obj) = row.as_object() else {
        return false;
    };
    let Some(message) = obj.get("message").and_then(Value::as_str) else {
        return false;
    };
    let message = WeeChatApp::strip_ansi(message);
    may_be_diagnostic(app, buffer_id, &message, obj)
        && crate::fork::matrix::media::Cache::is_gui_diagnostic(&message)
}

pub fn filter_snapshot<'a>(
    app: &mut WeeChatApp,
    buffer_id: &str,
    mut rows: Vec<&'a Value>,
) -> Vec<&'a Value> {
    if app.fork.matrix.buffer(buffer_id).is_some() {
        rows.retain(|row| {
            let Some((obj, message)) = row
                .as_object()
                .and_then(|obj| Some((obj, obj.get("message")?.as_str()?)))
            else {
                return true;
            };
            !is_diagnostic(app, buffer_id, &WeeChatApp::strip_ansi(message), obj)
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fork::{matrix::media::Cache, tests::fixtures, ui::attach::tests::Harness};
    use serde_json::json;

    fn snapshot(harness: &mut Harness, buffer: i64, mxc: &str) {
        let mut tags = fixtures::media_tags(mxc).as_array().unwrap().clone();
        tags.extend([
            json!("matrix_sender_@alice:example.org"),
            json!("notify_none"),
            json!("no_highlight"),
        ]);
        let mut image =
            fixtures::line(2, "attachment name and authenticated download", json!(tags));
        image["notify_level"] = json!(-1);
        fixtures::snapshot(
            &mut harness.app,
            "relay",
            buffer,
            vec![
                fixtures::line(
                    1,
                    "earlier text from the same sender",
                    json!(["matrix_text"]),
                ),
                image,
            ],
        );
    }

    fn draw(harness: &mut Harness, buffer: &str, row: usize) {
        let line = harness.app.buffer_by_id(buffer).unwrap().messages[row].clone();
        let ctx = Context::default();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            super::super::row::after_body(&mut harness.app, ui, Some(buffer), &line);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn matrix_image_metadata_is_read_from_structured_tags() {
        let mut harness = Harness::new();
        snapshot(&mut harness, 7, "mxc://example.org/image");
        let meta = harness.app.fork.matrix.line("relay/7", "2").unwrap();
        assert_eq!(image_mxc(meta), Some("mxc://example.org/image"));
        assert_eq!(meta.media.as_ref().unwrap().name, "photo 😊.png");
    }

    #[test]
    fn non_mxc_matrix_media_uri_is_rejected() {
        let mut harness = Harness::new();
        harness.app.show_inline_images = true;
        snapshot(&mut harness, 7, "https://example.org/example.png");
        assert_eq!(
            harness
                .app
                .fork
                .matrix
                .line("relay/7", "2")
                .and_then(image_mxc),
            None
        );
        draw(&mut harness, "relay/7", 1);
        assert!(harness.batches.lock().unwrap().is_empty());
    }

    #[test]
    fn grouping_preserves_matrix_media_with_its_message() {
        let mut harness = Harness::new();
        harness.app.fork.previews = Cache::for_test().into();
        harness.app.show_inline_images = true;
        snapshot(&mut harness, 7, "mxc://example.org/image");
        draw(&mut harness, "relay/7", 0);
        assert!(harness.batches.lock().unwrap().is_empty());
        draw(&mut harness, "relay/7", 1);
        assert!(harness.batches.lock().unwrap()[0].commands[0]
            .starts_with("/matrix media download mxc://example.org/image "));
        assert_eq!(
            harness.app.buffer_by_id("relay/7").unwrap().messages[1].plain_message,
            "attachment name and authenticated download"
        );
    }

    #[test]
    fn hides_only_weechatrs_matrix_media_status_lines() {
        let mut harness = Harness::new();
        harness.app.fork.previews = Cache::for_test().into();
        harness.app.show_inline_images = true;
        snapshot(&mut harness, 7, "mxc://example.org/image");
        snapshot(&mut harness, 10, "mxc://example.org/image");
        draw(&mut harness, "relay/10", 1);
        assert!(harness.batches.lock().unwrap().is_empty());
        draw(&mut harness, "relay/7", 1);
        let batches = harness.batches.lock().unwrap();
        let path = batches[0].commands[0]
            .split_ascii_whitespace()
            .last()
            .unwrap()
            .to_owned();
        drop(batches);
        let diagnostic = format!("matrix: Downloading media to {path}");
        for (buffer, id, msg, tags) in [
            (7, 10, diagnostic.as_str(), json!([])),
            (8, 11, diagnostic.as_str(), json!([])),
            (
                7,
                12,
                diagnostic.as_str(),
                json!(["matrix_text", "matrix_id_$quoted"]),
            ),
            (7, 13, "matrix: Error downloading media Unknown", json!([])),
            (
                7,
                14,
                "matrix: Downloading media to /tmp/user-image",
                json!([]),
            ),
            (10, 15, diagnostic.as_str(), json!([])),
        ] {
            fixtures::event(
                &mut harness.app,
                "relay",
                "buffer_line_added",
                buffer,
                fixtures::line(id, msg, tags),
            );
            assert_eq!(
                harness
                    .app
                    .buffer_by_id(&format!("relay/{buffer}"))
                    .unwrap()
                    .messages
                    .iter()
                    .any(|line| line.id == id.to_string()),
                // A cache download line is noise in any Matrix room, not only the one
                // that asked; a tagged copy, a pathless error and a manual path stay.
                ![10, 11].contains(&id),
            );
        }
    }

    #[test]
    fn snapshot_filters_cache_diagnostics_from_this_run_and_earlier_ones() {
        let mut harness = Harness::new();
        harness.app.fork.previews = Cache::for_test().into();
        harness.app.show_inline_images = true;
        snapshot(&mut harness, 7, "mxc://example.org/image");
        draw(&mut harness, "relay/7", 1);
        let path = harness.batches.lock().unwrap()[0].commands[0]
            .split_ascii_whitespace()
            .last()
            .unwrap()
            .to_owned();
        let download = format!("matrix: Downloading media to {path}");
        let synthetic = fixtures::line(7, &download, json!([]));
        let user_line = fixtures::line(8, &download, json!(["matrix_text", "matrix_id_$quote"]));
        let other = fixtures::line(9, "matrix: Downloading media to /tmp/manual", json!([]));
        // The previous run signed its paths with another key; its lines are still in the room.
        let earlier = format!(
            "matrix: Successfully downloaded media to /run/user/1000/weechatrs-matrix-media/{}-{}-{}",
            "a".repeat(64),
            "b".repeat(16),
            "c".repeat(64)
        );
        let earlier = fixtures::line(6, &earlier, json!([]));
        fixtures::snapshot(
            &mut harness.app,
            "relay",
            7,
            vec![earlier, synthetic.clone(), user_line, other],
        );
        fixtures::snapshot(&mut harness.app, "relay", 8, vec![synthetic.clone()]);
        fixtures::snapshot(&mut harness.app, "relay", 10, vec![synthetic]);
        for (id, expected) in [
            ("relay/7", vec!["8", "9"]),
            ("relay/8", vec![]),
            ("relay/10", vec!["7"]),
        ] {
            let buffer = harness.app.buffer_by_id(id).unwrap();
            assert_eq!(
                buffer
                    .messages
                    .iter()
                    .map(|line| line.id.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn reply_projection_skips_history_and_media_control_rows() {
        let mut harness = Harness::new();
        harness.app.fork.previews = Cache::for_test().into();
        harness.app.show_inline_images = true;
        snapshot(&mut harness, 7, "mxc://example.org/image");
        draw(&mut harness, "relay/7", 1);
        let path = harness.batches.lock().unwrap()[0].commands[0]
            .split_ascii_whitespace()
            .last()
            .unwrap()
            .to_owned();
        fixtures::snapshot(&mut harness.app, "relay", 7, vec![
            fixtures::line(10, "Reply to Alice", fixtures::reply_tags()),
            fixtures::line(11, &format!("matrix: Downloading media to {path}"), json!([])),
            fixtures::line(12, "matrix_history_page added=1 exhausted=0", json!([
                "matrix_history_page", "matrix_smart_filter", "matrix_id_$reply:example.org"
            ])),
            fixtures::line(13, "The reply", json!(["matrix_text", "matrix_id_$reply:example.org"])),
            fixtures::line(14, "Second fragment", json!(["matrix_text", "matrix_id_$reply:example.org"])),
        ]);
        let app = &harness.app;
        let messages = &app.buffer_by_id("relay/7").unwrap().messages;
        let projection = crate::fork::ui::row::projection(app, Some("relay/7"), messages.iter());
        assert_eq!(projection.anchor_for("10"), "13");
        let groups: Vec<_> = messages.iter()
            .filter(|row| !projection.hides(row))
            .map(|row| projection.grouping_predecessor(row).unwrap().id.as_str())
            .collect();
        assert_eq!(groups, ["13", "14"]);
    }

    fn backlog_image(id: i64, text: &str, uri: &str) -> Value {
        let mut tags = fixtures::media_tags(uri).as_array().unwrap().clone();
        tags.extend([
            json!("matrix_sender_@alice:example.org"),
            json!("nick_alice"),
            json!("prefix_nick_alice"),
            json!("notify_none"),
            json!("no_highlight"),
        ]);
        let mut row = fixtures::line(id, text, json!(tags));
        row["notify_level"] = json!(-1);
        row
    }

    #[test]
    fn paging_ignores_media_diagnostics_for_continuity_viewport_and_read_tail() {
        use crate::fork::{matrix::history, read_state};

        const ROOM: &str = "relay/7";
        let mut harness = Harness::new();
        harness.app.fork.previews = Cache::for_test().into();
        harness.app.show_inline_images = true;
        harness.app.select_buffer_automatically(ROOM.into());
        let image = backlog_image(2, "image", "mxc://example.org/page");
        fixtures::snapshot(&mut harness.app, "relay", 7, vec![image.clone()]);
        draw(&mut harness, ROOM, 0);
        let path = harness.batches.lock().unwrap()[0].commands[0]
            .split_ascii_whitespace()
            .last()
            .unwrap()
            .to_owned();
        let diagnostic = fixtures::line(
            3,
            &format!("matrix: Downloading media to {path}"),
            json!([]),
        );
        let marker = fixtures::line(
            4,
            "matrix_history_page added=1 exhausted=0",
            json!(["matrix_history_page", "matrix_smart_filter"]),
        );

        let paint = |app: &mut WeeChatApp| {
            let ctx = Context::default();
            let index = app.buffer_by_id(ROOM).unwrap().messages.len() - 1;
            let line = app.buffer_by_id(ROOM).unwrap().messages[index].clone();
            let input = egui::RawInput {
                focused: true,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let rect = ui.label(&line.plain_message).rect;
                history::observe_row(app, Some(ROOM), ui, index, &line, rect);
                read_state::observe_row(app, Some(ROOM), ui, index, &line, rect);
                history::finish_frame(app, Some(ROOM));
                read_state::finish_frame(app, &ctx);
            });
            output.textures_delta.clear();
        };
        let reply = |harness: &mut Harness, rows: Vec<Value>| {
            let tag = harness.tagged.lock().unwrap().pop().unwrap();
            fixtures::dispatch(
                &mut harness.app,
                "relay",
                json!({
                    "request_id": tag, "code": 200, "body": rows,
                }),
            );
        };
        history::request_older(&mut harness.app, ROOM);
        reply(
            &mut harness,
            vec![image.clone(), diagnostic.clone(), marker.clone()],
        );
        assert_eq!(harness.app.buffer_by_id(ROOM).unwrap().messages.len(), 1);
        paint(&mut harness.app);
        assert!(read_state::tail_is_read(&harness.app, ROOM));

        history::request_older(&mut harness.app, ROOM);
        let mut live_diagnostic = diagnostic.clone();
        live_diagnostic["id"] = json!(5.0);
        fixtures::event(
            &mut harness.app,
            "relay",
            "buffer_line_added",
            7,
            live_diagnostic,
        );
        let mut live_marker = marker;
        live_marker["id"] = json!(6.0);
        fixtures::event(
            &mut harness.app,
            "relay",
            "buffer_line_added",
            7,
            live_marker.clone(),
        );
        let room = harness.app.buffer_by_id(ROOM).unwrap();
        assert_eq!(room.unread_count, 0);
        assert_eq!(room.last_read_id.as_deref(), Some("2"));
        assert_eq!(room.messages.len(), 1);
        assert!(read_state::tail_is_read(&harness.app, ROOM));

        // The plugin sorts every physical slot, including untagged diagnostics.
        let mut rewritten_diagnostic = diagnostic;
        rewritten_diagnostic["id"] = json!(2.0);
        fixtures::event(
            &mut harness.app,
            "relay",
            "buffer_line_data_changed",
            7,
            rewritten_diagnostic,
        );
        let mut rewritten_image = image.clone();
        rewritten_image["id"] = json!(3.0);
        fixtures::event(
            &mut harness.app,
            "relay",
            "buffer_line_data_changed",
            7,
            rewritten_image,
        );
        let room = harness.app.buffer_by_id(ROOM).unwrap();
        assert_eq!(room.messages.len(), 1);
        assert_eq!(room.messages[0].id, "3");
        assert!(read_state::tail_is_read(&harness.app, ROOM));

        let mut older = fixtures::line(
            7,
            "older",
            json!(["matrix_id_$older", "notify_none", "no_highlight"]),
        );
        older["notify_level"] = json!(-1);
        older["date"] = json!("2026-12-10T07:00:00Z");
        let mut moved = image;
        moved["id"] = json!(8.0);
        reply(&mut harness, vec![older, moved, live_marker]);
        let room = harness.app.buffer_by_id(ROOM).unwrap();
        assert_eq!(
            room.messages
                .iter()
                .map(|line| line.id.as_str())
                .collect::<Vec<_>>(),
            ["7", "8"]
        );
        assert!(history::restoring_viewport(&harness.app, Some(ROOM)));
        assert_eq!(room.last_read_id.as_deref(), Some("8"));

        // A false retention gap would block the next paging command.
        history::request_older(&mut harness.app, ROOM);
        fixtures::event(
            &mut harness.app,
            "relay",
            "buffer_line_added",
            7,
            fixtures::line(
                9,
                "matrix_history_page added=0 exhausted=1",
                json!(["matrix_history_page", "matrix_smart_filter"]),
            ),
        );
        assert!(harness.app.fork.history.retaining(ROOM));
    }

    #[test]
    fn matrix_preview_follows_the_row_when_a_relay_change_repositions_it() {
        let mut harness = Harness::new();
        harness.app.fork.previews = Cache::for_test().into();
        harness.app.show_inline_images = true;
        snapshot(&mut harness, 7, "mxc://example.org/reordered");
        let mut image = backlog_image(2, "rewritten image", "mxc://example.org/reordered");
        image["date"] = json!("2026-12-10T07:00:00Z");
        fixtures::event(
            &mut harness.app,
            "relay",
            "buffer_line_data_changed",
            7,
            image,
        );
        assert_eq!(
            harness.app.buffer_by_id("relay/7").unwrap().messages[0].id,
            "2"
        );
        draw(&mut harness, "relay/7", 1);
        assert!(harness.batches.lock().unwrap().is_empty());
        draw(&mut harness, "relay/7", 0);
        assert!(harness.batches.lock().unwrap()[0].commands[0]
            .starts_with("/matrix media download mxc://example.org/reordered "));
    }

    #[test]
    fn room_and_thread_use_one_preview_download() {
        let mut harness = Harness::new();
        harness.app.fork.previews = Cache::for_test().into();
        harness.app.show_inline_images = true;
        for buffer in [7, 9] {
            snapshot(&mut harness, buffer, "mxc://example.org/shared");
        }
        draw(&mut harness, "relay/9", 1);
        draw(&mut harness, "relay/7", 1);
        let batches = harness.batches.lock().unwrap();
        assert_eq!(batches.len(), 1);
        assert_eq!(
            batches[0].buffer_id, 7,
            "the plugin prints into the parent room"
        );
    }

    #[test]
    fn automatic_preview_requires_visible_row_and_manual_mode_waits_for_click() {
        let mut harness = Harness::new();
        harness.app.fork.previews = Cache::for_test().into();
        harness.app.show_inline_images = true;
        snapshot(&mut harness, 7, "mxc://example.org/visible");
        let line = harness.app.buffer_by_id("relay/7").unwrap().messages[1].clone();
        let ctx = Context::default();
        ctx.run_ui(Default::default(), |ui| {
            ui.set_clip_rect(egui::Rect::from_min_size(
                egui::pos2(0., 500.),
                egui::vec2(200., 100.),
            ));
            after_body(&mut harness.app, ui, Some("relay/7"), &line);
        })
        .textures_delta
        .clear();
        assert!(harness.batches.lock().unwrap().is_empty());

        harness.app.show_inline_images = false;
        let pos = std::cell::Cell::new(egui::Pos2::ZERO);
        let captured = harness.batches.clone();
        let mut render = |ui: &mut Ui| {
            pos.set(ui.cursor().min + egui::vec2(12., 7.));
            after_body(&mut harness.app, ui, Some("relay/7"), &line);
        };
        ctx.run_ui(Default::default(), &mut render)
            .textures_delta
            .clear();
        assert!(captured.lock().unwrap().is_empty());
        for pressed in [true, false] {
            let point = pos.get();
            let events = vec![
                egui::Event::PointerMoved(point),
                egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                &mut render,
            )
            .textures_delta
            .clear();
        }
        assert_eq!(harness.batches.lock().unwrap().len(), 1);
    }

    #[test]
    fn portrait_preview_is_capped_by_height() {
        assert_eq!(
            display_size(egui::vec2(1000., 2000.), egui::vec2(1200., 900.), false),
            egui::vec2(120., 240.)
        );
    }

    #[test]
    fn landscape_preview_is_capped_by_width() {
        assert_eq!(
            display_size(egui::vec2(2000., 1000.), egui::vec2(1200., 900.), false),
            egui::vec2(360., 180.)
        );
    }

    #[test]
    fn small_preview_is_not_upscaled() {
        let small = egui::vec2(100., 50.);
        assert_eq!(display_size(small, egui::vec2(1200., 900.), false), small);
        assert_eq!(display_size(small, egui::vec2(1200., 900.), true), small);
    }

    #[test]
    fn image_at_the_width_cap_keeps_its_source_size() {
        let exact = egui::vec2(360., 180.);
        assert_eq!(display_size(exact, egui::vec2(1200., 900.), false), exact);
    }

    #[test]
    fn click_expansion_uses_a_larger_but_still_bounded_size() {
        let ctx = Context::default();
        let id = egui::Id::unique("expand-test");
        let texture = ctx.load_texture(
            "test image",
            egui::ColorImage::filled([1600, 800], egui::Color32::RED),
            Default::default(),
        );
        let available = egui::vec2(600., 500.);
        let rect = std::cell::Cell::new(egui::Rect::NOTHING);
        let frame = |events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    let expanded = ctx.data(|data| data.get_temp(id)).unwrap_or(false);
                    rect.set(draw_image(ui, &texture, available, id, expanded).rect);
                },
            );
            out.textures_delta.clear();
            rect.get()
        };
        let collapsed = frame(vec![]);
        assert_eq!(collapsed.size(), egui::vec2(360., 180.));
        for pressed in [true, false] {
            frame(vec![
                egui::Event::PointerMoved(collapsed.center()),
                egui::Event::PointerButton {
                    pos: collapsed.center(),
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        assert_eq!(frame(vec![]).size(), egui::vec2(600., 300.));
    }
}
