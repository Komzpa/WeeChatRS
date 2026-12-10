use chrono::{Local, TimeZone, Utc};
use egui::Context;
use serde_json::{json, Value};

use crate::{fork::matrix::threads::OpenThread, ui::app::WeeChatApp};

use super::{
    fixtures::*,
    identity::{render_with_events, text},
    ui::capture_relay,
};

fn local_date(day: u32) -> chrono::DateTime<Local> {
    Local.with_ymd_and_hms(2025, 12, day, 12, 0, 0).unwrap()
}

fn date_label(day: u32) -> String {
    local_date(day).format("%A, %-d %B %Y").to_string()
}

fn dated(row: Value, day: u32) -> Value {
    let mut row = row;
    let date = local_date(day).with_timezone(&Utc).to_rfc3339();
    row["date"] = json!(date);
    row["date_printed"] = json!(date);
    row
}

fn matrix_row(id: i64, message: &str, day: u32) -> Value {
    dated(
        matrix_backlog_line(
            id,
            message,
            json!([
                "matrix_text",
                format!("matrix_id_${id}:example.org"),
                "matrix_sender_@alice:example.org",
                "nick_alice",
                "notify_none",
                "no_highlight"
            ]),
        ),
        day,
    )
}

fn setup() -> (Context, WeeChatApp) {
    let ctx = Context::default();
    let (mut app, _) = capture_relay(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
        ctx.clone(),
    )));
    app.update_check = false;
    app.show_inline_images = false;
    app.show_link_previews = false;
    app.emoji_rendering = false;
    app.available_fonts.clear();
    app.sync_read_weechat = false;
    (ctx, app)
}

fn frame(ctx: &Context, app: &mut WeeChatApp) -> egui::FullOutput {
    render_with_events(ctx, app, 1500.0, vec![])
}

fn y(output: &egui::FullOutput, name: &str) -> f32 {
    text(output, name)
        .unwrap_or_else(|| panic!("missing painted label {name:?}"))
        .pos
        .y
}

#[test]
fn day_changes_follow_displayed_rows_in_matrix_and_irc_chat() {
    for (buffer, matrix) in [(live_matrix_room(7), true), (irc_channel(7), false)] {
        let (ctx, mut app) = setup();
        app.sync_read_weechat = true;
        let mut buffer = buffer;
        buffer["last_read_line_id"] = json!(1);
        buffers(&mut app, "relay", vec![buffer]);
        let row = |id, message, day| {
            if matrix {
                matrix_row(id, message, day)
            } else {
                dated(
                    line(
                        id,
                        message,
                        json!(["irc_privmsg", "notify_message", "nick_alice", "log1"]),
                    ),
                    day,
                )
            }
        };
        let mut hidden = row(2, "filtered row", 10);
        hidden["displayed"] = json!(false);
        snapshot(
            &mut app,
            "relay",
            7,
            vec![
                row(1, "kept first row", 9),
                hidden,
                row(3, "kept next day", 11),
                row(4, "another same day", 11),
            ],
        );
        app.select_buffer_automatically("relay/7".into());
        frame(&ctx, &mut app);
        let output = frame(&ctx, &mut app);
        assert!(y(&output, "kept first row") < y(&output, &date_label(11)));
        assert!(y(&output, &date_label(11)) < y(&output, "Unread messages"));
        assert!(y(&output, "Unread messages") < y(&output, "kept next day"));
        assert!(text(&output, &date_label(9)).is_none());
        assert!(text(&output, &date_label(10)).is_none());
        assert_eq!(
            output.shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == date_label(11))).count(),
            1
        );

        app.search_text = "kept".into();
        let search = frame(&ctx, &mut app);
        assert!(y(&search, "kept first row") < y(&search, &date_label(11)));
        assert!(y(&search, &date_label(11)) < y(&search, "kept next day"));
        assert!(text(&search, "another same day").is_none());
        app.search_text = "December".into();
        let search = frame(&ctx, &mut app);
        assert!(
            text(&search, &date_label(11)).is_none(),
            "a date label is never a message result"
        );
    }
}

#[test]
fn day_changes_render_in_archive_at_the_room_boundary_and_in_threads() {
    let (ctx, mut app) = setup();
    let mut predecessor = matrix_room(6);
    predecessor["name"] = json!("matrix.home.retired");
    predecessor["local_variables"]["room_id"] = json!("!old:example.org");
    predecessor["local_variables"]["matrix_predecessor_room_id"] = json!("");
    predecessor["local_variables"]["matrix_replacement_room_id"] = json!("!room:example.org");
    buffers(
        &mut app,
        "relay",
        vec![predecessor, live_matrix_room(7), matrix_thread(8)],
    );
    snapshot(
        &mut app,
        "relay",
        6,
        vec![
            matrix_row(1, "earlier archive", 9),
            matrix_row(2, "later archive", 10),
        ],
    );
    snapshot(
        &mut app,
        "relay",
        7,
        vec![matrix_row(3, "current room", 11)],
    );
    snapshot(
        &mut app,
        "relay",
        8,
        vec![
            matrix_row(4, "earlier thread", 12),
            matrix_row(5, "later thread", 13),
        ],
    );
    app.select_buffer_automatically("relay/7".into());
    let key = app
        .fork
        .matrix
        .buffer("relay/8")
        .unwrap()
        .thread_key(&"relay".into())
        .unwrap();
    app.fork.thread = Some(OpenThread::new(key, "#room".into()));
    for _ in 0..4 {
        frame(&ctx, &mut app);
    }
    let output = frame(&ctx, &mut app);
    for (earlier, day, later) in [
        ("earlier archive", 10, "later archive"),
        ("later archive", 11, "current room"),
        ("earlier thread", 13, "later thread"),
    ] {
        assert!(y(&output, earlier) < y(&output, &date_label(day)));
        assert!(y(&output, &date_label(day)) < y(&output, later));
    }
}
