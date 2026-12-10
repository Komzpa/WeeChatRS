use egui::{Context, Event, Modifiers, PointerButton, Pos2};
use serde_json::{json, Value};

use crate::{
    fork::ui::profile_card::{act, expire_query, from_line, from_nick, Action},
    relay::models::Nick,
    ui::app::WeeChatApp,
};

use super::{
    fixtures::{buffers, dispatch, event, irc_channel, line, matrix_room, snapshot},
    identity::{matrix_line, render_with_events, room_with_members, text},
    ui::{irc_capture, Request},
};

type Requests = std::sync::Arc<std::sync::Mutex<Vec<Request>>>;
const TARGET: &str = "@river:example.org";
const OWN_ID: &str = "@owner:example.org";
const SOURCE: &str = "relay/1";

fn setup(room: Value) -> (Context, WeeChatApp, Requests) {
    let ctx = Context::default();
    let (mut app, requests) = irc_capture(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
        ctx.clone(),
    )));
    app.update_check = false;
    app.available_fonts.clear();
    app.show_nicklist = false;
    buffers(&mut app, "relay", vec![irc_channel(7), room]);
    app.select_buffer(SOURCE.into());
    requests.lock().unwrap().clear();
    (ctx, app, requests)
}

fn nick(name: &str, prefix: &str) -> Nick {
    Nick {
        name: name.into(),
        prefix: prefix.into(),
        color_ansi: String::new(),
        away: false,
    }
}

fn nicks(app: &mut WeeChatApp, buffer: u64, name: &str) {
    dispatch(
        app,
        "relay",
        json!({
            "request_id": format!("_nicks:{buffer}"), "code": 200, "body": {
                "id": 0, "parent_group_id": -1, "visible": false, "groups": [],
                "nicks": [{"id": 12, "parent_group_id": 0, "name": name,
                           "prefix": "@", "color": "", "visible": true}]
            }
        }),
    );
}

fn server(id: i64) -> Value {
    json!({"id": id, "number": id, "name": "matrix.home", "short_name": "home",
        "local_variables": {"plugin": "matrix", "type": "server", "server": "home", "nick": OWN_ID}
    })
}

fn dm(id: i64, peer: &str, account: &str) -> Value {
    let mut room = room_with_members(&[(OWN_ID, "Owner", "Owner"), (peer, "River", "River")]);
    room["id"] = json!(id as f64);
    room["number"] = json!(id);
    room["name"] = json!(format!("matrix.{account}.dm{id}"));
    room["short_name"] = json!("River");
    room["local_variables"]["room_id"] = json!(format!("!direct{id}:example.org"));
    room["local_variables"]["type"] = json!("private");
    room["local_variables"]["server"] = json!(account);
    room
}

fn render(ctx: &Context, app: &mut WeeChatApp, events: Vec<Event>) -> egui::FullOutput {
    render_with_events(ctx, app, 1100.0, events)
}

#[test]
fn matrix_member_profiles_require_safe_structured_identity_and_avatar() {
    let (_, app, _) = setup(matrix_room(1));
    let room = app.fork.matrix.buffer(SOURCE).unwrap();
    assert_eq!(room.members.len(), 1);
    assert_eq!(room.members[0].user_id, "@alice:example.org");
    assert_eq!(
        room.members[0].avatar_mxc.as_deref(),
        Some("mxc://example.org/alice-avatar")
    );
    let invalid = from_nick(&app, Some(SOURCE), &nick("Bad avatar", "@"), Pos2::ZERO).unwrap();
    assert!(invalid.target.is_none());
}

#[test]
fn message_sender_profile_uses_matrix_identity_and_ranked_prefixes() {
    let (_, mut app, _) = setup(matrix_room(1));
    snapshot(
        &mut app,
        "relay",
        1,
        vec![
            matrix_line(
                1,
                "\x1b[31m&\x1b[0malice",
                "alice",
                Some("@alice:example.org"),
                "ranked post",
            ),
            matrix_line(
                2,
                "Former Name",
                "Former Name",
                Some("@alice:example.org"),
                "tagged post",
            ),
            matrix_line(3, "🌻", "🌻", Some("@alice:example.org"), "emoji author"),
            matrix_line(4, "alice", "alice", None, "untagged historical author"),
        ],
    );
    let lines = &app.buffer_by_id(SOURCE).unwrap().messages;
    assert!(from_line(&app, Some(SOURCE), &lines[3], Pos2::ZERO).is_none());
    for line in lines.iter().take(3) {
        let card = from_line(&app, Some(SOURCE), line, Pos2::ZERO).unwrap();
        assert_eq!(card.target.as_deref(), Some("@alice:example.org"));
        assert_eq!(card.role, "moderator");
    }
    assert_eq!(
        from_line(&app, Some(SOURCE), &lines[0], Pos2::ZERO)
            .unwrap()
            .name,
        "alice"
    );
}

