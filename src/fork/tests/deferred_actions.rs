use serde_json::Value;

use crate::fork::ui::deferred::CompletionSender;
use crate::relay::backend::BackendEvent;

use super::{
    fixtures::{app, buffers, event, irc_channel},
    ui::{capture_relay, Request},
};

#[test]
fn relay_lifecycle_closes_a_paste_before_its_number_can_be_reused() {
    for lifecycle in ["disconnect", "reconnect", "close", "missing from list"] {
        let (mut app, _) = capture_relay(app());
        buffers(&mut app, "relay", vec![irc_channel(7), irc_channel(8)]);
        app.ask_about_paste("relay/7".into(), "first line\nsecond line".into());
        event(&mut app, "relay", "buffer_closed", 8, Value::Null);
        assert!(app.pending_paste.is_some(), "unrelated buffer");
        match lifecycle {
            "disconnect" => app.handle_event("relay", BackendEvent::Disconnected),
            "reconnect" => app.handle_event("relay", BackendEvent::Connected),
            "close" => event(&mut app, "relay", "buffer_closed", 7, Value::Null),
            _ => buffers(&mut app, "relay", vec![irc_channel(8)]),
        }
        buffers(&mut app, "relay", vec![irc_channel(7)]);
        assert!(app.pending_paste.is_none(), "{lifecycle}");
        assert!(app.paste_error.is_some(), "{lifecycle}");
    }
}

#[test]
fn a_late_background_result_cannot_post_to_a_reused_buffer() {
    let (mut app, requests) = capture_relay(app());
    app.update_check = false;
    buffers(&mut app, "relay", vec![irc_channel(7), irc_channel(8)]);
    let stale = "relay/7";
    let results = &app.fork.deferred;
    let np = CompletionSender::new(&app, app.np_tx.clone(), &results.np_results, stale);
    let sysinfo = CompletionSender::new(&app, app.sysinfo_tx.clone(), &results.sysinfo_results, stale);
    let share = CompletionSender::new(&app, app.file_share_tx.clone(), &results.share_results, stale);
    let current = "relay/8";
    let unaffected = CompletionSender::new(&app, app.sysinfo_tx.clone(), &results.sysinfo_results, current);

    event(&mut app, "relay", "buffer_closed", 7, Value::Null);
    buffers(&mut app, "relay", vec![irc_channel(7), irc_channel(8)]);
    np.send(Ok((stale.into(), "a song".into()))).unwrap();
    share.send(Ok((stale.into(), "https://files.example/stale".into()))).unwrap();
    // Workers may finish out of order.
    unaffected.send((current.into(), "still current".into())).unwrap();
    sysinfo.send((stale.into(), "the computer".into())).unwrap();
    requests.lock().unwrap().clear();
    egui::Context::default()
        .run_ui(egui::RawInput::default(), |ui| {
            eframe::App::ui(&mut app, ui, &mut eframe::Frame::_new_kittest());
        })
        .drop_without_applying_deltas();
    let sent: Vec<_> = requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| matches!(request, Request::Send(..)))
        .cloned()
        .collect();
    assert_eq!(sent, [Request::Send("8".into(), "still current".into())]);
}

fn dialog_frame(
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    mut show: impl FnMut(),
) -> egui::FullOutput {
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 900.0))),
            events,
            ..Default::default()
        },
        |_| show(),
    );
    output.textures_delta.clear();
    output
}

fn dialog_click(
    ctx: &egui::Context,
    pos: egui::Pos2,
    mut show: impl FnMut(),
) -> egui::FullOutput {
    let event = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    dialog_frame(ctx, vec![egui::Event::PointerMoved(pos), event(true)], &mut show)
        .drop_without_applying_deltas();
    dialog_frame(ctx, vec![event(false)], show)
}

