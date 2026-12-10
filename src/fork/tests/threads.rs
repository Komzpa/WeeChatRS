use serde_json::{json, Value};

use crate::fork::matrix::threads::{self, OpenThread};
use crate::relay::models::BufferActivity;
use crate::ui::app::{group_key, WeeChatApp};

use super::fixtures::*;
use super::ui::{
    capture_relay_details, irc_capture, load, MemoryStorage, Request, SETTINGS_FIELDS,
};

const ROOM: &str = "relay/5";
const THREAD: &str = "relay/6";
const ROOT: &str = "$root:example.org";

fn thread_line(id: i64, event: &str, text: &str) -> Value {
    matrix_backlog_line(
        id,
        text,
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

fn receive(app: &mut WeeChatApp) {
    app.sync_read_weechat = false;
    app.follow_weechat = false;
    buffers(
        app,
        "relay",
        vec![live_matrix_room(5), matrix_thread(6), irc_channel(7)],
    );
    app.select_buffer(ROOM.into());
    snapshot(
        app,
        "relay",
        5,
        vec![
            thread_line(1, ROOT, "Parent message"),
            thread_line(2, ROOT, "Root continuation"),
        ],
    );
}

fn open_thread(app: &WeeChatApp) -> OpenThread {
    OpenThread::new(threads::root_key(app, ROOM, "1").unwrap(), "#room".into())
}

#[test]
fn matrix_thread_requires_exact_room_and_root_localvars() {
    let mut app = app();
    receive(&mut app);
    let thread = open_thread(&app);
    let mut advertised = matrix_thread(6);
    advertised["id"] = json!(6.0);
    assert!(advertised["local_variables"].get("type").is_none());
    buffers(
        &mut app,
        "relay",
        vec![live_matrix_room(5), advertised.clone()],
    );
    assert_eq!(threads::resolve(&app, thread.key()).unwrap().id, THREAD);

    advertised["local_variables"]["thread_root"] = json!("$");
    buffers(
        &mut app,
        "relay",
        vec![live_matrix_room(5), advertised.clone()],
    );
    assert!(threads::resolve(&app, thread.key()).is_none());

    advertised["local_variables"]["thread_root"] = json!(ROOT);
    advertised["local_variables"]
        .as_object_mut()
        .unwrap()
        .remove("room_id");
    buffers(&mut app, "relay", vec![live_matrix_room(5), advertised]);
    assert!(threads::resolve(&app, thread.key()).is_none());
}

#[test]
fn open_thread_remaps_after_backend_recreates_buffer_ids() {
    let (mut app, requests) = irc_capture(app());
    receive(&mut app);
    requests.lock().unwrap().clear();
    let mut thread = open_thread(&app);
    thread.draft = " answer in thread ".into();

    let mut reused = matrix_thread(6);
    reused["local_variables"]["thread_root"] = json!("$other");
    buffers(&mut app, "relay", vec![live_matrix_room(5), reused.clone()]);
    assert!(!thread.available(&app));
    thread.send(&app);
    assert!(requests.lock().unwrap().is_empty());
    assert_eq!(thread.draft, " answer in thread ");

    app.handle_event("relay", crate::relay::backend::BackendEvent::Connected);
    app.handle_event(
        "relay",
        crate::relay::backend::BackendEvent::_WeeChatSocket(1),
    );
    buffers(
        &mut app,
        "relay",
        vec![live_matrix_room(9), reused, matrix_thread(8)],
    );
    app.select_buffer("relay/9".into());
    snapshot(
        &mut app,
        "relay",
        8,
        vec![thread_line(44, "$resumed", "Resumed transcript")],
    );
    thread.refresh(&mut app);
    assert_eq!(thread.transcript.lines[0].id, "44");
    assert_eq!(threads::resolve(&app, thread.key()).unwrap().id, "relay/8");
    thread.send(&app);
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send("8".into(), " answer in thread ".into())]
    );
    assert!(thread.draft.is_empty());
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/9"));
}

#[test]
fn parent_and_same_thread_on_another_connection_or_account_are_unavailable() {
    let (mut app, requests) = irc_capture(app());
    receive(&mut app);
    requests.lock().unwrap().clear();
    let mut thread = open_thread(&app);
    thread.draft = "stay here".into();
    buffers(&mut app, "relay", vec![live_matrix_room(5)]);
    assert!(threads::resolve(&app, thread.key()).is_none());
    thread.send(&app);

    buffers(
        &mut app,
        "other",
        vec![live_matrix_room(5), matrix_thread(6)],
    );
    assert!(threads::resolve(&app, thread.key()).is_none());

    let mut other_account = matrix_thread(6);
    other_account["local_variables"]["server"] = json!("different-account");
    buffers(&mut app, "relay", vec![live_matrix_room(5), other_account]);
    assert!(threads::resolve(&app, thread.key()).is_none());
    thread.send(&app);
    assert!(requests.lock().unwrap().is_empty());
    assert_eq!(thread.draft, "stay here");

    buffers(
        &mut app,
        "relay",
        vec![live_matrix_room(5), matrix_thread(6), matrix_thread(8)],
    );
    assert!(
        threads::resolve(&app, thread.key()).is_none(),
        "two live matches are ambiguous"
    );
}

