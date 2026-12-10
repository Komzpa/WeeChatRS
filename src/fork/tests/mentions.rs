use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use egui::{Context, Event, Key, Modifiers, PointerButton};
use serde_json::{json, Value};

use crate::{
    fork::matrix::mentions::{matching_mentions, mention_query, Candidate},
    ui::app::WeeChatApp,
};

use super::{
    fixtures::{buffers, dispatch, irc_channel},
    identity::{render_with_events, room_with_members, text},
    ui::{irc_capture, Request},
};

fn matrix(name: &str, id: &str) -> Candidate {
    Candidate {
        name: name.into(),
        user_id: Some(id.into()),
        label: format!("@{name}"),
    }
}

#[test]
fn mention_query_starts_at_at_sign_and_keeps_unicode_cursor() {
    let query = mention_query("Привет @Ада suffix", 11).unwrap();
    assert_eq!(query.before_cursor, 13..20);
    assert_eq!(query.value, "Ада");
}

#[test]
fn mention_query_does_not_open_inside_an_email_address() {
    assert!(mention_query("mail@example.org", 16).is_none());
    assert!(mention_query("/query @example.org", 19).is_none());
}

#[test]
fn mention_matches_display_name_and_matrix_id() {
    let pool = [
        matrix("Ada Lovelace", "@ada:example.org"),
        matrix("Grace Hopper", "@amazing:example.org"),
    ];
    assert_eq!(matching_mentions(&pool, "ada"), [pool[0].clone()]);
    assert_eq!(matching_mentions(&pool, "amazing"), [pool[1].clone()]);
}

#[test]
fn empty_matrix_query_represents_federated_homeservers() {
    let mut pool = (0..20)
        .map(|i| matrix(&format!("A{i}"), &format!("@a{i}:home.example:8448")))
        .collect::<Vec<_>>();
    let other = matrix("Zoe", "@zoe:other.example:8448");
    pool.push(other.clone());
    let matched = matching_mentions(&pool, "");
    assert_eq!(matched.len(), 8);
    assert_eq!(matched[1], other);
}

#[test]
fn empty_irc_query_keeps_nicks_alphabetical() {
    let pool = [Candidate::irc("zelda"), Candidate::irc("ana")];
    assert_eq!(
        matching_mentions(&pool, ""),
        [pool[1].clone(), pool[0].clone()]
    );
}

type Requests = std::sync::Arc<std::sync::Mutex<Vec<Request>>>;

const MEMBERS: &[(&str, &str, &str)] = &[
    ("@ada:example.org", "Ada", "Ada"),
    ("@river:example.org", "River", "River"),
];

fn live_room_with_members(members: &[(&str, &str, &str)]) -> Value {
    let mut room = room_with_members(members);
    room["local_variables"]["matrix_replacement_room_id"] = json!("");
    room
}

fn setup(members: &[(&str, &str, &str)], selected: &str) -> (Context, WeeChatApp, Requests) {
    let ctx = Context::default();
    let (mut app, requests) = irc_capture(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
        ctx.clone(),
    )));
    app.update_check = false;
    app.available_fonts.clear();
    app.show_nicklist = false;
    buffers(
        &mut app,
        "relay",
        vec![irc_channel(7), live_room_with_members(members)],
    );
    app.select_buffer(selected.into());
    frame(&ctx, &mut app, vec![]);
    frame(&ctx, &mut app, vec![]);
    requests.lock().unwrap().clear();
    (ctx, app, requests)
}

fn editor_id(app: &WeeChatApp) -> egui::Id {
    crate::fork::ui::composer::input_id(app, crate::ui::input::input_id())
}

fn frame(ctx: &Context, app: &mut WeeChatApp, events: Vec<Event>) -> egui::FullOutput {
    render_with_events(ctx, app, 1100.0, events)
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn send_payload(requests: &Requests) -> Value {
    let requests = requests.lock().unwrap();
    let [Request::Send(id, command)] = requests.as_slice() else {
        panic!("expected one send, got {requests:?}")
    };
    assert_eq!(id, "1");
    let encoded = command
        .strip_prefix("/matrix-send ")
        .unwrap_or_else(|| panic!("plain send {command:?}"));
    assert!(!encoded.contains('='));
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded).unwrap()).unwrap()
}

