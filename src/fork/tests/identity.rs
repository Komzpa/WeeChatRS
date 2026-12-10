use egui::{Context, Pos2, RawInput, Rect, Shape};
use serde_json::{json, Value};

use crate::{
    fork::matrix::identity::{nick, sender},
    relay::models::Line,
    ui::app::{ConnectionProfile, WeeChatApp},
};

use super::fixtures::{buffers, irc_channel, line, matrix_room, snapshot};

pub(super) fn room_with_members(members: &[(&str, &str, &str)]) -> Value {
    let mut room = matrix_room(1);
    let profiles: Vec<_> = members
        .iter()
        .map(|(id, nick, name)| {
            json!({
                "user_id": id, "nick": nick, "display_name": name, "membership": "join",
                "role": "member", "power_level": 0, "avatar_mxc": null
            })
        })
        .collect();
    room["local_variables"]["matrix_members_v1"] = json!(serde_json::to_string(&profiles).unwrap());
    room["local_variables"]["matrix_mentions"] = json!("[]");
    room
}

pub(super) fn matrix_line(id: i64, prefix: &str, nick: &str, sender: Option<&str>, body: &str) -> Value {
    let mut tags = vec![
        "matrix_text".to_owned(),
        format!("matrix_id_${id}"),
        format!("nick_{nick}"),
        "prefix_nick_default".into(),
        "notify_none".into(),
        "no_highlight".into(),
    ];
    if let Some(sender) = sender {
        tags.push(format!("matrix_sender_{sender}"));
    }
    let mut line = line(id, body, json!(tags));
    line["prefix"] = json!(prefix);
    line["notify_level"] = json!(-1);
    line
}

pub(super) fn setup(ctx: &Context, room: Value, lines: Vec<Value>) -> WeeChatApp {
    let mut app = WeeChatApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    app.update_check = false;
    app.available_fonts.clear();
    app.show_timestamps = false;
    app.show_nicklist = false;
    app.profiles.push(ConnectionProfile::default());
    buffers(&mut app, "relay", vec![room]);
    snapshot(&mut app, "relay", 1, lines);
    app.selected_buffer_id = Some("relay/1".into());
    app
}

fn first_line(app: &WeeChatApp) -> &Line {
    &app.buffer_by_id("relay/1").unwrap().messages[0]
}

#[test]
fn matrix_nick_rows_keep_identities_separate_with_short_disambiguation() {
    let members = [
        ("@one:alpha.org", "Alex (@one:alpha.org)", "Alex"),
        ("@two:alpha.net", "Alex (@two:alpha.net)", "Alex"),
        ("@three:beta.net", "Alex (@three:beta.net)", "Alex"),
        ("@four:beta.net", "Alex (@four:beta.net)", "Alex"),
        ("@five:gamma.net", "Alex (@five:gamma.net)", "Alex"),
    ];
    let app = setup(&Context::default(), room_with_members(&members), vec![]);
    let expected = [
        "alpha.org",
        "alpha.net",
        "@three:beta.net",
        "@four:beta.net",
        "gamma",
    ];
    for ((id, wire_nick, _), qualifier) in members.into_iter().zip(expected) {
        let identity = nick(&app.fork.matrix, "relay/1", wire_nick).unwrap();
        assert_eq!(identity.user_id, id);
        assert_eq!(identity.label(), format!("Alex ·{qualifier}"));
    }
}

#[test]
fn matrix_nick_clusters_do_not_merge_unproven_same_name_members() {
    let members = [
        ("@one:example.org", "Alex", "Alex"),
        ("@two:example.org", "Alex", "Alex"),
    ];
    let app = setup(
        &Context::default(),
        room_with_members(&members),
        vec![
            matrix_line(1, "Alex", "Alex", None, "first post"),
            matrix_line(2, "Alex", "Alex", Some("@two:example.org"), "second post"),
        ],
    );
    assert!(nick(&app.fork.matrix, "relay/1", "Alex").is_none());
    assert!(sender(&app.fork.matrix, "relay/1", first_line(&app)).is_none());
    let second = &app.buffer_by_id("relay/1").unwrap().messages[1];
    assert!(crate::fork::ui::row::group_authors(
        &app,
        Some("relay/1"),
        Some(first_line(&app)),
        second
    ));
}