#[test]
fn transient_empty_refresh_keeps_visible_thread_messages() {
    let mut app = app();
    receive(&mut app);
    snapshot(
        &mut app,
        "relay",
        6,
        vec![thread_line(2, "$answer", "Previous transcript")],
    );
    let mut thread = open_thread(&app);
    thread.refresh(&mut app);
    dispatch(
        &mut app,
        "relay",
        json!({"request_id": "_buffer_lines:6", "code": 503}),
    );
    thread.refresh(&mut app);
    assert_eq!(
        thread.transcript.lines[0].plain_message,
        "Previous transcript"
    );

    let mut reused = matrix_thread(6);
    reused["local_variables"]["thread_root"] = json!("$other");
    buffers(&mut app, "relay", vec![live_matrix_room(5), reused]);
    snapshot(
        &mut app,
        "relay",
        6,
        vec![thread_line(2, "$unrelated", "Other thread")],
    );
    thread.refresh(&mut app);
    assert_eq!(
        thread.transcript.lines[0].plain_message,
        "Previous transcript"
    );

    // Even when the former ID is assigned back to the open thread, its
    // retained rows still belonged to the intervening thread.
    buffers(
        &mut app,
        "relay",
        vec![live_matrix_room(5), matrix_thread(6)],
    );
    thread.refresh(&mut app);
    assert_eq!(
        thread.transcript.lines[0].plain_message,
        "Previous transcript"
    );
    snapshot(
        &mut app,
        "relay",
        6,
        vec![thread_line(3, "$updated", "Updated transcript")],
    );
    thread.refresh(&mut app);
    assert_eq!(
        thread.transcript.lines[0].plain_message,
        "Updated transcript"
    );
    snapshot(&mut app, "relay", 6, vec![]);
    thread.refresh(&mut app);
    assert!(thread.transcript.lines.is_empty());
}

#[test]
fn groups_multiline_matrix_event_into_one_thread_message() {
    let mut app = app();
    receive(&mut app);
    snapshot(
        &mut app,
        "relay",
        6,
        vec![
            thread_line(1, "$answer", "First"),
            thread_line(2, "$answer", "Second"),
            line(3, "Untagged", json!([])),
            line(4, "Another untagged", json!([])),
        ],
    );
    let mut thread = open_thread(&app);
    thread.refresh(&mut app);
    let lines = &thread.transcript;
    let groups = threads::group_lines(&*lines.lines, |line| lines.line_meta(line));
    let text = |group: Vec<&crate::relay::models::Line>| {
        group
            .into_iter()
            .map(|line| line.plain_message.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        groups.into_iter().map(text).collect::<Vec<_>>(),
        [
            vec!["First", "Second"],
            vec!["Untagged"],
            vec!["Another untagged"],
        ]
    );
}

#[test]
fn navigation_leaves_thread_buffers_to_the_pane() {
    let mut app = app();
    receive(&mut app);
    app.show_mentions = false;
    app.buffer_by_id_mut(THREAD).unwrap().activity = BufferActivity::Highlight;
    app.buffer_by_id_mut("relay/7").unwrap().activity = BufferActivity::Message;

    app.cycle_buffer(1);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/7"));
    app.select_buffer(ROOM.into());
    app.buffer_by_id_mut("relay/7").unwrap().activity = BufferActivity::Message;
    app.jump_next_unread();
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/7"));

    app.select_buffer(THREAD.into());
    assert_eq!(app.selected_buffer_id.as_deref(), Some(ROOM));
    app.jump_buffer_by_number(2);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/7"));
}

fn render(app: &mut WeeChatApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
    render_with_focus(app, ctx, events, true)
}

fn opening_switcher_with_enter_preserves_composer(focus_thread: bool) {
    use egui::{Event, Key, Modifiers};

    let ctx = egui::Context::default();
    let (mut app, requests) = super::ui::capture_relay(app());
    receive(&mut app);
    buffers(&mut app, "relay", vec![live_matrix_room(5), matrix_thread(6)]);
    app.show_mentions = false;
    let mut thread = open_thread(&app);
    thread.draft = "thread draft".into();
    app.fork.thread = Some(thread);
    app.input_text = "room draft".into();
    render(&mut app, &ctx, vec![]);
    let id = if focus_thread {
        app.fork.thread.as_ref().unwrap().composer_id.unwrap()
    } else {
        crate::fork::ui::composer::input_id(&app, crate::ui::input::input_id())
    };
    ctx.memory_mut(|memory| memory.request_focus(id));
    requests.lock().unwrap().clear();
    let key = |key, modifiers| Event::Key {
        key, modifiers, physical_key: None, pressed: true, repeat: false,
    };
    let shortcut = crate::ui::keybinds::SerdeModifiers { command: true, ..Default::default() }.to_egui();
    render(&mut app, &ctx, vec![key(Key::P, shortcut), key(Key::Enter, Modifiers::NONE)]);
    let requests = requests.lock().unwrap();
    assert!(!requests.iter().any(|request| matches!(request, Request::Send(_, text) if text == "room draft" || text == "thread draft")),
        "unexpected composer submit: {requests:?}");
    assert_eq!(app.input_text, "room draft");
    assert_eq!(app.fork.thread.as_ref().unwrap().draft, "thread draft");
    assert!(!app.quick_switcher.open, "Enter selected the switcher result");
}

#[test]
fn opening_quick_switcher_owns_enter_in_the_room_editor() {
    opening_switcher_with_enter_preserves_composer(false);
}

#[test]
fn opening_quick_switcher_owns_enter_in_the_thread_editor() {
    opening_switcher_with_enter_preserves_composer(true);
}

fn render_with_focus(
    app: &mut WeeChatApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    focused: bool,
) -> egui::FullOutput {
    app.update_check = false;
    app.show_inline_images = false;
    app.show_link_previews = false;
    if !ctx.data(|data| {
        data.get_temp::<bool>(egui::Id::unique("threads-test-fonts"))
            .unwrap_or(false)
    }) {
        crate::ui::fonts::apply(ctx, "", 0);
        ctx.data_mut(|data| data.insert_temp(egui::Id::unique("threads-test-fonts"), true));
    }
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 900.0),
        )),
        events,
        focused,
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        eframe::App::ui(app, ui, &mut eframe::Frame::_new_kittest())
    });
    output.textures_delta.clear();
    output
}

fn labels(output: &egui::FullOutput, text: &str) -> Vec<egui::Rect> {
    fn collect(shape: &egui::Shape, text: &str, result: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Text(shape) if shape.galley.text().contains(text) => {
                result.push(shape.visual_bounding_rect())
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect(shape, text, result);
                }
            }
            _ => {}
        }
    }
    let mut result = Vec::new();
    for shape in &output.shapes {
        collect(&shape.shape, text, &mut result);
    }
    result
}