#[test]
fn semantic_mention_payload_keeps_labels_for_matrix_html() {
    let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
    frame(&ctx, &mut app, vec![Event::Text("Salut @Ad".into())]);
    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    assert_eq!(app.input_text, "Salut @Ada ");
    frame(&ctx, &mut app, vec![Event::Text("👋".into())]);
    // Insert a multibyte grapheme before the range through the editor.
    frame(&ctx, &mut app, vec![key(Key::Home)]);
    frame(&ctx, &mut app, vec![Event::Text("☕ ".into())]);
    frame(&ctx, &mut app, vec![key(Key::Enter)]);
    let body = "☕ Salut @Ada 👋";
    assert_eq!(
        send_payload(&requests),
        json!({
            "body": body, "mentions": [{"label": "@Ada", "user_id": "@ada:example.org"}],
            "user_ids": ["@ada:example.org"],
        })
    );
    assert_eq!(app.command_history.back().unwrap(), body);
    assert!(app.input_text.is_empty());
}

#[test]
fn joining_a_multiline_paste_keeps_the_accepted_matrix_mention() {
    let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
    frame(&ctx, &mut app, vec![Event::Text("@Ad".into())]);
    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    frame(&ctx, &mut app, vec![Event::Paste("first line\nsecond line".into())]);
    let output = frame(&ctx, &mut app, vec![]);
    let button = text(&output, "Paste as one line").expect("paste dialog");
    let pos = button.pos + button.galley.rect.center().to_vec2();
    click(&ctx, &mut app, pos, PointerButton::Primary);
    assert_eq!(app.input_text, "@Ada first line second line");
    frame(&ctx, &mut app, vec![]);
    app.send_current_message();
    assert_eq!(send_payload(&requests)["user_ids"], json!(["@ada:example.org"]));
}

#[test]
fn selected_relay_number_rekey_parks_the_old_accounts_text_reply_and_mentions() {
    use crate::fork::{matrix::replies::ReplyTarget, ui::{composer, row}};
    use super::fixtures::{line, snapshot};

    let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
    let account_a = live_room_with_members(MEMBERS);
    let mut account_b = account_a.clone();
    account_b["local_variables"]["server"] = json!("other-account");
    snapshot(&mut app, "relay", 1, vec![line(9, "Original", json!(["matrix_id_$original"]))]);
    let original = app.buffer_by_id("relay/1").unwrap().messages[0].clone();
    frame(&ctx, &mut app, vec![Event::Text("@Ad".into())]);
    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    row::capture_menu(&mut app, Some("relay/1"), &original);
    app.fork.reply = ReplyTarget::from_row(&app, app.fork.row_menu.as_ref().unwrap());
    assert!(app.fork.reply.is_some());
    assert!(composer::semantic_message(&app.fork, "relay/1", &app.input_text).is_some());

    buffers(&mut app, "relay", vec![account_b, irc_channel(7)]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/1"));
    assert!(app.input_text.is_empty());
    assert!(app.fork.reply.is_none());
    requests.lock().unwrap().clear();
    app.input_text = "Other account's draft".into();
    app.send_current_message();
    assert_eq!(*requests.lock().unwrap(), [Request::Send("1".into(), "Other account's draft".into())]);

    buffers(&mut app, "relay", vec![account_a, irc_channel(7)]);
    assert_eq!(app.input_text, "@Ada ");
    assert_eq!(app.fork.reply.as_ref().unwrap().preview, "Original");
    assert!(composer::semantic_message(&app.fork, "relay/1", &app.input_text).is_some());
}

#[test]
fn semantic_mentions_require_the_complete_accepted_label() {
    for (edit, expected) in [
        (
            vec![key(Key::ArrowLeft), Event::Text("m".into())],
            "Hello @Adam ",
        ),
        (vec![Event::Text("@Ada".into())], "Hello @Ada @Ada"),
        (
            vec![
                key(Key::ArrowLeft),
                key(Key::Backspace),
                Event::Text("a".into()),
            ],
            "Hello @Ada ",
        ),
    ] {
        let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
        frame(&ctx, &mut app, vec![Event::Text("Hello @Ad".into())]);
        frame(&ctx, &mut app, vec![key(Key::Tab)]);
        assert_eq!(app.input_text, "Hello @Ada ");
        for event in edit {
            if matches!(
                event,
                Event::Key {
                    key: Key::ArrowLeft,
                    ..
                }
            ) {
                crate::ui::input::set_cursor(&ctx, editor_id(&app), 10);
            } else {
                frame(&ctx, &mut app, vec![event]);
            }
        }
        assert_eq!(app.input_text, expected);
        app.send_current_message();
        assert_eq!(
            *requests.lock().unwrap(),
            [Request::Send("1".into(), expected.into())]
        );
    }
}

#[test]
fn duplicate_matrix_names_get_distinct_click_and_keyboard_labels() {
    let members = [
        ("@ana:example.org", "Alex (@ana:example.org)", "Alex"),
        ("@bob:example.org", "Alex (@bob:example.org)", "Alex"),
    ];
    let (ctx, mut app, requests) = setup(&members, "relay/1");
    frame(&ctx, &mut app, vec![Event::Text("@Ale".into())]);
    let output = frame(&ctx, &mut app, vec![]);
    let shape = text(&output, "Alex   @bob:example.org").unwrap();
    let pos = shape.pos + shape.galley.rect.center().to_vec2();
    let click = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    frame(&ctx, &mut app, vec![Event::PointerMoved(pos), click(true)]);
    frame(&ctx, &mut app, vec![click(false)]);
    assert_eq!(app.input_text, "@Alex (@bob:example.org) ");
    frame(&ctx, &mut app, vec![Event::Text("@Ale".into())]);
    frame(&ctx, &mut app, vec![key(Key::ArrowDown)]);
    frame(&ctx, &mut app, vec![key(Key::ArrowUp)]);
    frame(&ctx, &mut app, vec![key(Key::Enter)]);
    assert_eq!(
        app.input_text,
        "@Alex (@bob:example.org) @Alex (@ana:example.org) "
    );
    frame(&ctx, &mut app, vec![key(Key::Enter)]);
    assert_eq!(
        send_payload(&requests)["mentions"],
        json!([
            {"label": "@Alex (@bob:example.org)", "user_id": "@bob:example.org"},
            {"label": "@Alex (@ana:example.org)", "user_id": "@ana:example.org"},
        ])
    );
}

#[test]
fn irc_relay_picker_sends_plain_text_and_closed_picker_yields_to_upstream() {
    let (ctx, mut app, requests) = setup(MEMBERS, "relay/7");
    dispatch(
        &mut app,
        "relay",
        json!({
            "request_id": "_nicks:7", "code": 200, "body": {
                "id": 0, "parent_group_id": -1, "visible": false, "groups": [],
                "nicks": [{"id": 12, "parent_group_id": 0, "name": "Ada",
                           "prefix": "@", "color": "", "visible": true}]
            }
        }),
    );
    frame(&ctx, &mut app, vec![Event::Text("hey @Ad".into())]);
    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    assert_eq!(app.input_text, "hey @Ada ");
    frame(&ctx, &mut app, vec![key(Key::Enter)]);
    frame(&ctx, &mut app, vec![key(Key::ArrowUp)]);
    assert_eq!(app.input_text, "hey @Ada ");
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send("7".into(), "hey @Ada ".into())]
    );
    let (ctx, mut app, requests) = setup(MEMBERS, "relay/7");
    frame(&ctx, &mut app, vec![Event::Text("/jo".into())]);
    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Complete("7".into(), "/jo".into(), 3)]
    );
}

