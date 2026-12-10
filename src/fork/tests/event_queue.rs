use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::sync::mpsc;

use crate::{relay::backend::BackendEvent, ui::app::spawn_event_forwarder_for_test};

use super::fixtures::{buffers, irc_channel, line, matrix_room, snapshot};

#[tokio::test]
async fn relay_queue_wakes_on_forward_and_after_a_nonempty_drain() {
    let ctx = egui::Context::default();
    let mut app =
        crate::ui::app::WeeChatApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    app.update_check = false;
    app.show_buffers = false;
    buffers(
        &mut app,
        "relay",
        vec![matrix_room(7), irc_channel(8), irc_channel(9)],
    );
    snapshot(
        &mut app,
        "relay",
        9,
        vec![line(
            90,
            "fixed layout",
            json!(["irc_privmsg", "nick_alice"]),
        )],
    );
    app.selected_buffer_id = Some("relay/9".into());
    let mut frame = eframe::Frame::_new_kittest();
    let mut render = |app: &mut crate::ui::app::WeeChatApp| {
        ctx.run_ui(Default::default(), |ui| {
            eframe::App::ui(app, ui, &mut frame)
        })
        .drop_without_applying_deltas();
    };
    for _ in 0..5 {
        render(&mut app);
    }
    let repaints = Arc::new(Mutex::new(Vec::new()));
    ctx.set_repaint_observer({
        let repaints = repaints.clone();
        move |info| repaints.lock().unwrap().push(info.delay)
    });

    for _ in 0..5 {
        render(&mut app);
    }
    assert!(
        repaints.lock().unwrap().is_empty(),
        "layout must be idle before the drain"
    );
    let (tx, rx) = mpsc::unbounded_channel();
    for (buffer, tags) in [
        (
            7,
            json!([
                "matrix_text",
                "matrix_id_$e:example.org",
                "notify_none",
                "no_highlight"
            ]),
        ),
        (8, json!(["irc_privmsg", "notify_message", "nick_alice"])),
    ] {
        let mut body = line(buffer, "new message", tags);
        if buffer == 7 {
            body["notify_level"] = json!(-1);
        }
        tx.send(BackendEvent::_WeeChat(
            serde_json::from_value(json!({
                "event_name": "buffer_line_added", "buffer_id": buffer, "body": body,
            }))
            .unwrap(),
        ))
        .unwrap();
    }
    drop(tx);

    spawn_event_forwarder_for_test(&mut app, "relay", None, rx, &ctx);
    tokio::time::timeout(Duration::from_secs(1), async {
        while repaints.lock().unwrap().len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the relay forwarder should wake the UI after each event");
    assert_eq!(*repaints.lock().unwrap(), [Duration::ZERO; 2]);
    assert_eq!(app.event_rx.len(), 2);
    repaints.lock().unwrap().clear();

    render(&mut app);
    assert!(repaints.lock().unwrap().contains(&Duration::ZERO));
    assert!(app.event_rx.is_empty());
    assert_eq!(app.selected_buffer_id.as_deref(), Some("relay/9"));
    for buffer in ["relay/7", "relay/8"] {
        let messages = &app.buffer_by_id(buffer).unwrap().messages;
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].plain_message, "new message");
    }
    assert!(app.fork.matrix.line("relay/8", "8").is_none());
    repaints.lock().unwrap().clear();
    for _ in 0..8 {
        render(&mut app);
    }
    assert!(repaints.lock().unwrap().is_empty());
}

#[tokio::test]
async fn direct_backend_queue_wakes_and_goes_idle_after_drain() {
    let ctx = egui::Context::default();
    let mut app =
        crate::ui::app::WeeChatApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()));
    app.update_check = false;
    app.show_buffers = false;
    buffers(&mut app, "direct-irc", vec![irc_channel(7), irc_channel(8)]);
    app.selected_buffer_id = Some("direct-irc/7".into());
    let mut frame = eframe::Frame::_new_kittest();
    let mut render = |app: &mut crate::ui::app::WeeChatApp| {
        ctx.run_ui(Default::default(), |ui| {
            eframe::App::ui(app, ui, &mut frame)
        })
        .drop_without_applying_deltas();
    };
    for _ in 0..5 {
        render(&mut app);
    }
    let repaints = Arc::new(Mutex::new(Vec::new()));
    ctx.set_repaint_observer({
        let repaints = repaints.clone();
        move |info| repaints.lock().unwrap().push(info.delay)
    });
    let (tx, rx) = mpsc::unbounded_channel();
    spawn_event_forwarder_for_test(&mut app, "direct-irc", None, rx, &ctx);
    tx.send(BackendEvent::TopicChanged {
        buffer_id: "8".into(),
        topic: "Updated direct IRC topic".into(),
    })
    .unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while repaints.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(app.event_rx.len(), 1);
    repaints.lock().unwrap().clear();
    render(&mut app);
    assert!(repaints.lock().unwrap().contains(&Duration::ZERO));
    assert!(app.event_rx.is_empty());
    assert_eq!(
        app.buffer_by_id("direct-irc/8").unwrap().topic,
        "Updated direct IRC topic"
    );

    repaints.lock().unwrap().clear();
    for _ in 0..8 {
        render(&mut app);
    }
    assert!(
        repaints.lock().unwrap().is_empty(),
        "the empty queue must not schedule another frame"
    );
}