#[test]
fn sidebar_visibility_excludes_threads_hidden_rows_and_collapsed_children() {
    let (mut app, _) = irc_capture(app());
    receive(&mut app);
    let mut hidden = irc_channel(8);
    hidden["hidden"] = json!(true);
    hidden["short_name"] = json!("Hidden channel");
    let mut collapsed = irc_channel(9);
    collapsed["local_variables"]["server"] = json!("folded");
    collapsed["name"] = json!("irc.folded.#collapsed");
    collapsed["short_name"] = json!("Collapsed channel");
    buffers(
        &mut app,
        "relay",
        vec![
            live_matrix_room(5),
            matrix_thread(6),
            irc_channel(7),
            hidden,
            collapsed,
        ],
    );
    app.collapsed_servers
        .insert(group_key(app.buffer_by_id("relay/9").unwrap()));

    let ctx = egui::Context::default();
    let output = render(&mut app, &ctx, vec![]);
    assert!(labels(&output, "thread root").is_empty());
    assert!(labels(&output, "Hidden channel").is_empty());
    assert!(labels(&output, "Collapsed channel").is_empty());
    assert!(
        !labels(&output, "#channel").is_empty(),
        "IRC buffer still in sidebar"
    );

    app.quick_switcher.toggle();
    render(&mut app, &ctx, vec![]);
    let output = render(&mut app, &ctx, vec![]);
    assert!(
        !labels(&output, "irc.libera.#channel").is_empty(),
        "IRC buffer still in quick switcher"
    );
    assert!(labels(&output, "matrix.home.room.thread.root").is_empty());
}

fn pointer_click(
    app: &mut WeeChatApp,
    ctx: &egui::Context,
    pos: egui::Pos2,
    button: egui::PointerButton,
) {
    for pressed in [true, false] {
        render(
            app,
            ctx,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
}

fn click(app: &mut WeeChatApp, ctx: &egui::Context, pos: egui::Pos2) {
    pointer_click(app, ctx, pos, egui::PointerButton::Primary);
}

#[test]
fn root_marker_opens_the_pane_without_taking_over_the_room_composer() {
    let (mut app, requests) = irc_capture(app());
    receive(&mut app);
    snapshot(
        &mut app,
        "relay",
        6,
        vec![
            thread_line(1, ROOT, "Thread root"),
            thread_line(2, "$answer", "Answer in pane"),
        ],
    );
    app.input_text = "Unsent room draft".into();

    let ctx = egui::Context::default();
    render(&mut app, &ctx, vec![]);
    let output = render(&mut app, &ctx, vec![]);
    let markers = labels(&output, "Thread · 1 reply");
    assert_eq!(markers.len(), 1, "one marker for the multiline root");
    let pos = markers[0].center();
    click(&mut app, &ctx, pos);
    assert_eq!(app.fork.thread.as_ref().unwrap().key().thread_root, ROOT);
    let output = render(&mut app, &ctx, vec![]);
    assert!(!labels(&output, "Answer in pane").is_empty());
    assert_eq!(app.selected_buffer_id.as_deref(), Some(ROOM));
    assert_eq!(app.input_text, "Unsent room draft");

    requests.lock().unwrap().clear();
    app.fork.thread.as_mut().unwrap().draft = "answers in the thread".into();
    buffers(&mut app, "relay", vec![live_matrix_room(5)]);
    let output = render(&mut app, &ctx, vec![]);
    assert!(app.fork.thread.is_some(), "pane closed on empty refresh");
    assert!(!labels(&output, "Waiting for the thread to return").is_empty());
    let thread_send = |output: &egui::FullOutput| {
        labels(output, "Send to thread")
            .into_iter()
            .next()
            .expect("thread Send button")
            .center()
    };
    click(&mut app, &ctx, thread_send(&output));
    assert!(requests.lock().unwrap().is_empty());
    assert_eq!(
        app.fork.thread.as_ref().unwrap().draft,
        "answers in the thread"
    );

    buffers(
        &mut app,
        "relay",
        vec![live_matrix_room(5), matrix_thread(8)],
    );
    let output = render(&mut app, &ctx, vec![]);
    click(&mut app, &ctx, thread_send(&output));
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send("8".into(), "answers in the thread".into())],
    );
    assert_eq!(app.input_text, "Unsent room draft");
    assert!(app.fork.thread.as_ref().unwrap().draft.is_empty());

    let output = render(&mut app, &ctx, vec![]);
    click(&mut app, &ctx, labels(&output, "Close")[0].center());
    assert!(app.fork.thread.is_none());
    let output = render(&mut app, &ctx, vec![]);
    pointer_click(
        &mut app,
        &ctx,
        labels(&output, "Parent message")[0].center(),
        egui::PointerButton::Secondary,
    );
    let output = render(&mut app, &ctx, vec![]);
    let menu = labels(&output, "Copy message")[0];
    let open = labels(&output, "Open thread")
        .into_iter()
        .find(|rect| (rect.min.x - menu.min.x).abs() < 5.0)
        .expect("Open thread in the row menu");
    click(&mut app, &ctx, open.center());
    assert_eq!(app.fork.thread.as_ref().unwrap().key().thread_root, ROOT);
}