#[test]
fn switching_rooms_parks_accepted_mentions_and_undo_with_their_draft() {
    let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
    let mut other = live_room_with_members(&[("@other:example.org", "Ada", "Ada")]);
    other["id"] = json!(2.0);
    other["number"] = json!(2);
    other["name"] = json!("matrix.home.other");
    other["local_variables"]["room_id"] = json!("!other:example.org");
    buffers(&mut app, "relay", vec![live_room_with_members(MEMBERS), other]);
    frame(&ctx, &mut app, vec![Event::Text("Hello @Ad".into())]);
    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    frame(&ctx, &mut app, vec![Event::Text("and @Ri".into())]);
    let shown = frame(&ctx, &mut app, vec![]);
    assert!(text(&shown, "River   @river:example.org").is_some());
    let first_id = editor_id(&app);

    app.select_buffer("relay/2".into());
    assert_ne!(editor_id(&app), first_id);
    let output = frame(&ctx, &mut app, vec![]);
    assert!(text(&output, "River   @river:example.org").is_none());
    assert!(app.input_text.is_empty());
    let mut undo = key(Key::Z);
    if let Event::Key { modifiers, .. } = &mut undo {
        *modifiers = Modifiers::COMMAND;
    }
    frame(&ctx, &mut app, vec![undo]);
    assert!(app.input_text.is_empty());
    frame(&ctx, &mut app, vec![Event::Text("Draft for B".into())]);

    app.select_buffer("relay/1".into());
    assert_eq!(editor_id(&app), first_id);
    assert_eq!(app.input_text, "Hello @Ada and @Ri");
    requests.lock().unwrap().clear();
    app.send_current_message();
    let payload = send_payload(&requests);
    assert_eq!(payload["body"], "Hello @Ada and @Ri");
    assert_eq!(payload["user_ids"], json!(["@ada:example.org"]));

    app.select_buffer("relay/2".into());
    assert_eq!(app.input_text, "Draft for B");
}

