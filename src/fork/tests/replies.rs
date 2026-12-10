use serde_json::json;

use crate::fork::{matrix::replies::ReplyTarget, ui::row};
use crate::ui::app::WeeChatApp;

use super::fixtures::*;
use super::ui::{irc_capture, Request};

fn room_with_events(app: &mut WeeChatApp) {
    buffers(app, "relay", vec![live_matrix_room(5), irc_channel(7)]);
    snapshot(
        app,
        "relay",
        5,
        vec![
            matrix_backlog_line(
                10,
                "Earlier",
                json!([
                    "matrix_id_$chosen:example.org",
                    "matrix_text",
                    "notify_none",
                    "no_highlight"
                ]),
            ),
            matrix_backlog_line(
                11,
                "Later",
                json!([
                    "matrix_id_$later",
                    "matrix_text",
                    "notify_none",
                    "no_highlight"
                ]),
            ),
            matrix_backlog_line(
                12,
                "Invalid",
                json!("matrix_id_$,matrix_text,notify_none,no_highlight"),
            ),
        ],
    );
}

#[tokio::test]
async fn a_written_reply_keeps_the_draft_until_the_relay_confirms_its_request() {
    use crate::fork::matrix::replies::tick;
    use super::ui::capture_matrix_batches;
    use tokio_tungstenite::tungstenite::Message;

    let (mut app, batches, _) = capture_matrix_batches(app());
    room_with_events(&mut app);
    app.select_buffer("relay/5".into());
    app.fork.reply = capture(&mut app, "relay/5", 0);
    app.input_text = "Keep the reply".into();
    app.send_current_message();
    let batch = batches.lock().unwrap().pop().unwrap();
    let mut frames = Vec::<serde_json::Value>::new();
    {
        let mut sink = futures_util::sink::unfold(&mut frames, |frames: &mut Vec<serde_json::Value>, frame| {
            let Message::Text(frame) = frame else { panic!("expected relay input") };
            frames.push(serde_json::from_str(&frame).unwrap());
            std::future::ready(Ok(frames))
        });
        batch.write(1, &mut sink).await.unwrap();
    }
    tick(&mut app, None);
    assert_eq!(app.input_text, "Keep the reply");
    let request = frames[0]["request_id"].as_str().expect("input request ID");
    dispatch(&mut app, "other", json!({"request_id": request, "code": 200}));
    tick(&mut app, None);
    assert_eq!(app.input_text, "Keep the reply");
    dispatch(&mut app, "relay", json!({"request_id": request, "code": 413, "message": "Request too large"}));
    tick(&mut app, None);
    assert_eq!(app.input_text, "Keep the reply");
    assert_eq!(app.fork.reply.as_ref().unwrap().reason(&app), Some("Request too large"));
}

#[test]
fn composed_room_reply_and_thread_share_the_serialized_frame_limit() {
    use crate::fork::matrix::threads::OpenThread;
    use super::ui::capture_matrix_batches;

    let (mut app, batches, _) = capture_matrix_batches(app());
    buffers(&mut app, "relay", vec![live_matrix_room(5), matrix_thread(6)]);
    app.select_buffer("relay/5".into());
    snapshot(&mut app, "relay", 5, vec![line(9, "Original", json!(["matrix_id_$original"]))]);
    let oversized = "\"".repeat(4 * 1024 * 1024);
    app.input_text.clone_from(&oversized);
    app.send_current_message();
    assert_eq!(app.input_text, oversized);
    assert!(app.paste_error.as_deref().is_some_and(|notice| notice.contains("8 MiB")));

    app.fork.reply = capture(&mut app, "relay/5", 0);
    app.send_current_message();
    assert_eq!(app.input_text, oversized);
    assert!(app.fork.reply.as_ref().unwrap().reason(&app).unwrap().contains("8 MiB"));

    let key = app.fork.matrix.buffer("relay/6").unwrap().thread_key(&"relay".into()).unwrap();
    let mut thread = OpenThread::new(key, "Thread".into());
    thread.draft = oversized.clone();
    thread.send(&app);
    assert_eq!(thread.draft, oversized);
    assert!(thread.error.as_deref().unwrap().contains("8 MiB"));
    assert!(batches.lock().unwrap().is_empty());
}