#[test]
fn room_and_thread_render_the_same_reply_card_and_keep_it_during_refresh() {
    let (mut app, _) = irc_capture(app());
    receive(&mut app);
    app.fork.thread = Some(open_thread(&app));

    let mut quote_tags = reply_tags().as_array().unwrap().clone();
    quote_tags.retain(|tag| tag != "matrix_reply_header");
    quote_tags.push(json!("matrix_reply_quote"));
    let reply = vec![
        line(7, "Reply to Alice:", reply_tags()),
        line(8, "> alice: Original message", json!(quote_tags)),
        thread_line(9, "$reply:example.org", "The answer"),
        thread_line(10, "$reply:example.org", "Continued answer"),
    ];
    snapshot(&mut app, "relay", 5, reply.clone());
    snapshot(&mut app, "relay", 6, reply);

    let ctx = egui::Context::default();
    render(&mut app, &ctx, vec![]);
    let output = render(&mut app, &ctx, vec![]);
    assert_eq!(labels(&output, "Reply to Alice 😊").len(), 2);
    assert_eq!(labels(&output, "alice: Original message").len(), 2);
    assert_eq!(labels(&output, "Continued answer").len(), 2);
    assert!(labels(&output, "Reply to Alice:").is_empty());
    assert!(labels(&output, "> alice:").is_empty());

    buffers(&mut app, "relay", vec![live_matrix_room(5)]);
    let output = render(&mut app, &ctx, vec![]);
    assert_eq!(labels(&output, "Reply to Alice 😊").len(), 2);
    assert_eq!(labels(&output, "alice: Original message").len(), 2);
    assert_eq!(labels(&output, "The answer").len(), 2);
}

#[test]
fn attachment_target_survives_absence_and_is_resolved_by_key() {
    use crate::fork::matrix::keys::ThreadKey;
    use crate::fork::ui::side_panel::thread_attachment_target;

    let (mut app, _) = irc_capture(app());
    receive(&mut app);
    assert!(thread_attachment_target(&app).is_none());

    app.fork.thread = Some(open_thread(&app));
    let target: ThreadKey = thread_attachment_target(&app).unwrap().clone();
    assert_eq!(threads::resolve(&app, &target).unwrap().id, THREAD);

    buffers(&mut app, "relay", vec![live_matrix_room(5)]);
    buffers(&mut app, "other", vec![matrix_thread(6)]);
    assert_eq!(thread_attachment_target(&app), Some(&target));
    assert!(threads::resolve(&app, &target).is_none());

    buffers(
        &mut app,
        "relay",
        vec![live_matrix_room(5), matrix_thread(8)],
    );
    assert_eq!(thread_attachment_target(&app), Some(&target));
    assert_eq!(threads::resolve(&app, &target).unwrap().id, "relay/8");
}

fn enter() -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn thread_enter_sends_only_its_own_draft() {
    let (mut app, requests) = irc_capture(app());
    receive(&mut app);
    app.fork.thread = Some(open_thread(&app));
    let ctx = egui::Context::default();
    render(&mut app, &ctx, vec![]);
    let output = render(&mut app, &ctx, vec![]);
    click(
        &mut app,
        &ctx,
        labels(&output, "Reply in thread")[0].center(),
    );
    let source = "//literal $\"quote\"  \n!other";
    render(&mut app, &ctx, vec![egui::Event::Paste(source.into())]);
    let messages = app.buffer_by_id(ROOM).unwrap().messages.clone();
    crate::fork::ui::row::capture_menu(&mut app, Some(ROOM), &messages[0]);
    app.fork.reply = crate::fork::matrix::replies::ReplyTarget::from_row(
        &app,
        app.fork.row_menu.as_ref().unwrap(),
    );
    app.input_text = "unsent room".into();
    assert_eq!(app.fork.thread.as_ref().unwrap().draft, source);
    requests.lock().unwrap().clear();
    render(&mut app, &ctx, vec![enter()]);
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send("6".into(), source.into())]
    );
    assert!(app.fork.thread.as_ref().unwrap().draft.is_empty());
    assert_eq!(app.input_text, "unsent room");
    assert!(app.fork.reply.is_some());

    app.fork.thread.as_mut().unwrap().draft = "/stay in pane".into();
    app.focus_input = true;
    render(&mut app, &ctx, vec![]);
    requests.lock().unwrap().clear();
    render(&mut app, &ctx, vec![enter()]);
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send(
            "5".into(),
            format!("/reply {ROOT} unsent room")
        )]
    );
    assert_eq!(app.fork.thread.as_ref().unwrap().draft, "/stay in pane");
}

#[test]
fn thread_input_preserves_text_bytes_and_keeps_command_drafts() {
    let (mut app, requests) = irc_capture(app());
    receive(&mut app);
    let mut thread = open_thread(&app);

    for text in [
        "plain text",
        "  leading and trailing spaces  ",
        " /me is text after a leading space",
        "/path/to/file",
        "// x",
        "/ ",
        "/ hello",
        "/* comment",
        "first line\n/path/to/file\n// x",
        "Кириллица",
    ] {
        thread.draft = text.into();
        thread.send(&app);
        assert_eq!(
            *requests.lock().unwrap(),
            [Request::Send("6".into(), text.into())],
            "{text:?}"
        );
        assert!(thread.draft.is_empty());
        assert_eq!(thread.error, None);
        requests.lock().unwrap().clear();
    }

    for text in ["/me x", "first line\n/me x", "/me /path/to/file", "/solo"] {
        thread.draft = text.into();
        thread.send(&app);
        assert!(requests.lock().unwrap().is_empty(), "{text:?}");
        assert_eq!(thread.draft, text);
        assert_eq!(
            thread.error.as_deref(),
            Some("WeeChat commands cannot be sent from the thread composer. Your draft was kept.")
        );
    }

    app.fork.thread = Some(thread);
    let ctx = egui::Context::default();
    let output = render(&mut app, &ctx, vec![]);
    assert!(!labels(
        &output,
        "WeeChat commands cannot be sent from the thread composer. Your draft was kept."
    )
    .is_empty());
}