fn assert_relay_dialog_cannot_confirm_after_reconnect(kind: &str) {
    use super::fixtures::dispatch;
    use super::identity::text;
    use serde_json::json;

    let (mut app, requests) = capture_relay(app());
    buffers(&mut app, "relay", vec![irc_channel(7)]);
    let ctx = egui::Context::default();
    if kind == "topic" {
        app.open_topic_editor("relay/7");
        dialog_frame(&ctx, vec![], || app.show_topic_editor(&ctx)).drop_without_applying_deltas();
        dialog_frame(&ctx, vec![egui::Event::Text(" modified".into())], || app.show_topic_editor(&ctx))
            .drop_without_applying_deltas();
    } else {
        app.opened_script_manager("relay/7");
        dispatch(&mut app, "relay", json!({
            "request_id": "_completion:script:downloads", "code": 200,
            "body": {"list": ["off", "on"]}
        }));
        dialog_frame(&ctx, vec![], || app.update_script_session(&ctx)).drop_without_applying_deltas();
    }
    let show = |app: &mut crate::ui::app::WeeChatApp| {
        if kind == "topic" { app.show_topic_editor(&ctx); }
        else { app.show_script_downloads_prompt(&ctx); }
    };
    dialog_frame(&ctx, vec![], || show(&mut app)).drop_without_applying_deltas();

    app.handle_event("relay", BackendEvent::Connected);
    app.handle_event("relay", BackendEvent::_WeeChatSocket(1));
    let mut replacement = irc_channel(7);
    replacement["name"] = json!("irc.libera.#different");
    buffers(&mut app, "relay", vec![replacement]);
    requests.lock().unwrap().clear();
    let output = dialog_frame(&ctx, vec![], || show(&mut app));
    let button = if kind == "topic" { "Save" } else { "Turn on downloads" };
    let label = text(&output, button).unwrap_or_else(|| panic!("missing {kind} button"));
    let pos = label.pos + label.galley.size() / 2.0;

    let output = dialog_click(&ctx, pos, || show(&mut app));
    assert!(requests.lock().unwrap().is_empty(), "{kind} addressed the new buffer");
    assert!(text(&output, "The original relay buffer closed, changed, or reconnected.").is_some()
        || text(&dialog_frame(&ctx, vec![], || show(&mut app)), "The original relay buffer closed, changed, or reconnected.").is_some());
}

#[test]
fn relay_dialogs_cannot_confirm_a_reused_topic_after_reconnect() {
    assert_relay_dialog_cannot_confirm_after_reconnect("topic");
}

#[test]
fn relay_dialogs_cannot_confirm_script_downloads_after_reconnect() {
    assert_relay_dialog_cannot_confirm_after_reconnect("script downloads");
}

#[test]
fn join_paste_cannot_edit_another_conversations_draft() {
    use super::{fixtures::live_matrix_room, identity::text};

    for matrix in [false, true] {
        let (mut app, requests) = capture_relay(app());
        let first = if matrix { live_matrix_room(5) } else { irc_channel(5) };
        let mut second = irc_channel(7);
        second["name"] = serde_json::json!("irc.libera.#different");
        buffers(&mut app, "relay", vec![first, second]);
        app.select_buffer("relay/5".into());
        app.ask_about_paste("relay/5".into(), "first line\nsecond line".into());
        app.select_buffer("relay/7".into());
        app.input_text = "B's draft".into();

        let ctx = egui::Context::default();
        let show = |app: &mut crate::ui::app::WeeChatApp| {
            app.show_paste_dialog(&ctx, egui::Color32::BLUE, egui::Color32::GRAY);
        };
        dialog_frame(&ctx, vec![], || show(&mut app)).drop_without_applying_deltas();
        let output = dialog_frame(&ctx, vec![], || show(&mut app));
        let label = text(&output, "Paste as one line").unwrap();
        let pos = label.pos + label.galley.size() / 2.0;
        requests.lock().unwrap().clear();
        dialog_click(&ctx, pos, || show(&mut app)).drop_without_applying_deltas();
        assert_eq!(app.input_text, "B's draft", "Matrix origin: {matrix}");
        assert!(app.paste_error.is_some());
        assert!(requests.lock().unwrap().is_empty());
    }
}

