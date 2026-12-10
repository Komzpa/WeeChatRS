use egui::{epaint::TextShape, Context, FullOutput, Rect, Shape};
use serde_json::{json, Value};

use super::{fixtures, ui::irc_capture};
use crate::ui::app::WeeChatApp;

const TOKEN: &str = "archive-19_19.0-2~20301220.1415.g7ab0ef30f940a.pgdg12+1_amd64.changes.sig";

struct Chat {
    app: WeeChatApp,
    ctx: Context,
    frame: eframe::Frame,
    size: egui::Vec2,
}

impl Chat {
    fn new() -> Self {
        let ctx = Context::default();
        let (mut app, _) = irc_capture(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
            ctx.clone(),
        )));
        app.update_check = false;
        app.font_size = 17.0;
        app.show_buffers = true;
        app.buffers_width = 400.0;
        app.show_nicklist = true;
        app.nicklist_width = 530.0;
        app.show_timestamps = true;
        app.group_messages = false;
        app.show_inline_images = false;
        app.emoji_rendering = false;
        app.show_toolbar = false;
        let mut chat = Self {
            app,
            ctx,
            frame: eframe::Frame::_new_kittest(),
            size: egui::vec2(1920.0, 1080.0),
        };
        chat.draw();
        // The bundled mono face is narrower than the one used to reproduce the notice.
        let mut fonts = chat.ctx.fonts(|fonts| fonts.definitions().clone());
        std::sync::Arc::make_mut(fonts.font_data.get_mut("JetBrainsMono").unwrap())
            .tweak
            .scale = 1.2;
        chat.ctx.set_fonts(fonts);
        chat
    }

    fn draw(&mut self) -> FullOutput {
        self.draw_events(vec![])
    }

    fn draw_events(&mut self, events: Vec<egui::Event>) -> FullOutput {
        let mut out = self.ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, self.size)),
                events,
                ..Default::default()
            },
            |ui| eframe::App::ui(&mut self.app, ui, &mut self.frame),
        );
        out.textures_delta.clear();
        out
    }

    fn settled(&mut self) -> FullOutput {
        self.draw();
        self.draw();
        self.draw()
    }
}

fn labels(out: &FullOutput) -> Vec<(&TextShape, Rect)> {
    fn visit<'a>(shape: &'a Shape, clip: Rect, text: &mut Vec<(&'a TextShape, Rect)>) {
        match shape {
            Shape::Text(label) => text.push((label, clip)),
            Shape::Vec(children) => {
                for child in children {
                    visit(child, clip, text);
                }
            }
            _ => {}
        }
    }
    let mut text = Vec::new();
    for clipped in &out.shapes {
        visit(&clipped.shape, clipped.clip_rect, &mut text);
    }
    text
}

fn notices(chat: &mut Chat, token: &str) -> FullOutput {
    let lines = (0..40).map(|index| {
        let filename = if index == 17 { token } else { "archive.tar" };
        let mut line = fixtures::line(
            index,
            &format!("\x1b[35mNotice(builder) → \x1b[0m#packages: uploaded {filename}\x1b[32m to staging {index:02}"),
            json!(["irc_notice", "nick_builder", "host_builder@example.org", "log1"]),
        );
        line["prefix"] = json!("\x1b[36m--\x1b[0m");
        line["date"] = json!(format!("2026-12-10T08:00:{index:02}Z"));
        line["date_printed"] = line["date"].clone();
        line["notify_level"] = json!(0);
        line["y"] = json!(-1);
        line
    }).collect::<Vec<Value>>();
    let mut control = fixtures::irc_channel(8);
    control["name"] = json!("irc.libera.#control");
    fixtures::buffers(
        &mut chat.app,
        "relay",
        vec![fixtures::irc_channel(7), control],
    );
    let target = if token == "archive.tar" { 8 } else { 7 };
    chat.app.select_buffer(format!("relay/{target}"));
    fixtures::snapshot(&mut chat.app, "relay", target, lines);
    chat.settled()
}