#[test]
fn escape_dismisses_picker_without_blurring_and_up_recalls_display_text() {
    let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
    frame(&ctx, &mut app, vec![Event::Text("@Ad".into())]);
    let shown = frame(&ctx, &mut app, vec![]);
    assert!(text(&shown, "Ada   @ada:example.org").is_some());
    let dismissed = frame(&ctx, &mut app, vec![key(Key::Escape)]);
    assert!(text(&dismissed, "Ada   @ada:example.org").is_none());
    assert!(ctx.memory(|memory| memory.has_focus(editor_id(&app))));
    frame(&ctx, &mut app, vec![Event::Text("a".into())]);
    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    frame(&ctx, &mut app, vec![key(Key::Enter)]);
    assert_eq!(send_payload(&requests)["body"], "@Ada ");
    frame(&ctx, &mut app, vec![key(Key::ArrowUp)]);
    assert_eq!(app.input_text, "@Ada ");
}

#[test]
fn keyboard_selection_keeps_its_identity_through_reorder_and_cancels_on_removal() {
    for missing in [false, true] {
        let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
        frame(&ctx, &mut app, vec![Event::Text("@".into())]);
        frame(&ctx, &mut app, vec![key(Key::ArrowDown)]);
        let mut updated = vec![MEMBERS[0]];
        if !missing {
            updated.push((MEMBERS[1].0, "Aaron", "Aaron"));
        }
        buffers(
            &mut app,
            "relay",
            vec![live_room_with_members(&updated), irc_channel(7)],
        );
        frame(&ctx, &mut app, vec![key(Key::Enter)]);
        if missing {
            assert_eq!(app.input_text, "@");
            assert!(requests.lock().unwrap().is_empty());
        } else {
            assert_eq!(app.input_text, "@Aaron ");
            frame(&ctx, &mut app, vec![key(Key::Enter)]);
            assert_eq!(send_payload(&requests)["user_ids"], json!([MEMBERS[1].0]));
        }
    }
}

#[test]
fn mouse_release_cannot_accept_the_candidate_that_replaced_the_pressed_row() {
    let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
    frame(&ctx, &mut app, vec![Event::Text("@".into())]);
    let output = frame(&ctx, &mut app, vec![]);
    let shape = text(&output, "Ada   @ada:example.org").unwrap();
    let pos = shape.pos + shape.galley.rect.center().to_vec2();
    let mouse = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    frame(&ctx, &mut app, vec![Event::PointerMoved(pos), mouse(true)]);
    buffers(
        &mut app,
        "relay",
        vec![live_room_with_members(&MEMBERS[1..]), irc_channel(7)],
    );
    frame(&ctx, &mut app, vec![]);
    frame(&ctx, &mut app, vec![mouse(false)]);
    assert_eq!(app.input_text, "@");
    assert!(requests.lock().unwrap().is_empty());
}

#[test]
fn mention_replacement_preserves_period_and_remaining_text() {
    let (ctx, mut app, _) = setup(MEMBERS, "relay/1");
    frame(&ctx, &mut app, vec![Event::Text("Hello @Ad. After".into())]);
    crate::ui::input::set_cursor(&ctx, editor_id(&app), 9);
    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    assert_eq!(app.input_text, "Hello @Ada. After");
}

#[test]
fn undo_restores_accepted_ranges_and_a_departed_member_sends_as_plain_text() {
    for leaves in [false, true] {
        let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
        frame(&ctx, &mut app, vec![Event::Text("Hello @Ad".into())]);
        frame(&ctx, &mut app, vec![key(Key::Tab)]);
        frame(&ctx, &mut app, vec![Event::Text("welcome".into())]);
        let undo = Event::Key {
            key: Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        };
        frame(&ctx, &mut app, vec![undo]);
        assert_eq!(app.input_text, "Hello @Ada ");
        if leaves {
            buffers(
                &mut app,
                "relay",
                vec![live_room_with_members(&MEMBERS[1..]), irc_channel(7)],
            );
        }
        app.send_current_message();
        if leaves {
            assert_eq!(
                *requests.lock().unwrap(),
                [Request::Send("1".into(), "Hello @Ada ".into())]
            );
        } else {
            assert_eq!(send_payload(&requests)["user_ids"], json!([MEMBERS[0].0]));
        }
    }
}

#[test]
fn multiline_semantic_send_is_one_encoded_request_and_keeps_display_history() {
    use crate::fork::matrix::mentions::{scope, DraftText};
    use egui::{text::CharIndex, TextBuffer};
    let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
    frame(&ctx, &mut app, vec![Event::Text("@Ad".into())]);
    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    let scope = scope(&app.fork.matrix, Some("relay/1"));
    let cursor = CharIndex(app.input_text.chars().count());
    DraftText::new(&mut app.input_text, &mut app.fork.mention_draft, scope)
        .insert_text("first line\nsecond line", cursor);
    app.send_current_message();
    assert_eq!(
        send_payload(&requests)["body"],
        "@Ada first line\nsecond line"
    );
    assert_eq!(
        app.command_history.back().unwrap(),
        "@Ada first line\nsecond line"
    );
}