#[test]
fn a_remembered_hidden_thread_restores_its_parent_when_it_arrives() {
    const SAVED_THREAD: &str = "relay/matrix.home.room.thread.root";
    let app = load(&MemoryStorage(Some(format!(
        r#"({SETTINGS_FIELDS}last_chat_buffer_name: Some("{SAVED_THREAD}"),)"#
    ))));
    let (mut app, requests) = capture_relay_details(app);
    app.sync_read_weechat = true;
    buffers(&mut app, "other", vec![irc_channel(7)]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some("other/7"));
    assert_eq!(
        app.fork.selection_restore.pending.as_deref(),
        Some(SAVED_THREAD)
    );
    requests.lock().unwrap().clear();

    buffers(&mut app, "relay", vec![matrix_thread(6), live_matrix_room(5)]);
    assert_eq!(app.selected_buffer_id.as_deref(), Some(ROOM));
    assert!(app.fork.selection_restore.pending.is_none());
    assert_eq!(
        app.fork.session.last_chat_buffer_name.as_deref(),
        Some(app.buffer_by_id(ROOM).unwrap().full_name.as_str())
    );
    assert!(app.fork.thread.is_none());
    assert!(app.fork.session.read_markers.is_empty());
    assert!(!requests
        .lock()
        .unwrap()
        .iter()
        .any(|request| matches!(request, Request::MarkRead(_))));
}

#[test]
fn thread_mention_targets_its_transcript_and_drafts_survive_switches() {
    let (mut app, requests) = irc_capture(app());
    receive(&mut app);
    let mut mention = thread_line(1, "$mention", "Thread mention");
    mention["highlight"] = json!(true);
    snapshot(&mut app, "relay", 6, vec![mention]);
    app.select_buffer(crate::ui::mentions::MENTIONS_ID.into());
    let ctx = egui::Context::default();
    render(&mut app, &ctx, vec![]);
    let output = render(&mut app, &ctx, vec![]);
    let mention_pos = output
        .shapes
        .iter()
        .find_map(|shape| {
            let egui::Shape::Text(text) = &shape.shape else {
                return None;
            };
            text.galley
                .text()
                .ends_with("Thread mention")
                .then(|| text.visual_bounding_rect().center())
        })
        .expect("clickable thread mention");
    click(&mut app, &ctx, mention_pos);
    assert_eq!(app.selected_buffer_id.as_deref(), Some(ROOM));
    assert!(
        app.jump_to_line.is_none(),
        "room line 1 must not be targeted"
    );
    assert_eq!(app.fork.thread.as_ref().unwrap().key().thread_root, ROOT);
    let output = render(&mut app, &ctx, vec![]);
    assert!(!labels(&output, "Thread mention").is_empty());
    assert!(app.fork.thread.as_ref().unwrap().jump.is_none());

    app.fork.thread.as_mut().unwrap().draft = "saved for first thread".into();
    let mut another = matrix_thread(8);
    another["local_variables"]["thread_root"] = json!("$second");
    buffers(
        &mut app,
        "relay",
        vec![
            live_matrix_room(5),
            matrix_thread(6),
            another,
            irc_channel(7),
        ],
    );
    app.show_line("relay/8".into(), "2".into());
    app.fork.thread.as_mut().unwrap().draft = "second draft".into();

    app.show_line(THREAD.into(), "1".into());
    assert_eq!(
        app.fork.thread.as_ref().unwrap().draft,
        "saved for first thread"
    );
    buffers(
        &mut app,
        "relay",
        vec![matrix_room(5), matrix_thread(6), irc_channel(7)],
    );
    requests.lock().unwrap().clear();
    let mut thread = app.fork.thread.take().unwrap();
    thread.send(&app);
    assert_eq!(
        thread.error.as_deref(),
        Some(crate::fork::matrix::send::REPLACED)
    );
    assert_eq!(thread.draft, "saved for first thread");
    assert!(requests.lock().unwrap().is_empty());
    app.fork.thread = Some(thread);
    app.select_buffer("relay/7".into());
    let output = render(&mut app, &ctx, vec![]);
    assert!(labels(&output, "Send to thread").is_empty());
}

#[test]
fn thread_read_waits_for_focused_and_visible_latest_line() {
    let (mut app, requests) = capture_relay_details(app());
    receive(&mut app);
    app.sync_read_weechat = true;
    snapshot(
        &mut app,
        "relay",
        6,
        (1..=130)
            .map(|id| thread_line(id, &format!("$event{id}"), &format!("Thread row {id}")))
            .collect(),
    );
    app.fork.thread = Some(open_thread(&app));
    let thread_name = app.buffer_by_id(THREAD).unwrap().full_name.clone();
    let room_name = app.buffer_by_id(ROOM).unwrap().full_name.clone();
    let thread = app.buffer_by_id_mut(THREAD).unwrap();
    thread.unread_count = 1;
    thread.activity = BufferActivity::Highlight;
    requests.lock().unwrap().clear();
    app.select_buffer_automatically(THREAD.into());
    assert_eq!(app.selected_buffer_id.as_deref(), Some(ROOM));
    assert_eq!(app.buffer_by_id(THREAD).unwrap().unread_count, 1);
    assert_eq!(app.buffer_by_id(THREAD).unwrap().last_read_id, None);
    assert!(!requests
        .lock()
        .unwrap()
        .iter()
        .any(|request| matches!(request, Request::MarkRead(_))));

    let ctx = egui::Context::default();
    for _ in 0..4 {
        render_with_focus(&mut app, &ctx, vec![], false);
    }
    let output = render_with_focus(&mut app, &ctx, vec![], false);
    assert!(!labels(&output, "Thread row 130").is_empty());
    assert_eq!(app.buffer_by_id(THREAD).unwrap().unread_count, 1);
    assert_eq!(app.buffer_by_id(THREAD).unwrap().last_read_id, None);
    assert!(!app.fork.session.read_markers.contains_key(&thread_name));
    assert!(!requests
        .lock()
        .unwrap()
        .contains(&Request::Send("6".into(), "/buffer set hotlist -1".into())));

    let title = labels(&output, "Thread · #room")[0];
    let scroll_pointer = egui::pos2(title.center().x, 400.0);
    let wheel = |dy| egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        delta: egui::vec2(0.0, dy),
        modifiers: egui::Modifiers::NONE,
    };
    render_with_focus(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(scroll_pointer), wheel(3000.0)],
        false,
    );
    render_with_focus(&mut app, &ctx, vec![], false);
    let output = render(&mut app, &ctx, vec![]);
    assert!(labels(&output, "Thread row 130").is_empty());
    assert_eq!(app.buffer_by_id(THREAD).unwrap().unread_count, 1);
    assert!(!app.fork.session.read_markers.contains_key(&thread_name));
    assert!(app.fork.session.read_markers.contains_key(&room_name));
    assert!(!requests
        .lock()
        .unwrap()
        .contains(&Request::Send("6".into(), "/buffer set hotlist -1".into())));

    render(&mut app, &ctx, vec![wheel(-10000.0)]);
    for _ in 0..5 {
        render(&mut app, &ctx, vec![]);
    }
    crate::fork::read_state::sync_tick(
        &mut app, &ctx, std::time::Instant::now() + std::time::Duration::from_secs(10),
    );
    let thread = app.buffer_by_id(THREAD).unwrap();
    assert_eq!(thread.unread_count, 0);
    assert_eq!(thread.last_read_id.as_deref(), Some("130"));
    assert_eq!(app.fork.session.read_markers[&thread_name].line_id, "130");
    assert_eq!(app.selected_buffer_id.as_deref(), Some(ROOM));
    assert_eq!(
        requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| **request == Request::Send("6".into(), "/buffer set hotlist -1".into()))
            .count(),
        1
    );
}