#[test]
fn decorated_profile_lookup_never_substitutes_another_identity() {
    let members = [("@other:example.org", "Alex", "Alex")];
    let app = setup(&Context::default(), room_with_members(&members), vec![]);
    assert!(nick(&app.fork.matrix, "relay/1", "Alex (@missing:example.org)").is_none());
    assert!(nick(&app.fork.matrix, "relay/1", "Mallory (@other:example.org)").is_none());
}

#[test]
fn matrix_message_prefix_uses_the_same_short_disambiguation() {
    let members = [
        ("@one:alpha.org", "Alex (@one:alpha.org)", "Alex"),
        ("@two:beta.org", "Alex (@two:beta.org)", "Alex"),
    ];
    let ctx = Context::default();
    let mut app = setup(
        &ctx,
        room_with_members(&members),
        vec![
            matrix_line(
                1,
                "\x1b[32mAlex\x1b[0m (@one:alpha.org)",
                members[0].1,
                Some(members[0].0),
                "first post",
            ),
            matrix_line(2, "Alex", "Alex", Some(members[1].0), "second post"),
            matrix_line(3, "Alex", "Alex", Some(members[0].0), "third post"),
        ],
    );
    assert_eq!(
        sender(&app.fork.matrix, "relay/1", first_line(&app))
            .unwrap()
            .label(),
        nick(&app.fork.matrix, "relay/1", members[0].1)
            .unwrap()
            .label()
    );
    let lines = &app.buffer_by_id("relay/1").unwrap().messages;
    assert_eq!(
        sender(&app.fork.matrix, "relay/1", &lines[1])
            .unwrap()
            .user_id,
        members[1].0
    );
    assert!(!crate::fork::ui::row::group_authors(
        &app,
        Some("relay/1"),
        Some(&lines[1]),
        &lines[2]
    ));
    let output = render(&ctx, &mut app, 1100.0);
    let author = text(&output, "Alex ·alpha").unwrap();
    assert_ne!(
        author.galley.job.sections[0].format.color,
        author.galley.job.sections[1].format.color
    );
    assert!(text(&output, "Alex ·beta").is_some());
}

#[test]
fn matrix_irc_bridge_prefix_keeps_nick_and_short_network() {
    let id = "@irc_oftc.chat_river:example.org";
    let ctx = Context::default();
    let mut app = setup(
        &ctx,
        matrix_room(1),
        vec![matrix_line(
            1,
            "+irc_oftc.chat_river",
            "irc_oftc.chat_river",
            Some(id),
            "bridge post",
        )],
    );
    let identity = sender(&app.fork.matrix, "relay/1", first_line(&app)).unwrap();
    assert_eq!(identity.user_id, id);
    assert_eq!(identity.label(), "river ·oftc");
    assert!(text(&render(&ctx, &mut app, 1100.0), "+river ·oftc").is_some());
}

fn render(ctx: &Context, app: &mut WeeChatApp, width: f32) -> egui::FullOutput {
    render_with_events(ctx, app, width, vec![])
}

pub(super) fn render_with_events(
    ctx: &Context, app: &mut WeeChatApp, width: f32, events: Vec<egui::Event>,
) -> egui::FullOutput {
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 700.0))),
            events,
            ..Default::default()
        },
        |ui| eframe::App::ui(app, ui, &mut frame),
    );
    output.textures_delta.clear();
    output
}

pub(super) fn text<'a>(output: &'a egui::FullOutput, name: &str) -> Option<&'a egui::epaint::TextShape> {
    output.shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(shape) if shape.galley.job.text == name => Some(shape),
        _ => None,
    })
}