#[test]
fn oversized_semantic_request_keeps_the_draft_and_accepted_range() {
    use crate::fork::matrix::mentions::{scope, DraftText};
    use egui::{text::CharIndex, TextBuffer};
    let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
    frame(&ctx, &mut app, vec![Event::Text("@Ad".into())]);
    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    let scope = scope(&app.fork.matrix, Some("relay/1"));
    let cursor = CharIndex(app.input_text.chars().count());
    let text = "x".repeat(6 * 1024 * 1024 - 16);
    DraftText::new(
        &mut app.input_text,
        &mut app.fork.mention_draft,
        scope.clone(),
    )
    .insert_text(&text, cursor);
    app.send_current_message();
    assert!(requests.lock().unwrap().is_empty());
    assert!(app.paste_error.as_deref().unwrap().contains("8 MiB"));
    assert_eq!(app.input_text.len(), cursor.0 + text.len());
    assert!(app.command_history.is_empty());
    DraftText::new(&mut app.input_text, &mut app.fork.mention_draft, scope)
        .delete_char_range(cursor..CharIndex(cursor.0 + text.len()));
    app.send_current_message();
    assert_eq!(send_payload(&requests)["user_ids"], json!([MEMBERS[0].0]));
}

fn install_reply_target(app: &mut WeeChatApp) {
    use crate::fork::{matrix::replies::ReplyTarget, ui::row::MenuTarget};
    let row = MenuTarget {
        buffer_id: "relay/1".into(),
        line_id: "50".into(),
        event: app.fork.matrix.event_key("relay/1", "50"),
    };
    app.fork.reply = Some(ReplyTarget::from_row(app, &row).expect("reply target"));
}

fn add_root(app: &mut WeeChatApp) {
    let mut root =
        super::identity::matrix_line(50, "River", "River", Some(MEMBERS[1].0), "Earlier message");
    root["tags"][1] = json!("matrix_id_$root:example.org");
    super::fixtures::snapshot(app, "relay", 1, vec![root]);
}

#[test]
fn reply_wins_over_mentions_in_either_action_order() {
    for reply_first in [false, true] {
        let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
        add_root(&mut app);
        if reply_first {
            install_reply_target(&mut app);
        }
        frame(&ctx, &mut app, vec![Event::Text("Hi @Ad".into())]);
        frame(&ctx, &mut app, vec![key(Key::Enter)]);
        assert!(requests.lock().unwrap().is_empty());
        assert_eq!(app.input_text, "Hi @Ada ");
        if !reply_first {
            install_reply_target(&mut app);
        }
        app.select_buffer("relay/7".into());
        assert!(app.input_text.is_empty());
        assert!(app.fork.reply.is_none());
        app.select_buffer("relay/1".into());
        assert_eq!(app.input_text, "Hi @Ada ");
        assert!(app.fork.reply.is_some());
        requests.lock().unwrap().clear();
        frame(&ctx, &mut app, vec![]);
        frame(&ctx, &mut app, vec![key(Key::Enter)]);
        assert_eq!(
            *requests.lock().unwrap(),
            [Request::Send(
                "1".into(),
                "/reply $root:example.org Hi @Ada ".into()
            )]
        );
        assert!(app.input_text.is_empty());
        assert_eq!(app.command_history.back().unwrap(), "Hi @Ada ");
    }
}

#[test]
fn command_and_mention_pickers_own_separate_drafts() {
    let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
    frame(&ctx, &mut app, vec![Event::Text("/join @Ad".into())]);
    let output = frame(&ctx, &mut app, vec![key(Key::Tab)]);
    assert!(text(&output, "Ada   @ada:example.org").is_none());
    assert_eq!(app.input_text, "/join @Ad");
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Complete("1".into(), "/join @Ad".into(), 9)]
    );
    let tag = app
        .remote_completion
        .as_ref()
        .unwrap()
        .key
        .rsplit_once('|')
        .unwrap()
        .1
        .to_owned();
    dispatch(
        &mut app,
        "relay",
        json!({
            "request_id": format!("_completion:{tag}"), "code": 200, "body": {
                "context": "command_arg", "position_replace": 6,
                "base_word": "@Ad", "add_space": true, "list": ["@Address", "@Admin"]
            }
        }),
    );
    frame(&ctx, &mut app, vec![]);
    let output = frame(&ctx, &mut app, vec![]);
    assert!(text(&output, "@Address").is_some());
    assert!(text(&output, "Ada   @ada:example.org").is_none());

    app.input_text = "@Ad".into();
    crate::ui::input::set_cursor(&ctx, editor_id(&app), 3);
    frame(&ctx, &mut app, vec![]);
    let output = frame(&ctx, &mut app, vec![]);
    assert!(text(&output, "@Address").is_none());
    assert!(text(&output, "Ada   @ada:example.org").is_some());
    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    assert_eq!(app.input_text, "@Ada ");
    assert_eq!(requests.lock().unwrap().len(), 1);
}