#[tokio::test]
async fn thread_reconnect_keeps_the_draft_until_the_remapped_thread_is_written() {
    use crate::relay::backend::BackendEvent;
    use std::sync::atomic::Ordering;
    use tokio_tungstenite::tungstenite::Message;

    let (mut app, batches, session) = super::ui::capture_matrix_batches(app());
    receive(&mut app);
    let mut thread = open_thread(&app);
    let text = "Only the thread\n/path/to/file";
    thread.draft = text.into();
    thread.send(&app);
    let stale = batches.lock().unwrap().pop().unwrap();
    assert_eq!(stale.buffer_id, 6);
    assert_eq!(thread.draft, text);

    let mut wire = Vec::new();
    let mut sink = futures_util::sink::unfold(&mut wire, |wire: &mut Vec<_>, message| {
        let Message::Text(text) = message else {
            panic!("expected relay input")
        };
        wire.push(serde_json::from_str::<Value>(&text).unwrap());
        std::future::ready(Ok(wire))
    });
    session.store(2, Ordering::Relaxed);
    stale.write(2, &mut sink).await.unwrap();
    thread.poll_send();
    assert_eq!(thread.draft, text);
    assert!(thread.error.as_deref().unwrap().contains("reconnected"));

    app.handle_event("relay", BackendEvent::Connected);
    app.handle_event("relay", BackendEvent::_WeeChatSocket(2));
    buffers(&mut app, "relay", vec![live_matrix_room(5)]);
    app.select_buffer(ROOM.into());
    thread.send(&app);
    assert_eq!(thread.draft, text);
    assert!(batches.lock().unwrap().is_empty());
    buffers(
        &mut app,
        "relay",
        vec![live_matrix_room(5), matrix_thread(8)],
    );
    thread.send(&app);
    thread.send(&app);
    let queued = std::mem::take(&mut *batches.lock().unwrap());
    assert_eq!(queued.len(), 1);
    for batch in queued {
        batch.write(2, &mut sink).await.unwrap();
    }
    drop(sink);
    let request_id = wire[0]["request_id"].as_str().unwrap();
    dispatch(&mut app, "relay", json!({"request_id": request_id, "code": 200}));
    thread.poll_send();
    assert!(thread.draft.is_empty());
    assert_eq!(
        wire,
        [json!({
            "request": "POST /api/input",
            "request_id": request_id,
            "body": {"buffer_id": 8, "command": text},
        })]
    );
}

#[test]
fn room_row_menu_places_reply_and_thread_before_url_and_delete_after_copy() {
    let ctx = egui::Context::default();
    let (mut app, _) = irc_capture(app());
    receive(&mut app);
    snapshot(
        &mut app,
        "relay",
        6,
        vec![
            thread_line(1, ROOT, "Thread root"),
            thread_line(2, "$answer", "Thread answer"),
        ],
    );
    let mut root = thread_line(1, ROOT, "https://example.org/root");
    root["tags"].as_array_mut().unwrap().push(json!("self_msg"));
    snapshot(&mut app, "relay", 5, vec![root]);
    render(&mut app, &ctx, vec![]);
    let out = render(&mut app, &ctx, vec![]);
    let url = labels(&out, "https://example.org/root")[0].center();
    pointer_click(&mut app, &ctx, url, egui::PointerButton::Secondary);
    let out = render(&mut app, &ctx, vec![]);
    let y = |name| {
        labels(&out, name)
            .first()
            .unwrap_or_else(|| panic!("missing menu item {name}"))
            .center()
            .y
    };
    assert!(y("Reply") < y("Open thread"));
    assert!(y("Open thread") < y("Open URL"));
    assert!(y("Open URL") < y("Copy message"));
    assert!(y("Copy with sender") < y("Delete message"));
}