#[test]
fn harness_long_sender_cannot_push_messages_into_the_middle_of_the_room() {
    let ctx = Context::default();
    let name = format!("{}Z", "VeryLongName".repeat(10));
    let mut app = setup(
        &ctx,
        matrix_room(1),
        vec![
            matrix_line(
                1,
                "Alice",
                "Alice",
                Some("@alice:example.org"),
                "short author body",
            ),
            matrix_line(
                2,
                &name,
                &name,
                Some("@other:example.org"),
                "long author body",
            ),
            matrix_line(3, &name, &name, Some("@other:example.org"), "grouped body"),
        ],
    );
    app.group_messages = true;
    app.prefix_suffix = "|".into();
    for (width, cap) in [(1100.0, 0), (640.0, 0), (1100.0, 9)] {
        app.prefix_align_max = cap;
        let output = render(&ctx, &mut app, width);
        let author = text(&output, &name).unwrap();
        assert!(author.galley.rows.len() > 1);
        assert_eq!(
            author
                .galley
                .rows
                .last()
                .unwrap()
                .glyphs
                .last()
                .unwrap()
                .chr,
            'Z'
        );
        let bound = if cap == 0 { 260.0 } else { 120.0 };
        assert!(app.prefix_col_widths["relay/1"] <= bound);
        assert!(author.galley.size().x <= bound + 1.0);
        let first = text(&output, "short author body").unwrap().pos.x;
        assert!((text(&output, "long author body").unwrap().pos.x - first).abs() < 1.0);
        assert!((text(&output, "grouped body").unwrap().pos.x - first).abs() < 1.0);
        assert!(text(&output, "|").unwrap().pos.x < first);
    }
}

#[test]
fn harness_full_matrix_sender_has_room_for_the_last_letter() {
    let ctx = Context::default();
    let prefix = "Federated Display NameZ";
    let mut app = setup(
        &ctx,
        matrix_room(1),
        vec![matrix_line(
            1,
            prefix,
            prefix,
            Some("@member:example.org"),
            "first body",
        )],
    );
    let output = render(&ctx, &mut app, 1100.0);
    let author = text(&output, prefix).unwrap();
    assert_eq!(author.galley.rows.len(), 1);
    assert_eq!(author.galley.rows[0].glyphs.last().unwrap().chr, 'Z');
    assert!(author.pos.x + author.galley.rect.max.x <= text(&output, "│").unwrap().pos.x);
}

#[test]
fn irc_relay_sender_keeps_the_upstream_prefix_without_matrix_compaction() {
    let ctx = Context::default();
    let prefix = "irc_oftc.chat_river";
    let mut message = line(
        1,
        "irc post",
        json!([
            "irc_privmsg",
            "nick_irc_oftc.chat_river",
            "notify_message",
            "log1"
        ]),
    );
    message["prefix"] = json!(prefix);
    let long = "LongIrcNick".repeat(5);
    let mut long_message = line(
        2,
        "long irc post",
        json!(["irc_privmsg", "notify_message", "log1"]),
    );
    long_message["prefix"] = json!(long);
    let mut app = setup(&ctx, irc_channel(1), vec![message, long_message]);
    app.prefix_align_max = 0;
    assert!(sender(&app.fork.matrix, "relay/1", first_line(&app)).is_none());
    let output = render(&ctx, &mut app, 1100.0);
    assert!(text(&output, prefix).is_some());
    assert!(text(&output, "river ·oftc").is_none());
    assert!(app.prefix_col_widths["relay/1"] > 260.0);
    assert_eq!(text(&output, &long).unwrap().galley.rows.len(), 1);
}

#[test]
fn retained_bridge_sender_and_literal_label_both_show_escaped_mxids() {
    let ctx = Context::default();
    let bridge_id = "@irc_oftc.chat_river:example.org";
    let literal_id = "@literal\u{202e}:example.org";
    let mut app = setup(
        &ctx,
        room_with_members(&[(literal_id, "river ·of\u{200b}tc", "river ·of\u{200b}tc")]),
        vec![
            matrix_line(
                1,
                "irc_oftc.chat_river",
                "irc_oftc.chat_river",
                Some(bridge_id),
                "bridge",
            ),
            matrix_line(
                2,
                "river ·of\u{200b}tc",
                "river ·of\u{200b}tc",
                Some(literal_id),
                "literal",
            ),
        ],
    );
    let output = render(&ctx, &mut app, 1100.0);
    assert!(text(&output, "river ·oftc [irc_oftc.chat_river@example.org]").is_some());
    assert!(text(
        &output,
        "river ·of\u{200b}tc [literal\\u{202e}@example.org]"
    )
    .is_some());
}