fn click(
    ctx: &Context,
    app: &mut WeeChatApp,
    pos: egui::Pos2,
    button: PointerButton,
) -> egui::FullOutput {
    frame(ctx, app, vec![Event::PointerMoved(pos)]);
    frame(
        ctx,
        app,
        vec![Event::PointerButton {
            pos,
            button,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
    );
    frame(
        ctx,
        app,
        vec![Event::PointerButton {
            pos,
            button,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
    )
}

#[test]
fn room_edit_menu_cut_and_identical_paste_invalidate_only_the_touched_range() {
    use egui::{
        text::{CCursor, CCursorRange},
        text_edit::TextEditState,
        ViewportCommand,
    };

    for action in ["Paste", "Cut"] {
        let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
        frame(&ctx, &mut app, vec![Event::Text("@Ad".into())]);
        frame(&ctx, &mut app, vec![key(Key::Tab)]);
        frame(&ctx, &mut app, vec![Event::Text("and @Riv".into())]);
        frame(&ctx, &mut app, vec![key(Key::Tab)]);
        assert_eq!(app.input_text, "@Ada and @River ");
        let id = editor_id(&app);
        let mut state = TextEditState::load(&ctx, id).unwrap();
        state
            .cursor
            .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(4))));
        state.store(&ctx, id);
        let output = frame(&ctx, &mut app, vec![]);
        let field = text(&output, "@Ada and @River ").unwrap();
        let pos = field.pos + egui::vec2(10.0, field.galley.size().y / 2.0);
        click(&ctx, &mut app, pos, PointerButton::Secondary);
        let output = frame(&ctx, &mut app, vec![]);
        let menu = text(&output, action).unwrap();
        let selected = click(
            &ctx,
            &mut app,
            menu.pos + menu.galley.size() / 2.0,
            PointerButton::Primary,
        );
        if action == "Paste" {
            assert!(selected.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&ViewportCommand::RequestPaste));
            frame(&ctx, &mut app, vec![Event::Paste("@Ada".into())]);
            assert_eq!(app.input_text, "@Ada and @River ");
        } else {
            frame(&ctx, &mut app, vec![]);
            assert_eq!(app.input_text, " and @River ");
        }
        app.send_current_message();
        assert_eq!(send_payload(&requests)["user_ids"], json!([MEMBERS[1].0]));
    }
}

#[test]
fn room_edit_menu_undo_and_redo_restore_accepted_mention_ranges() {
    use egui::{
        text::{CCursor, CCursorRange},
        text_edit::TextEditState,
    };

    fn choose(ctx: &Context, app: &mut WeeChatApp, label: &str) {
        let draft = app.input_text.clone();
        let output = frame(ctx, app, vec![]);
        let field = text(&output, &draft).unwrap();
        let pos = field.pos + egui::vec2(10.0, field.galley.size().y / 2.0);
        click(ctx, app, pos, PointerButton::Secondary);
        let output = frame(ctx, app, vec![]);
        let menu = text(&output, label).unwrap();
        click(ctx, app, menu.pos + menu.galley.size() / 2.0, PointerButton::Primary);
        frame(ctx, app, vec![]);
    }

    for redo in [false, true] {
        let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
        frame(&ctx, &mut app, vec![Event::Text("@Ad".into())]);
        frame(&ctx, &mut app, vec![key(Key::Tab)]);
        frame(&ctx, &mut app, vec![Event::Text("and @Riv".into())]);
        frame(&ctx, &mut app, vec![key(Key::Tab)]);
        let id = editor_id(&app);
        let mut state = TextEditState::load(&ctx, id).unwrap();
        state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(4))));
        state.store(&ctx, id);

        choose(&ctx, &mut app, "Cut");
        assert_eq!(app.input_text, " and @River ");
        choose(&ctx, &mut app, "Undo");
        assert_eq!(app.input_text, "@Ada and @River ");
        let expected = if redo {
            choose(&ctx, &mut app, "Redo");
            assert_eq!(app.input_text, " and @River ");
            json!([MEMBERS[1].0])
        } else {
            json!([MEMBERS[0].0, MEMBERS[1].0])
        };
        app.send_current_message();
        assert_eq!(send_payload(&requests)["user_ids"], expected);
    }
}