#[test]
fn a_relay_rejection_preserves_the_room_command_and_thread_drafts() {
    use crate::fork::matrix::threads::OpenThread;
    use super::ui::capture_matrix_batches;

    let ctx = egui::Context::default();
    let (mut app, batches, _) = capture_matrix_batches(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    buffers(&mut app, "relay", vec![live_matrix_room(5), matrix_thread(6)]);
    app.select_buffer("relay/5".into());

    for body in ["My room draft", "/buffer clear"] {
        app.input_text = body.into();
        app.send_current_message();
        let batch = batches.lock().unwrap().pop().unwrap();
        assert_eq!(batch.commands, [body]);
        let id = batch.ack.as_ref().unwrap().id.clone();
        batch.sent.send(Ok(())).unwrap();
        assert_eq!(app.input_text, body);
        dispatch(&mut app, "relay", json!({"request_id": id, "code": 400, "message": "Rejected"}));
        super::identity::render_with_events(&ctx, &mut app, 1100.0, vec![]);
        assert_eq!(app.input_text, body);
        assert_eq!(app.paste_error.as_deref(), Some("Rejected"));
    }

    let key = app.fork.matrix.buffer("relay/6").unwrap().thread_key(&"relay".into()).unwrap();
    let mut thread = OpenThread::new(key, "Thread".into());
    thread.draft = "My thread draft".into();
    thread.send(&app);
    let batch = batches.lock().unwrap().pop().unwrap();
    assert_eq!(batch.commands, ["My thread draft"]);
    let id = batch.ack.as_ref().unwrap().id.clone();
    batch.sent.send(Ok(())).unwrap();
    assert!(!thread.poll_send());
    dispatch(&mut app, "relay", json!({"request_id": id, "code": 400, "message": "Rejected"}));
    assert!(!thread.poll_send());
    assert_eq!(thread.draft, "My thread draft");
    assert_eq!(thread.error.as_deref(), Some("Rejected"));
}

fn capture(app: &mut WeeChatApp, buffer: &str, index: usize) -> Option<ReplyTarget> {
    let messages = app.buffer_by_id(buffer).unwrap().messages.clone();
    row::capture_menu(app, Some(buffer), &messages[index]);
    app.fork
        .row_menu
        .as_ref()
        .and_then(|row| ReplyTarget::from_row(app, row))
}

#[test]
fn matrix_event_id_is_read_from_weechat_tags() {
    let mut app = app();
    room_with_events(&mut app);
    let reply = capture(&mut app, "relay/5", 0).unwrap();
    let event = app.fork.row_menu.unwrap().event.unwrap();
    assert_eq!(event.event_id, "$chosen:example.org");
    assert_eq!(reply.sender, "alice");
    assert_eq!(reply.preview, "Earlier");
}

#[test]
fn malformed_matrix_event_tag_is_not_replyable() {
    let mut app = app();
    room_with_events(&mut app);
    assert!(capture(&mut app, "relay/5", 2).is_none());
}

#[test]
fn reply_command_keeps_the_selected_matrix_event() {
    let (mut app, requests) = irc_capture(app());
    room_with_events(&mut app);
    app.select_buffer("relay/5".into());
    requests.lock().unwrap().clear();
    app.fork.reply = capture(&mut app, "relay/5", 0);
    app.input_text = "/paste not a client command".into();
    app.send_current_message();
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send(
            "5".into(),
            "/reply $chosen:example.org /paste not a client command".into()
        )]
    );
    assert!(app.input_text.is_empty());
    assert!(app.fork.reply.is_none());
}

#[test]
fn mismatched_or_stale_reply_keeps_draft_and_only_cancel_restores_plain_send() {
    let (mut app, requests) = irc_capture(app());
    room_with_events(&mut app);
    app.select_buffer("relay/5".into());
    app.fork.reply = capture(&mut app, "relay/5", 0);
    app.input_text = "My reply".into();
    app.select_buffer("relay/7".into());
    requests.lock().unwrap().clear();
    assert!(app.input_text.is_empty());
    app.send_current_message();
    assert!(requests.lock().unwrap().is_empty());

    snapshot(
        &mut app,
        "relay",
        5,
        vec![line(10, "Reused row", json!(["matrix_id_$different"]))],
    );
    app.select_buffer("relay/5".into());
    requests.lock().unwrap().clear();
    app.send_current_message();
    assert!(requests.lock().unwrap().is_empty());
    assert_eq!(app.input_text, "My reply");
    assert!(app.fork.reply.is_some());

    app.fork.reply = None;
    app.send_current_message();
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send("5".into(), "My reply".into())]
    );
}

#[test]
fn reply_re_resolves_room_and_event_and_keeps_blocked_drafts() {
    let (mut app, requests) = irc_capture(app());
    room_with_events(&mut app);
    app.select_buffer("relay/5".into());
    app.fork.reply = capture(&mut app, "relay/5", 0);
    let body = "  $cash /some \"text\"  \n/next  ";
    app.input_text = body.into();

    app.handle_event("relay", crate::relay::backend::BackendEvent::Connected);
    app.handle_event(
        "relay",
        crate::relay::backend::BackendEvent::_WeeChatSocket(1),
    );
    buffers(&mut app, "relay", vec![matrix_room(50)]);
    snapshot(
        &mut app,
        "relay",
        50,
        vec![line(
            91,
            "Earlier",
            json!(["matrix_id_$chosen:example.org"]),
        )],
    );
    app.select_buffer("relay/50".into());
    requests.lock().unwrap().clear();
    app.send_current_message();
    assert!(requests.lock().unwrap().is_empty());
    assert_eq!(app.input_text, body);
    assert_eq!(
        app.fork.reply.as_ref().unwrap().reason(&app),
        Some(crate::fork::matrix::send::REPLACED)
    );

    let mut single_line_room = live_matrix_room(50);
    single_line_room["input_multiline"] = json!(false);
    buffers(&mut app, "relay", vec![single_line_room]);
    app.send_current_message();
    assert!(requests.lock().unwrap().is_empty());
    assert_eq!(app.input_text, body);
    assert!(app
        .fork
        .reply
        .as_ref()
        .unwrap()
        .reason(&app)
        .unwrap()
        .contains("multiline"));

    buffers(&mut app, "relay", vec![live_matrix_room(50)]);
    app.input_text = "  ".into();
    app.send_current_message();
    assert!(requests.lock().unwrap().is_empty());
    assert!(app.fork.reply.is_some());
    assert_eq!(app.input_text, "  ");

    app.input_text = body.into();
    app.send_current_message();
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send(
            "50".into(),
            format!("/reply $chosen:example.org {body}")
        )]
    );
    assert_eq!(app.command_history.back().unwrap(), body);
    assert!(app.typing_submitted);
    assert!(app.input_text.is_empty());
    assert!(app.fork.reply.is_none());
}