#[test]
fn matrix_room_with_open_thread_goes_idle_after_layout() {
    use crate::fork::matrix::threads::OpenThread;

    let ctx = egui::Context::default();
    let (mut app, _) = super::ui::capture_relay(crate::ui::app::WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    app.sync_read_weechat = false;
    let mut room = super::fixtures::live_matrix_room(7);
    room["last_read_line_id"] = json!(0);
    buffers(
        &mut app,
        "relay",
        vec![room, super::fixtures::matrix_thread(8)],
    );
    for (buffer, event) in [(7, "$root:example.org"), (8, "$comment:example.org")] {
        snapshot(
            &mut app,
            "relay",
            buffer,
            vec![super::fixtures::matrix_backlog_line(
                0,
                "Settled transcript",
                json!([
                    "matrix_text",
                    format!("matrix_id_{event}"),
                    "matrix_sender_@alice:example.org",
                    "nick_alice",
                    "notify_none",
                    "no_highlight"
                ]),
            )],
        );
    }
    app.selected_buffer_id = Some("relay/7".into());
    // The unread divider has already finished its timed transition.
    app.selected_view_since = Some(std::time::Instant::now() - Duration::from_secs(31));
    let key = app
        .fork
        .matrix
        .buffer("relay/8")
        .unwrap()
        .thread_key(&"relay".into())
        .unwrap();
    app.fork.thread = Some(OpenThread::new(key, "#room".into()));

    let mut frame = eframe::Frame::_new_kittest();
    let mut render = |app: &mut crate::ui::app::WeeChatApp| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1366.0, 768.0),
            )),
            focused: false,
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
        let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        output.drop_without_applying_deltas();
        delay
    };
    for _ in 0..8 {
        render(&mut app);
    }
    let thread = app.fork.thread.as_ref().unwrap();
    assert!(thread.composer_id.is_some());
    assert_eq!(thread.transcript.lines.len(), 1);

    let repaints = Arc::new(Mutex::new(Vec::new()));
    ctx.set_repaint_observer({
        let repaints = repaints.clone();
        move |info| repaints.lock().unwrap().push(info.delay)
    });
    for _ in 0..8 {
        assert_eq!(render(&mut app), Duration::from_secs(5));
    }
    let delays = repaints.lock().unwrap();
    assert_eq!(delays.as_slice(), &[Duration::from_secs(5); 8]);
}

#[tokio::test]
async fn replaced_relay_cannot_disconnect_the_successor_or_remove_its_buffers() {
    let ctx = egui::Context::default();
    let (mut app, _) = super::ui::capture_relay(crate::ui::app::WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    let (old_tx, old_rx) = mpsc::unbounded_channel();
    let old = app.connections[0]
        .client
        .relay_event_session()
        .unwrap()
        .clone();
    old.open();
    spawn_event_forwarder_for_test(&mut app, "relay", Some(old), old_rx, &ctx);

    app.connections.clear();
    let (mut app, requests) = super::ui::capture_relay(app);
    let (new_tx, new_rx) = mpsc::unbounded_channel();
    let new = app.connections[0]
        .client
        .relay_event_session()
        .unwrap()
        .clone();
    let generation = new.open();
    spawn_event_forwarder_for_test(&mut app, "relay", Some(new), new_rx, &ctx);
    new_tx.send(BackendEvent::Connected).unwrap();
    new_tx
        .send(BackendEvent::_WeeChatSocket(generation))
        .unwrap();
    new_tx
        .send(BackendEvent::_WeeChat(
            serde_json::from_value(json!({
                "request_id": "_list_buffers", "code": 200,
                "body": [super::fixtures::live_matrix_room(7), irc_channel(8)],
            }))
            .unwrap(),
        ))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while app.event_rx.len() < 3 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    old_tx.send(BackendEvent::Disconnected).unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while app.event_rx.len() < 4 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let mut frame = eframe::Frame::_new_kittest();
    ctx.run_ui(Default::default(), |ui| {
        eframe::App::ui(&mut app, ui, &mut frame)
    })
    .drop_without_applying_deltas();
    assert_eq!(app.connections[0].status, "Connected");
    assert!(app.fork.matrix.buffer("relay/7").is_some());
    assert_eq!(
        app.buffer_by_id("relay/8").unwrap().full_name,
        "relay/irc.libera.#channel"
    );
    app.select_buffer("relay/8".into());
    app.input_text = "hello after reconnect".into();
    app.send_current_message();
    assert!(requests.lock().unwrap().contains(&super::ui::Request::Send(
        "8".into(),
        "hello after reconnect".into(),
    )));
}