#[test]
fn thread_scroll_only_paints_visible_groups_and_can_jump_far_back() {
    let (mut app, _) = irc_capture(app());
    receive(&mut app);
    let ctx = egui::Context::default();
    let texture = ctx.load_texture(
        "synthetic-thread-author",
        egui::ColorImage::filled([2, 2], egui::Color32::GREEN),
        egui::TextureOptions::NEAREST,
    );
    let texture_id = texture.id();
    app.image_cache.insert(
        crate::fork::ui::text::twemoji_url("🇬🇪"),
        crate::ui::app::ImageState::Loaded(texture),
    );
    app.emoji_rendering = true;
    snapshot(&mut app, "relay", 6, (1..=350).map(|id| {
        let mut row = thread_line(id, &format!("$long{id}"), &format!("Earlier line {id}"));
        if id == 6 {
            row["prefix"] = json!("Alice 🇬🇪");
            row["tags"][2] = json!("matrix_sender_@former-member:example.org");
            row["tags"][3] = json!("nick_Alice 🇬🇪");
        }
        if id % 8 == 0 {
            row["message"] = json!("A longer row wraps because it contains words that take more than one line at the thread pane width.");
        }
        row
    }).collect());
    app.fork.thread = Some(open_thread(&app));
    for _ in 0..5 {
        render(&mut app, &ctx, vec![]);
    }
    assert!(app.fork.thread_layout.drawn_groups < 55);
    app.show_line(THREAD.into(), "6".into());
    let mut output = render(&mut app, &ctx, vec![]);
    for _ in 0..28 {
        output = render(&mut app, &ctx, vec![]);
    }
    assert!(!labels(&output, "Earlier line 6").is_empty());
    assert!(labels(&output, "Earlier line 350").is_empty());
    fn paints_texture(shape: &egui::Shape, texture: egui::TextureId) -> bool {
        match shape {
            egui::Shape::Mesh(mesh) => mesh.texture_id == texture,
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| paints_texture(shape, texture)),
            _ => false,
        }
    }
    assert!(output
        .shapes
        .iter()
        .any(|shape| paints_texture(&shape.shape, texture_id)));
}

#[tokio::test]
async fn focused_thread_paste_and_drop_use_the_thread_and_refuse_when_it_is_missing() {
    use std::{
        path::{Path, PathBuf},
        sync::Arc,
        time::Duration,
    };

    #[derive(Debug)]
    struct Dropped(PathBuf);
    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            panic!("the native uploader reads the captured local path")
        }
    }

    let directory = tempfile::tempdir_in(".").unwrap();
    let path = directory.path().join("thread-notes.txt");
    std::fs::write(&path, b"A file for this thread").unwrap();
    for (paste, missing) in [(true, false), (false, false), (true, true), (false, true)] {
        let ctx = egui::Context::default();
        let (mut app, batches, _) = super::ui::capture_matrix_batches(app());
        receive(&mut app);
        app.fork.thread = Some(open_thread(&app));
        render(&mut app, &ctx, vec![]);
        let editor = app.fork.thread.as_ref().unwrap().composer_id.unwrap();
        ctx.memory_mut(|memory| memory.request_focus(editor));
        if missing {
            buffers(&mut app, "relay", vec![live_matrix_room(5)]);
        }
        app.input_text = "Room draft".into();
        if paste {
            let image = egui::ColorImage::filled([4, 4], egui::Color32::GREEN);
            let out = render(
                &mut app,
                &ctx,
                vec![egui::Event::PasteImage(Arc::new(image))],
            );
            assert!(
                batches.lock().unwrap().is_empty(),
                "paste must wait for confirmation"
            );
            if !missing {
                assert!(
                    !labels(&out, "Paste image into relay/matrix.home.room.thread.root").is_empty()
                );
                let out = render(&mut app, &ctx, vec![]);
                let send = labels(&out, "Send image")[0].center();
                click(&mut app, &ctx, send);
            }
        } else {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 900.0),
                    )),
                    dropped_files: vec![Arc::new(Dropped(path.clone()))],
                    ..Default::default()
                },
                |ui| eframe::App::ui(&mut app, ui, &mut eframe::Frame::_new_kittest()),
            )
            .textures_delta
            .clear();
        }
        assert_eq!(
            app.input_text, "Room draft",
            "paste={paste}, missing={missing}"
        );
        assert!(!app.file_share_uploading);
        if missing {
            render(&mut app, &ctx, vec![]); // The rejection window sizes itself first.
            let out = render(&mut app, &ctx, vec![]);
            assert!(
                !labels(&out, "The Matrix thread is unavailable for attachments.").is_empty(),
                "paste={paste}"
            );

            assert!(batches.lock().unwrap().is_empty());
        } else {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    render(&mut app, &ctx, vec![]);
                    if !batches.lock().unwrap().is_empty() {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let batches = batches.lock().unwrap();
            assert_eq!(batches.len(), 1);
            assert_eq!(batches[0].buffer_id, 6);
            assert!(batches[0]
                .commands
                .first()
                .unwrap()
                .starts_with("/matrix-upload begin "));
            assert!(batches[0]
                .commands
                .last()
                .unwrap()
                .starts_with("/matrix-upload commit "));
        }
    }
}