#[test]
fn reply_paste_and_enter_stay_in_the_room_composer() {
    let ctx = egui::Context::default();
    let (mut app, requests) = irc_capture(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
        ctx.clone(),
    )));
    room_with_events(&mut app);
    app.select_buffer("relay/5".into());
    app.fork.reply = capture(&mut app, "relay/5", 0);
    app.focus_input = true;
    app.update_check = false;
    app.show_inline_images = false;
    app.show_link_previews = false;
    let render = |app: &mut WeeChatApp, events| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 900.0),
                )),
                events,
                ..Default::default()
            },
            |ui| eframe::App::ui(app, ui, &mut eframe::Frame::_new_kittest()),
        );
        output.textures_delta.clear();
    };
    requests.lock().unwrap().clear();
    render(&mut app, vec![]);
    let body = "$one /slash \"quotes\"\n/second";
    render(&mut app, vec![egui::Event::Paste(body.into())]);
    assert!(app.pending_paste.is_none());
    assert_eq!(app.input_text, body);
    assert!(requests.lock().unwrap().is_empty());
    render(
        &mut app,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert_eq!(
        *requests.lock().unwrap(),
        [Request::Send(
            "5".into(),
            format!("/reply $chosen:example.org {body}")
        )]
    );
}

#[tokio::test]
async fn reply_reconnect_after_enqueue_keeps_draft_and_retry_writes_once() {
    use crate::fork::matrix::replies::tick;
    use tokio_tungstenite::tungstenite::Message;

    let (mut app, batches, session) = super::ui::capture_matrix_batches(app());
    room_with_events(&mut app);
    app.select_buffer("relay/5".into());
    app.fork.reply = capture(&mut app, "relay/5", 0);
    let body = "Keep this\nand /this";
    app.input_text = body.into();

    app.send_current_message();
    app.send_current_message();
    assert_eq!(batches.lock().unwrap().len(), 1);
    let stale = batches.lock().unwrap().pop().unwrap();
    let mut wire = Vec::new();
    let mut sink = futures_util::sink::unfold(&mut wire, |wire: &mut Vec<_>, frame| {
        let Message::Text(text) = frame else {
            panic!("expected relay input")
        };
        wire.push(serde_json::from_str::<serde_json::Value>(&text).unwrap());
        std::future::ready(Ok(wire))
    });
    session.store(2, std::sync::atomic::Ordering::Relaxed);
    stale.write(2, &mut sink).await.unwrap();
    tick(&mut app, None);
    assert_eq!(app.input_text, body);
    assert!(app
        .fork
        .reply
        .as_ref()
        .unwrap()
        .reason(&app)
        .unwrap()
        .contains("reconnected"));

    app.send_current_message();
    assert!(
        batches.lock().unwrap().is_empty(),
        "old buffer map must not queue on the new socket"
    );
    app.handle_event("relay", crate::relay::backend::BackendEvent::Connected);
    app.handle_event(
        "relay",
        crate::relay::backend::BackendEvent::_WeeChatSocket(2),
    );
    buffers(&mut app, "relay", vec![live_matrix_room(50)]);
    snapshot(
        &mut app,
        "relay",
        50,
        vec![line(
            91,
            "Earlier",
            json!(["matrix_id_$chosen:example.org"]),
        )],
    );
    app.select_buffer("relay/50".into());
    app.send_current_message();
    let retry = batches.lock().unwrap().pop().unwrap();
    retry.write(2, &mut sink).await.unwrap();
    drop(sink);
    let request_id = wire[0]["request_id"].as_str().unwrap();
    dispatch(&mut app, "relay", json!({"request_id": request_id, "code": 200}));
    tick(&mut app, None);
    assert_eq!(
        wire,
        [json!({
            "request": "POST /api/input",
            "request_id": request_id,
            "body": {"buffer_id": 50, "command": format!("/reply $chosen:example.org {body}")},
        })]
    );
    assert!(batches.lock().unwrap().is_empty());
    assert!(app.input_text.is_empty());
}