#[test]
fn message_sender_profile_requires_a_real_irc_nick() {
    let (ctx, mut app, requests) = setup(matrix_room(1));
    nicks(&mut app, 7, "River");
    let mut proven = line(
        1,
        "irc post",
        json!(["irc_privmsg", "nick_River", "notify_message", "log1"]),
    );
    proven["prefix"] = json!("+River");
    let mut unknown = proven.clone();
    unknown["id"] = json!(2);
    unknown["prefix"] = json!("Unlisted");
    unknown["tags"] = json!(["irc_privmsg", "nick_Unlisted", "notify_message"]);
    snapshot(&mut app, "relay", 7, vec![proven, unknown]);
    let lines = &app.buffer_by_id("relay/7").unwrap().messages;
    let card = from_line(&app, Some("relay/7"), &lines[0], Pos2::ZERO).unwrap();
    assert_eq!(card.role, "Operator");
    assert!(from_line(&app, Some("relay/7"), &lines[1], Pos2::ZERO).is_none());
    act(&mut app, &ctx, &card, Action::Query);
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send("7".into(), "/query River".into())]
    );
}

#[test]
fn matrix_profile_query_uses_mxid_not_display_nick() {
    let room = room_with_members(&[(TARGET, "River", "River")]);
    let (ctx, mut app, requests) = setup(room.clone());
    buffers(
        &mut app,
        "relay",
        vec![
            room.clone(),
            irc_channel(7),
            server(4),
            dm(5, TARGET, "home"),
        ],
    );
    let card = from_nick(&app, Some(SOURCE), &nick("River", " "), Pos2::ZERO).unwrap();
    app.select_buffer("relay/7".into());
    requests.lock().unwrap().clear();
    act(&mut app, &ctx, &card, Action::Whois);
    act(&mut app, &ctx, &card, Action::Query);
    assert_eq!(
        *requests.lock().unwrap(),
        [
            Request::Send("1".into(), format!("/whois {TARGET}")),
            Request::Send("1".into(), format!("/query {TARGET}")),
        ]
    );
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/7"));

    buffers(
        &mut app,
        "other-relay",
        vec![server(4), dm(2, TARGET, "home")],
    );
    buffers(
        &mut app,
        "relay",
        vec![
            room.clone(),
            irc_channel(7),
            server(4),
            dm(2, TARGET, "wrong-account"),
            dm(3, "@other:example.org", "home"),
            dm(5, TARGET, "home"),
        ],
    );
    render(&ctx, &mut app, vec![]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/7"));
    buffers(
        &mut app,
        "relay",
        vec![
            room.clone(),
            irc_channel(7),
            server(4),
            dm(5, TARGET, "home"),
            dm(6, TARGET, "home"),
        ],
    );
    render(&ctx, &mut app, vec![]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/6"));
}

#[test]
fn matrix_profile_query_refuses_ambiguous_identities() {
    let (ctx, mut app, requests) = setup(room_with_members(&[
        (TARGET, "River", "River"),
        ("@another:example.org", "River", "River"),
    ]));
    let card = from_nick(&app, Some(SOURCE), &nick("River", " "), Pos2::ZERO).unwrap();
    assert!(card.target.is_none());
    act(&mut app, &ctx, &card, Action::Query);
    assert!(requests.lock().unwrap().is_empty());
    assert!(app.fork.pending_query.is_none());
}

#[test]
fn command_switch_target_accepts_quoted_arguments() {
    let mut room = room_with_members(&[(TARGET, "River", "River")]);
    room["local_variables"]["matrix_replacement_room_id"] = json!("");
    let (ctx, mut app, requests) = setup(room.clone());
    app.input_text = format!("/query \"{TARGET}\"");
    app.send_current_message();
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send("1".into(), format!("/query {TARGET}"))]
    );
    buffers(
        &mut app,
        "relay",
        vec![room, irc_channel(7), server(4), dm(5, TARGET, "home")],
    );
    render(&ctx, &mut app, vec![]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/5"));

    app.select_buffer("relay/1".into());
    app.input_text = format!("/query {TARGET}");
    app.send_current_message();
    assert!(app.fork.pending_query.is_some());
    app.input_text = "/j #joined key".into();
    app.send_current_message();
    assert!(app.fork.pending_query.is_none());
    assert_eq!(app.pending_buffer_switch.as_deref(), Some("#joined"));
    app.send_command("/join #room key");
    assert_eq!(app.pending_buffer_switch.as_deref(), Some("#room"));
    app.select_buffer("relay/7".into());
    requests.lock().unwrap().clear();
    app.input_text = "/query \"[River]\" hello".into();
    app.send_current_message();
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send("7".into(), "/query [River] hello".into())]
    );
    let mut irc_dm = irc_channel(8);
    irc_dm["name"] = json!("irc.libera.[River]");
    irc_dm["short_name"] = json!("[River]");
    irc_dm["local_variables"]["type"] = json!("private");
    buffers(&mut app, "relay", vec![irc_channel(7), irc_dm]);
    render(&ctx, &mut app, vec![]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/8"));
}