#[test]
fn thread_picker_uses_its_parent_account_and_sends_plain_labels_to_the_thread() {
    use super::fixtures::matrix_thread;
    use crate::fork::matrix::threads::{root_key, OpenThread};

    let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
    let mut other = live_room_with_members(&[("@wrong:example.org", "Adam", "Adam")]);
    other["id"] = json!(9);
    other["name"] = json!("matrix.other.room");
    other["local_variables"]["server"] = json!("other");
    buffers(
        &mut app,
        "relay",
        vec![live_room_with_members(MEMBERS), matrix_thread(6), other],
    );
    add_root(&mut app);
    app.fork.thread = Some(OpenThread::new(
        root_key(&app, "relay/1", "50").unwrap(),
        "#room".into(),
    ));
    frame(&ctx, &mut app, vec![]);
    let id = app.fork.thread.as_ref().unwrap().composer_id.unwrap();
    ctx.memory_mut(|memory| memory.request_focus(id));
    frame(&ctx, &mut app, vec![Event::Text("Hi @Ad".into())]);
    let output = frame(&ctx, &mut app, vec![]);
    assert_eq!(app.fork.thread.as_ref().unwrap().draft, "Hi @Ad");
    assert!(text(&output, "Ada   @ada:example.org").is_some());
    assert!(text(&output, "Adam   @wrong:example.org").is_none());

    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    assert_eq!(app.fork.thread.as_ref().unwrap().draft, "Hi @Ada ");
    assert!(requests.lock().unwrap().is_empty());
    frame(&ctx, &mut app, vec![key(Key::Enter)]);
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send("6".into(), "Hi @Ada ".into())]
    );
    assert!(app.input_text.is_empty());
    assert!(app.fork.thread.as_ref().unwrap().draft.is_empty());
}