#[tokio::test]
async fn thread_pane_shares_the_room_image_cache_and_deletes_in_the_thread() {
    use crate::fork::matrix::media::Cache;
    use std::time::Duration;

    let ctx = egui::Context::default();
    let (mut app, batches, _) = super::ui::capture_matrix_batches(app());
    receive(&mut app);
    app.fork.previews = Cache::for_test().into();
    let image = |id, text| {
        let mut tags = media_tags("mxc://example.org/thread-image");
        tags.as_array_mut().unwrap().extend([
            json!("self_msg"),
            json!("notify_none"),
            json!("no_highlight"),
        ]);
        matrix_backlog_line(id, text, tags)
    };
    snapshot(&mut app, "relay", 5, vec![image(10, "Room attachment")]);
    snapshot(
        &mut app,
        "relay",
        6,
        vec![
            image(10, "Thread attachment"),
            thread_line(11, "$following", "Following thread row"),
        ],
    );
    app.fork.thread = Some(OpenThread::new(
        app.fork
            .matrix
            .buffer(THREAD)
            .unwrap()
            .thread_key(&"relay".into())
            .unwrap(),
        "#room".into(),
    ));
    render(&mut app, &ctx, vec![]);
    let out = render(&mut app, &ctx, vec![]);
    let buttons = labels(&out, "Load Matrix image");
    assert_eq!(buttons.len(), 2);
    let pane_button = buttons
        .iter()
        .map(|r| r.center())
        .max_by(|a, b| a.x.total_cmp(&b.x))
        .unwrap();
    click(&mut app, &ctx, pane_button);
    let media = batches
        .lock()
        .unwrap()
        .pop()
        .expect("preview download from the pane");
    assert_eq!(
        media.buffer_id, 5,
        "the Matrix plugin prints the diagnostic in the parent"
    );
    let path = media.commands[0].split_ascii_whitespace().last().unwrap();
    image::RgbImage::from_pixel(90, 54, image::Rgb([13, 120, 230]))
        .save_with_format(path, image::ImageFormat::Png)
        .unwrap();
    event(
        &mut app,
        "relay",
        "buffer_line_added",
        5,
        line(
            31,
            &format!("matrix: Successfully downloaded media to {path}"),
            json!([]),
        ),
    );
    media.sent.send(Ok(())).unwrap_or_default();

    let mut geometry = Vec::new();
    let painted = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let output = render(&mut app, &ctx, vec![]);
            let following = labels(&output, "Following thread row")[0];
            let texture = ctx
                .tex_manager()
                .read()
                .allocated()
                .find_map(|(id, meta)| (meta.name == "Matrix image").then_some(*id));
            geometry = ctx
                .tessellate(output.shapes.clone(), output.pixels_per_point)
                .iter()
                .filter_map(|p| {
                    let egui::epaint::Primitive::Mesh(mesh) = &p.primitive else {
                        return None;
                    };
                    (Some(mesh.texture_id) == texture).then(|| (mesh.calc_bounds(), p.clip_rect))
                })
                .collect();
            if geometry.len() == 2
                && geometry.iter().any(|(rect, clip)| {
                    rect.center().x > pane_button.x - 50.0
                        && clip.contains(rect.max)
                        && rect.bottom() < following.top()
                })
            {
                break output;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!("both previews paint without overlapping the following thread row: {geometry:?}")
    });
    assert!(
        batches.lock().unwrap().is_empty(),
        "no second Matrix download"
    );
    let row = labels(&painted, "Thread attachment")[0].center();
    pointer_click(&mut app, &ctx, row, egui::PointerButton::Secondary);
    let out = render(&mut app, &ctx, vec![]);
    let delete = labels(&out, "Delete message…")[0].center();
    click(&mut app, &ctx, delete);
    render(&mut app, &ctx, vec![]); // The modal sizes itself first.
    let out = render(&mut app, &ctx, vec![]);
    let confirm = labels(&out, "Delete")
        .into_iter()
        .find(|rect| rect.width() < 60.0)
        .expect("delete confirmation button")
        .center();
    click(&mut app, &ctx, confirm);
    let redact = batches.lock().unwrap().pop().expect("thread redaction");
    assert_eq!(redact.buffer_id, 6);
    assert_eq!(redact.commands, ["/redact $image:example.org"]);
}

#[test]
fn thread_send_resumes_its_own_follow_and_read_waits_for_a_focused_frame() {
    let ctx = egui::Context::default();
    let (mut app, batches, _) = super::ui::capture_matrix_batches(app());
    receive(&mut app);
    app.sync_read_weechat = true;
    snapshot(
        &mut app,
        "relay",
        6,
        (1..=130)
            .map(|id| thread_line(id, &format!("$event{id}"), &format!("Thread message {id}")))
            .collect(),
    );
    let mut thread = open_thread(&app);
    thread.draft = "Written from the thread".into();
    app.fork.thread = Some(thread);
    for _ in 0..4 {
        render_with_focus(&mut app, &ctx, vec![], false);
    }
    let output = render_with_focus(&mut app, &ctx, vec![], false);
    assert!(!labels(&output, "Thread message 130").is_empty());
    let title = labels(&output, "Thread · #room")[0];
    let pointer = egui::pos2(title.center().x, 400.0);
    render_with_focus(
        &mut app,
        &ctx,
        vec![
            egui::Event::PointerMoved(pointer),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                delta: egui::vec2(0.0, 3000.0),
                modifiers: egui::Modifiers::NONE,
            },
        ],
        false,
    );
    for _ in 0..12 {
        render_with_focus(&mut app, &ctx, vec![], false);
    }
    let output = render_with_focus(&mut app, &ctx, vec![], false);
    assert!(labels(&output, "Thread message 130").is_empty());
    let room_scroll = app.fork.send_reveal.viewport().unwrap().1;
    let output = render(&mut app, &ctx, vec![]);
    let send = labels(&output, "Send to thread")[0].center();
    click(&mut app, &ctx, send);
    assert!(labels(&render(&mut app, &ctx, vec![]), "Thread message 130").is_empty());
    let submitted = batches
        .lock()
        .unwrap()
        .pop()
        .expect("thread sends through the relay");
    assert_eq!(submitted.buffer_id, 6);
    assert_eq!(submitted.commands, ["Written from the thread"]);
    assert_ne!(
        app.buffer_by_id(THREAD).unwrap().last_read_id.as_deref(),
        Some("130")
    );
    let request_id = submitted.ack.as_ref().unwrap().id.clone();
    submitted.sent.send(Ok(())).unwrap();
    dispatch(&mut app, "relay", json!({"request_id": request_id, "code": 200}));

    for _ in 0..4 {
        render_with_focus(&mut app, &ctx, vec![], false);
    }
    let output = render_with_focus(&mut app, &ctx, vec![], false);
    assert!(!labels(&output, "Thread message 130").is_empty());
    assert_ne!(
        app.buffer_by_id(THREAD).unwrap().last_read_id.as_deref(),
        Some("130")
    );
    assert!((app.fork.send_reveal.viewport().unwrap().1 - room_scroll).abs() < 1.0);
    assert_eq!(app.selected_buffer_id.as_deref(), Some(ROOM));

    render(&mut app, &ctx, vec![]);
    assert_eq!(
        app.buffer_by_id(THREAD).unwrap().last_read_id.as_deref(),
        Some("130")
    );
}