#[test]
fn clicking_nick_and_message_author_opens_source_profile() {
    let room = room_with_members(&[(TARGET, "River", "River")]);
    let (ctx, mut app, _) = setup(room);
    app.show_nicklist = true;
    nicks(&mut app, 1, "River");
    snapshot(
        &mut app,
        "relay",
        1,
        vec![matrix_line(1, "River", "River", Some(TARGET), "river post")],
    );
    let output = render(&ctx, &mut app, vec![]);
    for label in ["@ River", "River"] {
        let shape = text(&output, label).unwrap();
        let pos = shape.pos + shape.galley.rect.center().to_vec2();
        let pointer = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        render(&ctx, &mut app, vec![Event::PointerMoved(pos)]);
        render(&ctx, &mut app, vec![pointer(true)]);
        render(&ctx, &mut app, vec![pointer(false)]);
        assert_eq!(
            app.fork.profile_card.take().unwrap().target.as_deref(),
            Some(TARGET)
        );
    }
}

#[test]
fn profile_mention_returns_to_its_source_and_targets_the_selected_mxid() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

    let mut room = room_with_members(&[(TARGET, "River", "River")]);
    room["local_variables"]["matrix_replacement_room_id"] = json!("");
    let (ctx, mut app, requests) = setup(room);
    let card = from_nick(&app, Some(SOURCE), &nick("River", " "), Pos2::ZERO).unwrap();
    app.select_buffer("relay/7".into());
    act(&mut app, &ctx, &card, Action::Mention);
    assert_eq!(app.selected_buffer_id.as_deref(), Some(SOURCE));
    requests.lock().unwrap().clear();
    app.send_current_message();
    let requests = requests.lock().unwrap();
    let [Request::Send(buffer, command)] = requests.as_slice() else {
        panic!("unexpected requests {requests:?}")
    };
    let encoded = command.strip_prefix("/matrix-send ").unwrap();
    let payload: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded).unwrap()).unwrap();
    assert_eq!(buffer, "1");
    assert_eq!(
        payload["mentions"],
        json!([{"label": "@River", "user_id": TARGET}])
    );
}

#[test]
fn card_rejects_reused_relay_buffer_id() {
    let room = room_with_members(&[(TARGET, "River", "River")]);
    let (ctx, mut app, requests) = setup(room.clone());
    let card = from_nick(&app, Some(SOURCE), &nick("River", " "), Pos2::ZERO).unwrap();
    let mut replacement = room;
    replacement["local_variables"]["room_id"] = json!("!replacement:example.org");
    buffers(&mut app, "relay", vec![replacement]);
    requests.lock().unwrap().clear();
    act(&mut app, &ctx, &card, Action::Query);
    assert!(requests.lock().unwrap().is_empty());
}