#[test]
fn long_irc_relay_notice_keeps_every_timestamp_and_wrapped_row_inside_chat() {
    let mut chat = Chat::new();
    let baseline = notices(&mut chat, "archive.tar");
    let timestamps = |out: &FullOutput| {
        labels(out)
            .into_iter()
            .filter(|(s, _)| {
                let t = s.galley.text().as_bytes();
                t.len() == 8 && t[2] == b':' && t[5] == b':'
            })
            .map(|(s, clip)| (s.galley.text().to_owned(), s.pos.x, clip.left()))
            .collect::<Vec<_>>()
    };
    let expected = timestamps(&baseline);
    assert!(expected.len() > 30);
    let (short, _) = body(&baseline, "#packages: uploaded archive.tar");
    let tail = body(&baseline, " to staging 39").0.pos;
    for (token, emoji_rendering, minimum_rows) in
        [(TOKEN.to_owned(), false, 2), ("z".repeat(300), true, 5)]
    {
        chat.app.emoji_rendering = emoji_rendering;
        let changed = notices(&mut chat, &token);
        let actual = timestamps(&changed);
        for (time, x, left) in &actual {
            let expected_x = expected
                .iter()
                .find(|(ts, _, _)| ts == time)
                .map_or(expected[0].1, |(_, x, _)| *x);
            assert!(
                (x - expected_x).abs() <= 0.5 && x >= left,
                "timestamp {time} shifted from {expected_x} to {x}; clip starts at {left}"
            );
        }
        assert!(
            actual.len() >= 29,
            "lost timestamps to clipping: {actual:?}"
        );
        let (message, clip) = body(&changed, &token);
        assert!(message.galley.size().y > short.galley.size().y);
        assert_wrapped(message, clip, short.pos.x, minimum_rows);
        for (label, clip) in labels(&changed).into_iter().filter(|(label, _)| {
            label.galley.text().starts_with("Notice(builder)")
                || label.galley.text().starts_with("#packages:")
                || label.galley.text().starts_with(" to staging")
        }) {
            assert!(label.galley.rows.iter().all(|row| {
                row.rect_without_leading_space().left() + label.pos.x >= clip.left()
            }));
        }
        let end = body(&changed, " to staging 39").0.pos;
        eprintln!(
            "token {}: timestamp x={}, left clip x={}, tail y={}→{}",
            token.len(),
            actual.last().unwrap().1,
            clip.left(),
            tail.y,
            end.y
        );
        assert!((tail.y - end.y).abs() <= 1.0, "tail {tail:?} → {end:?}");
    }
}

fn body<'a>(out: &'a FullOutput, text: &str) -> (&'a TextShape, Rect) {
    labels(out)
        .into_iter()
        .find(|(s, _)| s.galley.text().contains(text))
        .unwrap_or_else(|| panic!("missing {text:?}"))
}

fn assert_wrapped(message: &TextShape, clip: Rect, left: f32, minimum_rows: usize) {
    let rows: Vec<_> = message
        .galley
        .rows
        .iter()
        .filter(|row| !row.glyphs.is_empty())
        .map(|r| {
            r.rect_without_leading_space()
                .translate(message.pos.to_vec2())
        })
        .collect();
    assert!(rows.len() >= minimum_rows, "wrapped rects: {rows:?}");
    assert!(
        rows.iter()
            .all(|r| r.left() >= left - 0.5 && r.right() <= clip.right() + 0.5),
        "column starts at {left}; clip {clip:?}; wrapped rects: {rows:?}"
    );
}

fn matrix_line(id: i64, event: &str, message: &str) -> Value {
    fixtures::matrix_backlog_line(
        id,
        message,
        json!([
            "matrix_text",
            format!("matrix_id_{event}"),
            "matrix_sender_@alice:example.org",
            "nick_alice",
            "notify_none",
            "no_highlight"
        ]),
    )
}

#[test]
fn matrix_room_wraps_long_tokens_inside_rows_and_reply_cards() {
    let mut chat = Chat::new();
    chat.size.x = 1440.0;
    fixtures::buffers(&mut chat.app, "relay", vec![fixtures::live_matrix_room(5)]);
    chat.app.select_buffer("relay/5".into());
    let notice = format!("\x1b[35mReport from builder: \x1b[0muploaded {TOKEN}\x1b[32m to staging");
    let mut header_tags = fixtures::reply_tags().as_array().unwrap().clone();
    header_tags.retain(|tag| tag != "notify_message" && tag != "self_msg");
    header_tags.extend([json!("notify_none"), json!("no_highlight")]);
    let mut quote_tags = header_tags.clone();
    quote_tags.retain(|tag| tag != "matrix_reply_header");
    quote_tags.push(json!("matrix_reply_quote"));
    fixtures::snapshot(
        &mut chat.app,
        "relay",
        5,
        vec![
            matrix_line(1, "$source", "A regular row"),
            matrix_line(2, "$notice", &notice),
            fixtures::matrix_backlog_line(3, "Reply to Alice:", json!(header_tags)),
            fixtures::matrix_backlog_line(4, &format!("> Quoted: {TOKEN}"), json!(quote_tags)),
            matrix_line(
                5,
                "$reply:example.org",
                &notice.replace("uploaded", "re-uploaded"),
            ),
            matrix_line(6, "$later", "A later row"),
        ],
    );
    let output = chat.settled();
    let left = body(&output, "A regular row").0.pos.x;
    for prefix in ["uploaded ", "re-uploaded ", "Quoted: "] {
        let (label, clip) = body(&output, &format!("{prefix}{TOKEN}"));
        assert_wrapped(label, clip, left, 2);
    }
    assert_eq!(body(&output, "A later row").0.pos.x, left);
    body(&output, "Reply to Alice");
}