#[test]
fn semantic_room_send_keeps_draft_when_the_relay_generation_changes() {
    use crate::fork::matrix::upload::InputError;
    use std::sync::atomic::Ordering;
    let ctx = Context::default();
    let (mut app, batches, session) = super::ui::capture_matrix_batches(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    let mut other = live_room_with_members(MEMBERS);
    other["id"] = json!(2.0);
    other["number"] = json!(2);
    other["name"] = json!("matrix.home.other");
    other["local_variables"]["room_id"] = json!("!other:example.org");
    buffers(&mut app, "relay", vec![live_room_with_members(MEMBERS), other]);
    app.select_buffer("relay/1".into());
    frame(&ctx, &mut app, vec![]);
    frame(&ctx, &mut app, vec![Event::Text("Hi @Ad".into())]);
    frame(&ctx, &mut app, vec![key(Key::Tab)]);

    session.store(2, Ordering::Relaxed);
    app.send_current_message();
    assert!(batches.lock().unwrap().is_empty());
    assert_eq!(app.input_text, "Hi @Ada ");
    assert!(app.command_history.is_empty());

    app.handle_event(
        "relay",
        crate::relay::backend::BackendEvent::_WeeChatSocket(2),
    );
    app.send_current_message();
    let batch = batches
        .lock()
        .unwrap()
        .pop()
        .expect("generation-bound input batch");
    assert_eq!(batch.buffer_id, 1);
    assert!(batch.commands[0].starts_with("/matrix-send "));
    assert_eq!(app.input_text, "Hi @Ada ");
    batch.sent.send(Err(InputError::Stale)).unwrap();
    frame(&ctx, &mut app, vec![]);
    assert_eq!(app.input_text, "Hi @Ada ");
    assert!(app.command_history.is_empty());
    app.send_current_message();
    let retry = batches
        .lock()
        .unwrap()
        .pop()
        .expect("retry kept the accepted range");
    assert_eq!(retry.commands, batch.commands);
    app.select_buffer("relay/2".into());
    app.input_text = "Hi @Ada ".into();
    let request_id = retry.ack.as_ref().unwrap().id.clone();
    retry.sent.send(Ok(())).unwrap();
    dispatch(&mut app, "relay", json!({"request_id": request_id, "code": 200}));
    frame(&ctx, &mut app, vec![]);
    assert_eq!(app.input_text, "Hi @Ada ");
    app.select_buffer("relay/1".into());
    assert!(app.input_text.is_empty());
    assert_eq!(app.command_history.back().unwrap(), "Hi @Ada ");
}

#[test]
fn room_reuses_mention_work_until_query_or_roster_changes() {
    assert_mention_work_is_cached(false);
}

#[test]
fn thread_reuses_mention_work_until_query_or_parent_roster_changes() {
    assert_mention_work_is_cached(true);
}

fn assert_mention_work_is_cached(in_thread: bool) {
    use crate::fork::matrix::{keys::ThreadKey, mentions::take_picker_work, threads::OpenThread};
    use super::fixtures::{matrix_thread, matrix_room};

    let people: Vec<_> = (0..5_000)
        .map(|i| (format!("@member{i:04}:example.org"), format!("Member{i:04}")))
        .collect();
    let members: Vec<_> = people.iter()
        .map(|(id, name)| (id.as_str(), name.as_str(), name.as_str()))
        .collect();
    let (ctx, mut app, _) = setup(&members, "relay/1");
    app.emoji_rendering = false;
    app.show_buffers = false;
    let room = live_room_with_members(&members);
    let listed = |room| {
        let mut listed = vec![room, matrix_thread(2), irc_channel(7)];
        listed.extend((10..307).map(|id| {
            let mut extra = matrix_room(id);
            extra["local_variables"]["room_id"] = json!(format!("!room{id}:example.org"));
            extra
        }));
        listed
    };
    buffers(&mut app, "relay", listed(room));
    let editor = if in_thread {
        let room = app.fork.matrix.room_identity("relay/1").unwrap();
        app.fork.thread = Some(OpenThread::new(ThreadKey { conn: room.conn, account: room.account, own_mxid: room.own_mxid, room_id: room.room_id, thread_root: "$root:example.org".into() }, "#room".into()));
        frame(&ctx, &mut app, vec![]);
        app.fork.thread.as_ref().unwrap().composer_id.unwrap()
    } else {
        editor_id(&app)
    };
    ctx.memory_mut(|memory| memory.request_focus(editor));
    take_picker_work();
    frame(&ctx, &mut app, vec![Event::Text("@Member049".into())]);
    assert_eq!(take_picker_work(), (1, 1), "initial query, thread={in_thread}");
    for _ in 0..100 {
        frame(&ctx, &mut app, vec![]);
    }
    assert_eq!(take_picker_work(), (0, 0), "steady frames, thread={in_thread}");

    let output = frame(&ctx, &mut app, vec![Event::Text("9".into())]);
    assert!(text(&output, "Member0499   @member0499:example.org").is_some());
    assert_eq!(take_picker_work(), (0, 1), "query change, thread={in_thread}");

    let mut changed = members.clone();
    changed[499].1 = "Member0499 renamed";
    changed[499].2 = "Member0499 renamed";
    buffers(&mut app, "relay", listed(live_room_with_members(&changed)));
    let output = frame(&ctx, &mut app, vec![]);
    assert!(text(&output, "Member0499 renamed   @member0499:example.org").is_some());
    assert_eq!(take_picker_work(), (1, 1), "roster change, thread={in_thread}");
    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    let draft = if in_thread { &app.fork.thread.as_ref().unwrap().draft } else { &app.input_text };
    assert_eq!(draft, "@Member0499 renamed ");
}

#[test]
fn reused_mention_choices_keep_their_ids_through_roster_refresh_paste_and_undo() {
    use crate::fork::matrix::mentions::take_picker_work;

    let (ctx, mut app, requests) = setup(MEMBERS, "relay/1");
    frame(&ctx, &mut app, vec![Event::Text("@Ad".into())]);
    take_picker_work();
    frame(&ctx, &mut app, vec![]);
    assert_eq!(take_picker_work(), (0, 0));
    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    frame(&ctx, &mut app, vec![Event::Text("and @Riv".into())]);

    let mut renamed = MEMBERS.to_vec();
    renamed[1].1 = "River Updated";
    renamed[1].2 = "River Updated";
    buffers(
        &mut app,
        "relay",
        vec![live_room_with_members(&renamed), irc_channel(7)],
    );
    let output = frame(&ctx, &mut app, vec![]);
    assert!(text(&output, "River Updated   @river:example.org").is_some());
    frame(&ctx, &mut app, vec![key(Key::Tab)]);
    let with_mentions = app.input_text.clone();

    frame(
        &ctx,
        &mut app,
        vec![Event::Paste("first line\nsecond line".into())],
    );
    let output = frame(&ctx, &mut app, vec![]);
    let button = text(&output, "Paste as one line").unwrap();
    click(
        &ctx,
        &mut app,
        button.pos + button.galley.rect.center().to_vec2(),
        PointerButton::Primary,
    );
    let joined = format!("{with_mentions}first line second line");
    assert_eq!(app.input_text, joined);

    let shortcut = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    };
    frame(&ctx, &mut app, vec![]);
    frame(&ctx, &mut app, vec![shortcut(Key::Z)]);
    assert_eq!(app.input_text, with_mentions);
    frame(&ctx, &mut app, vec![shortcut(Key::Y)]);
    assert_eq!(app.input_text, joined);
    app.send_current_message();
    assert_eq!(
        send_payload(&requests)["user_ids"],
        json!([MEMBERS[0].0, MEMBERS[1].0])
    );
}