#[test]
fn roster_indexes_build_once_for_5000_members_across_frames() {
    let ctx = Context::default();
    let names: Vec<_> = (0..5000)
        .map(|i| (format!("@user{i}:example.org"), format!("Name{i}")))
        .collect();
    let members: Vec<_> = names
        .iter()
        .map(|(id, name)| (id.as_str(), name.as_str(), name.as_str()))
        .collect();
    let room = room_with_members(&members);
    let mut app = setup(
        &ctx,
        room.clone(),
        vec![matrix_line(
            1,
            "Name4999",
            "Name4999",
            Some(&names[4999].0),
            "hello",
        )],
    );
    assert_eq!(app.fork.matrix.roster_builds, 1);
    for _ in 0..4 {
        let output = render(&ctx, &mut app, 1100.0);
        assert!(text(&output, "Name4999").is_some());
    }
    buffers(&mut app, "relay", vec![room]);
    assert_eq!(app.fork.matrix.roster_builds, 1);
    buffers(&mut app, "relay", vec![room_with_members(&members[..4999])]);
    assert_eq!(app.fork.matrix.roster_builds, 2);
}

#[test]
fn stacked_room_reply_card_and_thread_use_the_same_resolved_author() {
    use crate::fork::matrix::threads::{root_key, OpenThread};

    let ctx = Context::default();
    let members = [
        ("@one:alpha.org", "Alex (@one:alpha.org)", "Alex"),
        ("@two:beta.org", "Alex (@two:beta.org)", "Alex"),
    ];
    let mut room = room_with_members(&members);
    room["local_variables"]["matrix_replacement_room_id"] = json!("");
    let mut target = matrix_line(1, "Alex", "Alex", Some(members[0].0), "root post");
    target["tags"][1] = json!("matrix_id_$root:example.org");
    let mut header = matrix_line(2, "", "", None, "Reply to Alex:");
    header["tags"] = json!([
        "matrix_id_$answer",
        "matrix_reply",
        "matrix_reply_header",
        "matrix_reply_id_$root:example.org",
        "matrix_reply_sender_hex_416c6578",
        "notify_none",
        "no_highlight"
    ]);
    let mut answer = matrix_line(3, "Alex", "Alex", Some(members[1].0), "answer post");
    answer["tags"][1] = json!("matrix_id_$answer");
    let mut app = setup(&ctx, room.clone(), vec![target, header, answer]);
    let narrow = render(&ctx, &mut app, 400.0);
    let author = text(&narrow, "Alex ·alpha").unwrap();
    assert!(author.pos.y < text(&narrow, "root post").unwrap().pos.y);
    assert!(text(&narrow, "Reply to Alex ·alpha").is_some());

    buffers(
        &mut app,
        "relay",
        vec![room, super::fixtures::matrix_thread(6)],
    );
    snapshot(
        &mut app,
        "relay",
        6,
        vec![matrix_line(
            8,
            "Alex",
            "Alex",
            Some(members[0].0),
            "thread post",
        )],
    );
    app.fork.thread = Some(OpenThread::new(
        root_key(&app, "relay/1", "1").unwrap(),
        "#room".into(),
    ));
    let wide = render(&ctx, &mut app, 1200.0);
    let thread_post_x = text(&wide, "thread post").unwrap().pos.x;
    let avatar_offset = crate::fork::ui::avatars::small_edge(&app)
        + ctx.global_style().spacing.item_spacing.x;
    assert!(wide.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::Text(author) if author.galley.job.text == "Alex ·alpha"
            && (author.pos.x - thread_post_x - avatar_offset).abs() < 4.0
    )));
}