#[test]
fn long_token_wraps_inside_the_thread_viewport() {
    use crate::fork::matrix::threads::{self, OpenThread};

    let mut chat = Chat::new();
    fixtures::buffers(
        &mut chat.app,
        "relay",
        vec![fixtures::live_matrix_room(5), fixtures::matrix_thread(6)],
    );
    chat.app.select_buffer("relay/5".into());
    fixtures::snapshot(
        &mut chat.app,
        "relay",
        5,
        vec![matrix_line(1, "$root:example.org", "Parent message")],
    );
    let key = threads::root_key(&chat.app, "relay/5", "1").unwrap();
    chat.app.fork.thread = Some(OpenThread::new(key, "#room".into()));
    fixtures::snapshot(
        &mut chat.app,
        "relay",
        6,
        vec![
            matrix_line(1, "$short", "First thread row"),
            matrix_line(2, "$long", &format!("Uploaded {TOKEN} to staging")),
            matrix_line(3, "$end", "Last thread row"),
        ],
    );
    let output = chat.settled();
    let left = body(&output, "First thread row").0.pos.x;
    let (long, clip) = body(&output, TOKEN);
    assert_wrapped(long, clip, left, 3);
    assert_eq!(body(&output, "Last thread row").0.pos.x, left);
}

#[test]
fn saved_sidebar_widths_leave_forty_monospace_columns_at_800_and_1100() {
    use egui::containers::panel::PanelState;

    let mut chat = Chat::new();
    chat.app.prefix_align_max = 0;
    let mut row = fixtures::line(
        1,
        "Body column witness",
        json!(["irc_privmsg", "nick_example", "log1"]),
    );
    row["prefix"] = json!("long-chat-bot-name");
    chat.app.select_buffer("relay/7".into());
    fixtures::snapshot(&mut chat.app, "relay", 7, vec![row]);
    let mut panel_ids = [egui::Id::NULL; 2];
    for (w, h) in [
        (1920.0, 1080.0),
        (1100.0, 700.0),
        (1200.0, 720.0),
        (800.0, 600.0),
        (1920.0, 1080.0),
    ] {
        chat.size = egui::vec2(w, h);
        chat.settled();
        for id in panel_ids {
            chat.ctx.data_mut(|data| data.remove::<PanelState>(id));
        }
        let output = chat.ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, chat.size)),
                ..Default::default()
            },
            |ui| {
                panel_ids = ["buffers_panel", "nicks_panel_2"]
                    .map(|name| ui.scope_id().with_salt(egui::IdSalt::new(name)));
                eframe::App::ui(&mut chat.app, ui, &mut chat.frame);
            },
        );
        let widths = panel_ids.map(|id| PanelState::load(&chat.ctx, id).map(|s| s.size().x));
        let (label, _) = body(&output, "Body column witness");
        let viewport = chat.app.fork.send_reveal.viewport().unwrap().0;
        let usable = viewport.right() - 16.0 - label.pos.x;
        let glyph_width = label.galley.rows[0].glyphs[0].advance_width;
        eprintln!(
            "{w}x{h}: panels={widths:?}, message column={usable:.2}px, glyph={glyph_width:.2}px"
        );
        assert!((glyph_width - 12.2).abs() < 0.2);
        assert!(usable + 0.5 >= 40.0 * glyph_width, "{w}: width {usable}");
        assert_eq!(
            (chat.app.buffers_width, chat.app.nicklist_width),
            (400.0, 530.0)
        );
        if w == 1920.0 {
            assert_eq!(widths, [Some(400.0), Some(530.0)]);
        } else {
            assert!(widths[0].unwrap() < 400.0);
            assert_eq!(widths[1].is_none(), w == 800.0);
        }
    }
}

#[test]
fn filtered_badge_does_not_overlap_topic_at_supported_sizes() {
    let mut chat = Chat::new();
    chat.app.show_titlebar = true;
    chat.app.show_channel_modes = true;
    let mut channel = fixtures::irc_channel(7);
    channel["title"] = json!(format!(
        "Topic wire witness: {}",
        "Package build discussion and mirror updates are available here. ".repeat(13)
    ));
    channel["modes"] = json!("+nt");
    fixtures::buffers(&mut chat.app, "relay", vec![channel]);
    chat.app.select_buffer("relay/7".into());
    fixtures::snapshot(
        &mut chat.app,
        "relay",
        7,
        (0..146)
            .map(|id| {
                let mut row = fixtures::line(
                    id,
                    "Filtered join",
                    json!(["irc_join", "irc_smart_filter", "log4"]),
                );
                row["displayed"] = json!(false);
                row["notify_level"] = json!(0);
                row
            })
            .collect(),
    );
    for (w, h) in [(800.0, 600.0), (1100.0, 700.0), (1920.0, 1080.0)] {
        chat.size = egui::vec2(w, h);
        for show in [false, true] {
            chat.app.show_filtered_lines = show;
            let output = chat.settled();
            let (topic, _) = body(&output, "Topic wire witness:");
            let badge_label = if show {
                "showing 146 filtered"
            } else {
                "146 filtered"
            };
            let badge = body(&output, badge_label)
                .0
                .visual_bounding_rect()
                .expand(3.0);
            assert!(topic.galley.rows.len() >= 2);
            for row in &topic.galley.rows {
                let rect = row
                    .rect_without_leading_space()
                    .translate(topic.pos.to_vec2());
                assert!(
                    rect.right() <= badge.left(),
                    "{w}x{h} ({show}): topic {rect:?}, badge {badge:?}"
                );
            }
        }
    }
}

#[path = "shell_wrap.rs"]
mod shell_wrap;