#[test]
fn first_actionable_frame_after_a_hidden_composer_can_send() {
    let ctx = egui::Context::default();
    let (mut app, requests) = capture_relay(crate::ui::app::WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    buffers(&mut app, "relay", vec![super::fixtures::live_matrix_room(5)]);

    // The frame hook can run while the window has no painted composer.
    dialog_frame(&ctx, vec![], || crate::fork::ui::frame_tick(&mut app, &ctx))
        .drop_without_applying_deltas();
    crate::fork::ui::attach::finish_frame(&mut app, &ctx);
    app.input_text = "First actionable frame".into();
    requests.lock().unwrap().clear();
    let send = |app: &mut crate::ui::app::WeeChatApp| {
        ctx.run_ui(egui::RawInput::default(), |ui| {
            crate::fork::ui::frame_tick(app, &ctx);
            crate::fork::ui::composer::strip(app, ui, None);
            app.send_current_message();
            crate::fork::ui::attach::finish_frame(app, &ctx);
        }).drop_without_applying_deltas();
    };
    send(&mut app);
    assert!(requests.lock().unwrap().contains(&Request::Send("5".into(), "First actionable frame".into())));
    assert!(app.input_text.is_empty());

    app.handle_event("relay", BackendEvent::Connected);
    app.handle_event("relay", BackendEvent::_WeeChatSocket(1));
    let room = super::fixtures::live_matrix_room(50);
    buffers(&mut app, "relay", vec![room]);
    app.select_buffer("relay/50".into());
    app.input_text = "First frame after reconnect".into();
    send(&mut app);
    assert!(requests.lock().unwrap().contains(&Request::Send("50".into(), "First frame after reconnect".into())));
    assert!(app.input_text.is_empty());
}

#[tokio::test]
async fn focused_thread_drop_stays_bound_during_a_same_frame_thread_rekey() {
    use crate::fork::matrix::threads::OpenThread;
    use std::{path::{Path, PathBuf}, sync::Arc};

    #[derive(Debug)]
    struct DropFile(PathBuf);
    impl egui::DroppedFile for DropFile {
        fn path(&self) -> &Path { &self.0 }
        fn bytes(&self) -> Result<Vec<u8>, String> { panic!("a stale drop must never read the file") }
    }

    let ctx = egui::Context::default();
    let (mut app, requests) = capture_relay(crate::ui::app::WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    let room = super::fixtures::live_matrix_room(5);
    let thread = super::fixtures::matrix_thread(6);
    buffers(&mut app, "relay", vec![room.clone(), thread.clone()]);
    app.select_buffer("relay/5".into());
    let key = app.fork.matrix.buffer("relay/6").unwrap().thread_key(&"relay".into()).unwrap();
    app.fork.thread = Some(OpenThread::new(key, "Thread".into()));
    let raw = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 900.0))),
        ..Default::default()
    };
    ctx.run_ui(raw(), |ui| eframe::App::ui(&mut app, ui, &mut eframe::Frame::_new_kittest()))
        .drop_without_applying_deltas();
    let editor = app.fork.thread.as_ref().unwrap().composer_id.unwrap();
    ctx.memory_mut(|memory| memory.request_focus(editor));

    let mut replacement = thread;
    replacement["local_variables"]["thread_root"] = serde_json::json!("$replacement:example.org");
    let response = serde_json::from_value(serde_json::json!({
        "request_id": "_list_buffers", "code": 200, "body": [room, replacement]
    })).unwrap();
    app.shared_event_tx.send(("relay".into(), BackendEvent::_WeeChat(response))).unwrap();
    requests.lock().unwrap().clear();
    let input = egui::RawInput {
        dropped_files: vec![Arc::new(DropFile(PathBuf::from("no-file-should-be-opened.txt")))],
        ..raw()
    };
    ctx.run_ui(input, |ui| eframe::App::ui(&mut app, ui, &mut eframe::Frame::_new_kittest()))
        .drop_without_applying_deltas();
    assert_eq!(
        app.fork.matrix.buffer("relay/6").unwrap().thread_root.as_deref(),
        Some("$replacement:example.org")
    );
    assert!(!app.fork.attachments.in_progress());
    assert!(!app.file_share_uploading);
    assert!(!requests.lock().unwrap().iter().any(|request| matches!(request, Request::Send(..))));
}