#[test]
fn profile_does_not_emit_a_command_for_an_mxid_containing_whitespace() {
    let injected = "@not a single argument:example.org";
    let (ctx, mut app, requests) = setup(room_with_members(&[(injected, "River", "River")]));
    let card = from_nick(&app, Some(SOURCE), &nick("River", " "), Pos2::ZERO).unwrap();
    assert_eq!(card.target.as_deref(), Some(injected));
    act(&mut app, &ctx, &card, Action::Query);
    act(&mut app, &ctx, &card, Action::Whois);
    assert!(requests.lock().unwrap().is_empty());
}

#[test]
fn matrix_query_rejects_extra_arguments_and_direct_dispatch_normalizes_the_same_wire() {
    let mut room = room_with_members(&[(TARGET, "River", "River")]);
    room["local_variables"]["matrix_replacement_room_id"] = json!("");
    let (ctx, mut app, requests) = setup(room);
    app.input_text = format!("/query {TARGET} extra");
    app.send_current_message();
    assert!(app.fork.pending_query.is_none());
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send("1".into(), format!("/query {TARGET} extra"))]
    );
    requests.lock().unwrap().clear();
    app.send_command(&format!("/query \"{TARGET}\""));
    assert!(app.fork.pending_query.is_some());
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send("1".into(), format!("/query {TARGET}"))]
    );
    expire_query(&mut app);
    render(&ctx, &mut app, vec![]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some(SOURCE));
    assert!(app
        .buffer_by_id(SOURCE)
        .unwrap()
        .messages
        .back()
        .unwrap()
        .plain_message
        .contains("No verified two-member buffer"));
}

#[test]
fn matrix_query_fallback_picks_recent_exact_dm_and_excludes_invited_third_member() {
    let room = room_with_members(&[(TARGET, "River", "River")]);
    let (ctx, mut app, requests) = setup(room.clone());
    let mut group = dm(8, TARGET, "home");
    let encoded = group["local_variables"]["matrix_members_v1"]
        .as_str()
        .unwrap();
    let mut roster: Vec<Value> = serde_json::from_str(encoded).unwrap();
    roster[1]["membership"] = json!("invite");
    let mut extra = roster[1].clone();
    extra["user_id"] = json!("@third:example.org");
    roster.push(extra);
    group["local_variables"]["matrix_members_v1"] = json!(serde_json::to_string(&roster).unwrap());
    buffers(
        &mut app,
        "relay",
        vec![
            room,
            irc_channel(7),
            server(4),
            dm(5, TARGET, "home"),
            dm(6, TARGET, "home"),
            group,
        ],
    );
    let card = from_nick(&app, Some(SOURCE), &nick("River", " "), Pos2::ZERO).unwrap();
    for (id, day) in [(5, "08"), (6, "09"), (8, "10")] {
        let mut post = matrix_line(1, "River", "River", Some(TARGET), "dm");
        post["date"] = json!(format!("2026-12-{day}T08:00:00Z"));
        snapshot(&mut app, "relay", id, vec![post]);
    }
    requests.lock().unwrap().clear();
    act(&mut app, &ctx, &card, Action::Query);
    render(&ctx, &mut app, vec![]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some(SOURCE));
    expire_query(&mut app);
    render(&ctx, &mut app, vec![]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/6"));
}

#[test]
fn matrix_query_skips_an_upgraded_dm_only_while_its_successor_is_usable() {
    let mut source = room_with_members(&[(TARGET, "River", "River")]);
    source["local_variables"]["matrix_replacement_room_id"] = json!("");
    let (ctx, mut app, _) = setup(source.clone());
    let mut old = dm(5, TARGET, "home");
    old["local_variables"]["matrix_replacement_room_id"] = json!("!direct6:example.org");
    let mut current = dm(6, TARGET, "home");
    current["local_variables"]["matrix_replacement_room_id"] = json!("");
    for hidden in [true, false] {
        current["hidden"] = json!(hidden);
        buffers(&mut app, "relay", vec![source.clone(), server(4), old.clone(), current.clone()]);
        app.select_buffer(SOURCE.into());
        let mut recent = matrix_line(1, "River", "River", Some(TARGET), "Predecessor message");
        recent["date"] = json!("2026-12-10T08:00:00Z");
        snapshot(&mut app, "relay", 5, vec![recent]);
        let card = from_nick(&app, Some(SOURCE), &nick("River", " "), Pos2::ZERO).unwrap();
        act(&mut app, &ctx, &card, Action::Query);
        expire_query(&mut app);
        render(&ctx, &mut app, vec![]);
        let expected = if hidden { "relay/5" } else { "relay/6" };
        assert_eq!(app.selected_buffer_id.as_deref(), Some(expected));
        if hidden {
            // A parked predecessor draft prevents ordinary navigation from
            // correcting a wrong DM choice and masking a query regression.
            app.input_text = "Old direct-chat draft".into();
            app.select_buffer(SOURCE.into());
        }
    }
}

#[test]
fn irc_rename_invalidates_card_even_if_the_old_nick_is_reused_before_paint() {
    let (_, mut app, requests) = setup(matrix_room(1));
    nicks(&mut app, 7, "River");
    app.fork.profile_card = from_nick(&app, Some("relay/7"), &nick("River", "@"), Pos2::ZERO);
    assert!(app.fork.profile_card.is_some());
    let member = |id, name| json!({"id": id, "parent_group_id": 0, "name": name, "prefix": "@", "color": "", "visible": true});
    event(
        &mut app,
        "relay",
        "nicklist_nick_removing",
        7,
        member(12, "River"),
    );
    event(
        &mut app,
        "relay",
        "nicklist_nick_added",
        7,
        member(13, "Ada"),
    );
    event(
        &mut app,
        "relay",
        "nicklist_nick_added",
        7,
        member(14, "River"),
    );
    assert!(app.fork.profile_card.is_none());
    assert!(requests.lock().unwrap().is_empty());
}

#[test]
fn matrix_whois_requires_current_exact_profile_even_with_a_matching_display_name() {
    let room = room_with_members(&[(TARGET, "River", "River")]);
    let (ctx, mut app, requests) = setup(room);
    let card = from_nick(&app, Some(SOURCE), &nick("River", " "), Pos2::ZERO).unwrap();
    buffers(
        &mut app,
        "relay",
        vec![room_with_members(&[("@other:example.org", TARGET, TARGET)])],
    );
    act(&mut app, &ctx, &card, Action::Whois);
    assert!(requests.lock().unwrap().is_empty());
    app.fork.profile_card = Some(card);
    render(&ctx, &mut app, vec![]);
    let output = render(&ctx, &mut app, vec![]);
    assert!(text(&output, "Profile unavailable in this room").is_some());
}

#[test]
fn disconnect_and_close_clear_identity_state_with_no_fallback_buffer() {
    use crate::relay::backend::BackendEvent;
    for disconnect in [true, false] {
        let mut room = room_with_members(&[(TARGET, "River", "River")]);
        room["local_variables"]["matrix_replacement_room_id"] = json!("");
        let (ctx, mut app, requests) = setup(room.clone());
        buffers(&mut app, "relay", vec![room.clone()]);
        let card = from_nick(&app, Some(SOURCE), &nick("River", ""), Pos2::ZERO).unwrap();
        act(&mut app, &ctx, &card, Action::Mention);
        assert_eq!(app.input_text, "@River ");
        act(&mut app, &ctx, &card, Action::Query);
        app.fork.profile_card = Some(card);
        assert!(app.fork.pending_query.is_some());
        if disconnect {
            app.handle_event("relay", BackendEvent::Disconnected);
        } else {
            event(&mut app, "relay", "buffer_closed", 1, Value::Null);
        }
        assert!(app.selected_buffer_id.is_none());
        assert!(app.fork.pending_query.is_none());
        assert!(app.fork.profile_card.is_none());
        if disconnect {
            app.handle_event("relay", BackendEvent::Connected);
            app.handle_event("relay", BackendEvent::_WeeChatSocket(1));
        }
        buffers(&mut app, "relay", vec![room]);
        requests.lock().unwrap().clear();
        app.send_current_message();
        assert_eq!(
            *requests.lock().unwrap(),
            [Request::Send("1".into(), "@River ".into())]
        );
    }
}

#[test]
fn picker_starts_fresh_when_closed_buffer_returns_with_same_relay_id() {
    use egui::Key;
    let members = [
        ("@ada:example.org", "Ada", "Ada"),
        (TARGET, "River", "River"),
    ];
    let room = room_with_members(&members);
    let (ctx, mut app, _) = setup(room.clone());
    buffers(&mut app, "relay", vec![room.clone()]);
    let key = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    render(&ctx, &mut app, vec![]);
    render(&ctx, &mut app, vec![Event::Text("@".into())]);
    render(&ctx, &mut app, vec![key(Key::ArrowDown)]);
    event(&mut app, "relay", "buffer_closed", 1, Value::Null);
    assert!(app.selected_buffer_id.is_none());
    buffers(&mut app, "relay", vec![room]);
    render(&ctx, &mut app, vec![]);
    render(&ctx, &mut app, vec![key(Key::Enter)]);
    assert_eq!(app.input_text, "@Ada ");
}

#[test]
fn matrix_account_buffer_can_query_without_a_room_id() {
    let (ctx, mut app, requests) = setup(matrix_room(1));
    buffers(&mut app, "relay", vec![server(4)]);
    app.select_buffer("relay/4".into());
    requests.lock().unwrap().clear();
    app.input_text = format!("/query \"{TARGET}\"");
    app.send_current_message();
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send("4".into(), format!("/query {TARGET}"))]
    );
    buffers(&mut app, "relay", vec![server(4), dm(5, TARGET, "home")]);
    render(&ctx, &mut app, vec![]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/5"));
}

#[test]
fn stacked_and_thread_author_clicks_open_the_exact_member_profile() {
    use super::fixtures::matrix_thread;
    use crate::fork::matrix::threads::{root_key, OpenThread};

    let mut room = room_with_members(&[
        ("@river:alpha.org", "River (@river:alpha.org)", "River"),
        ("@river:beta.org", "River (@river:beta.org)", "River"),
    ]);
    room["local_variables"]["matrix_replacement_room_id"] = json!("");
    let id = "@river:alpha.org";
    let (ctx, mut app, _) = setup(room.clone());
    let mut root = matrix_line(1, "River", "River", Some(id), "Stacked message");
    root["tags"][1] = json!("matrix_id_$root:example.org");
    snapshot(&mut app, "relay", 1, vec![root]);

    let press_author = |app: &mut WeeChatApp, width, thread| {
        for _ in 0..3 {
            render_with_events(&ctx, app, width, vec![]);
        }
        let out = render_with_events(&ctx, app, width, vec![]);
        let body = if thread {
            "In the thread"
        } else {
            "Stacked message"
        };
        let body_x = text(&out, body).unwrap().pos.x;
        let avatar_offset = crate::fork::ui::avatars::small_edge(app)
            + ctx.global_style().spacing.item_spacing.x;
        let author = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(author)
                    if author.galley.job.text == "River ·alpha"
                        && (!thread || (author.pos.x - body_x - avatar_offset).abs() < 4.0) =>
                {
                    Some(author)
                }
                _ => None,
            })
            .unwrap();
        let pos = author.pos + author.galley.rect.center().to_vec2();
        render_with_events(&ctx, app, width, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            render_with_events(
                &ctx,
                app,
                width,
                vec![Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
        let card = app.fork.profile_card.take().unwrap_or_else(|| {
            panic!("clicked author opens profile (thread={thread}, pos={pos:?})")
        });
        assert_eq!(card.name, "River ·alpha");
        assert_eq!(card.target.as_deref(), Some(id));
        card
    };

    press_author(&mut app, 400.0, false);
    buffers(&mut app, "relay", vec![room, matrix_thread(6)]);
    snapshot(
        &mut app,
        "relay",
        6,
        vec![matrix_line(2, "River", "River", Some(id), "In the thread")],
    );
    app.fork.thread = Some(OpenThread::new(
        root_key(&app, SOURCE, "1").unwrap(),
        "#room".into(),
    ));
    let card = press_author(&mut app, 1200.0, true);
    act(&mut app, &ctx, &card, Action::Mention);
    assert_eq!(
        app.fork.thread.as_ref().unwrap().draft,
        "@River (@river:alpha.org) "
    );
    assert!(app.input_text.is_empty());
}
