use egui::{Context, Event, Modifiers, Pos2, Rect, TouchPhase};
use serde_json::json;

use crate::ui::app::WeeChatApp;

use super::{
    fixtures::{buffers, event, irc_channel, line, live_matrix_room, snapshot},
    ui::{capture_relay_details, irc_capture, Request},
};

struct Chat {
    app: WeeChatApp,
    ctx: Context,
    frame: eframe::Frame,
    requests: std::sync::Arc<std::sync::Mutex<Vec<Request>>>,
}

impl Chat {
    fn new() -> Self {
        Self::with_relay(irc_capture)
    }

    fn with_relay(
        capture: fn(WeeChatApp) -> (WeeChatApp, std::sync::Arc<std::sync::Mutex<Vec<Request>>>),
    ) -> Self {
        let ctx = Context::default();
        let (mut app, requests) = capture(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
            ctx.clone(),
        )));
        let mut other = live_matrix_room(9);
        other["name"] = "matrix.home.#other:example.org".into();
        other["short_name"] = "#other".into();
        other["local_variables"]["room_id"] = "!other:example.org".into();
        buffers(
            &mut app,
            "relay",
            vec![irc_channel(7), live_matrix_room(8), other],
        );
        app.update_check = false;
        app.show_inline_images = false;
        app.show_link_previews = false;
        app.select_buffer("relay/8".into());
        for id in [7, 8, 9] {
            snapshot(
                &mut app,
                "relay",
                id,
                (1..=95).map(|index| retained_row(id, index)).collect(),
            );
        }
        let frame = eframe::Frame::_new_kittest();
        let mut chat = Self {
            app,
            ctx,
            frame,
            requests,
        };
        chat.render(vec![]);
        chat.render(vec![]);
        chat
    }

    fn render(&mut self, events: Vec<Event>) {
        self.render_output(events).drop_without_applying_deltas();
    }

    fn render_output(&mut self, events: Vec<Event>) -> egui::FullOutput {
        self.render_with_focus(events, true)
    }

    fn render_with_focus(&mut self, events: Vec<Event>, focused: bool) -> egui::FullOutput {
        self.ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1120.0, 660.0))),
                events,
                focused,
                ..Default::default()
            },
            |ui| eframe::App::ui(&mut self.app, ui, &mut self.frame),
        )
    }

    fn viewport(&self) -> (Rect, f32) {
        self.app.fork.send_reveal.viewport().unwrap()
    }

    fn scroll_up(&mut self, points: f32) {
        let (rect, previous) = self.viewport();
        self.render(vec![
            Event::PointerMoved(rect.center()),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, points),
                phase: TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            },
        ]);
        // Let egui's smoothed wheel input settle before the next send.
        for _ in 0..20 {
            self.render(vec![]);
        }
        assert!(
            self.viewport().1 < previous - 20.0,
            "wheel scroll moved the transcript"
        );
    }

    fn send(&mut self, message: &str) {
        self.app.input_text = message.into();
        self.app.send_current_message();
    }

    fn echo(&mut self, buffer: i64, id: i64, text: &str, local: bool, displayed: bool) {
        let tag = if local {
            format!("matrix_echo_txn-{id}")
        } else {
            format!("matrix_id_$mirror-{id}:example.org")
        };
        let mut data = line(
            id,
            text,
            json!([
                "matrix_text",
                tag,
                "matrix_sender_@alice:example.org",
                "nick_alice",
                "prefix_nick_alice",
                "self_msg",
                "notify_none",
                "no_highlight",
            ]),
        );
        data["notify_level"] = json!(-1);
        data["displayed"] = json!(displayed);
        event(&mut self.app, "relay", "buffer_line_added", buffer, data);
        self.render(vec![]);
        self.render(vec![]);
    }
}

fn retained_row(buffer: i64, index: i64) -> serde_json::Value {
    let text = format!("Retained message {index}");
    if buffer == 7 {
        line(
            index,
            &text,
            json!(["irc_privmsg", "nick_alice", "notify_message"]),
        )
    } else {
        super::fixtures::matrix_backlog_line(
            index,
            &text,
            json!([
                "matrix_text",
                format!("matrix_id_${index}:example.org"),
                "matrix_sender_@alice:example.org",
                "nick_alice",
                "prefix_nick_alice",
                "notify_none",
                "no_highlight"
            ]),
        )
    }
}

#[test]
fn local_matrix_send_follows_bottom_before_any_echo_arrives() {
    let mut chat = Chat::new();
    chat.scroll_up(480.0);
    let scrolled = chat.viewport().1;
    chat.echo(8, 100, "unsolicited local echo", true, true);
    assert!((chat.viewport().1 - scrolled).abs() < 2.0);

    chat.send("message from this composer");
    assert!(chat.requests.lock().unwrap().contains(&Request::Send(
        "8".into(),
        "message from this composer".into()
    )));
    chat.render(vec![]);
    chat.render(vec![]);
    let bottom = chat.viewport().1;
    assert!(
        bottom > scrolled + 100.0,
        "send restored bottom-follow before an echo"
    );

    // Local echo is off. Only the authoritative Matrix event arrives.
    chat.echo(8, 101, "message from this composer", false, true);
    assert!(chat.viewport().1 > bottom);
}

#[test]
fn another_clients_identical_send_cannot_move_the_view_after_scrolling_up() {
    let mut chat = Chat::new();
    chat.send("same text");
    chat.render(vec![]);
    chat.render(vec![]);
    chat.scroll_up(200.0);
    let scrolled = chat.viewport().1;
    chat.echo(8, 100, "same text", true, true);
    chat.echo(8, 101, "same text", false, true);
    assert!((chat.viewport().1 - scrolled).abs() < 2.0);
}

#[test]
fn irc_relay_still_reconciles_one_echo_and_ignores_unsolicited_self_lines() {
    let mut chat = Chat::new();
    chat.app.select_buffer("relay/7".into());
    chat.render(vec![]);
    chat.render(vec![]);
    chat.scroll_up(300.0);
    let scrolled = chat.viewport().1;
    event(
        &mut chat.app,
        "relay",
        "buffer_line_added",
        7,
        line(
            100,
            "other device",
            json!(["irc_privmsg", "self_msg", "nick_my-nick"]),
        ),
    );
    chat.render(vec![]);
    assert!((chat.viewport().1 - scrolled).abs() < 2.0);

    chat.send("IRC message");
    let optimistic = chat
        .app
        .buffer_by_id("relay/7")
        .unwrap()
        .messages
        .back()
        .unwrap();
    assert!(
        optimistic.id.starts_with("pending-"),
        "IRC local echo was queued: {}",
        optimistic.id
    );
    event(
        &mut chat.app,
        "relay",
        "buffer_line_added",
        7,
        line(
            101,
            "IRC message",
            json!(["irc_privmsg", "self_msg", "nick_my-nick"]),
        ),
    );
    chat.render(vec![]);
    let messages = &chat.app.buffer_by_id("relay/7").unwrap().messages;
    let own: Vec<_> = messages
        .iter()
        .filter(|line| line.plain_message == "IRC message")
        .collect();
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].id, "101");
    chat.render(vec![]);
    assert!(
        chat.viewport().1 > scrolled + 100.0,
        "{} compared with {scrolled}",
        chat.viewport().1
    );
}

#[test]
fn long_irc_send_follows_bottom_without_an_optimistic_row() {
    let mut chat = Chat::new();
    chat.app.select_buffer("relay/7".into());
    chat.render(vec![]);
    chat.render(vec![]);
    chat.scroll_up(300.0);
    let scrolled = chat.viewport().1;
    let text = "x".repeat(401);
    chat.send(&text);
    assert!(chat
        .requests
        .lock()
        .unwrap()
        .contains(&Request::Send("7".into(), text.clone())));
    assert!(!chat
        .app
        .buffer_by_id("relay/7")
        .unwrap()
        .messages
        .iter()
        .any(|line| line.plain_message == text));
    chat.render(vec![]);
    chat.render(vec![]);
    assert!(chat.viewport().1 > scrolled + 100.0);
    event(
        &mut chat.app,
        "relay",
        "buffer_line_added",
        7,
        line(
            100,
            &text,
            json!(["irc_privmsg", "self_msg", "nick_my-nick"]),
        ),
    );
    chat.render(vec![]);
    assert!(chat.app.chat_positions["relay/7"].1);
}

#[test]
fn send_after_switching_to_a_previously_rendered_chat_follows_its_bottom() {
    let mut chat = Chat::new();
    chat.scroll_up(300.0);
    let scrolled = chat.viewport().1;
    chat.app.select_buffer("relay/9".into());
    chat.render(vec![]);
    chat.app.select_buffer("relay/8".into());
    chat.send("send before the reselected chat redraws");
    chat.render(vec![]);
    assert!(chat.viewport().1 > scrolled + 100.0);
}

#[test]
fn composer_send_draws_the_latest_messages_in_the_same_frame() {
    let mut chat = Chat::new();
    chat.scroll_up(480.0);
    chat.app.input_text = "send from the keyboard".into();
    chat.ctx
        .memory_mut(|memory| memory.request_focus(crate::fork::ui::composer::input_id(
            &chat.app,
            crate::ui::input::input_id(),
        )));
    chat.render(vec![]);
    let output = chat.render_output(vec![Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    let latest_visible = output.shapes.iter().any(|clipped| match &clipped.shape {
        egui::Shape::Text(text) => {
            text.galley.text() == "Retained message 95" && clipped.clip_rect.contains(text.pos)
        }
        _ => false,
    });
    output.drop_without_applying_deltas();
    let sent = chat
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(
            |request| matches!(request, Request::Send(_, text) if text == "send from the keyboard"),
        )
        .count();
    assert_eq!(sent, 1);
    assert!(
        latest_visible,
        "the first painted frame after Send shows the bottom of the chat"
    );
}

#[test]
fn room_send_resumes_follow_without_reading_an_unpainted_tail() {
    use super::fixtures::dispatch;
    use crate::fork::matrix::history;

    let mut chat = Chat::with_relay(capture_relay_details);
    chat.app.sync_read_weechat = true;
    chat.app.follow_weechat = true;
    chat.scroll_up(480.0);
    let scrolled = chat.viewport().1;
    chat.echo(8, 101, "Unseen room tail", false, true);
    assert_ne!(
        chat.app
            .buffer_by_id("relay/8")
            .unwrap()
            .last_read_id
            .as_deref(),
        Some("101")
    );
    chat.requests.lock().unwrap().clear();
    history::request_older(&mut chat.app, "relay/8");
    let Request::Snapshot(_, _, tag) = chat.requests.lock().unwrap().pop().unwrap() else {
        panic!("load older requested a tagged history snapshot");
    };

    chat.send("Return to live chat");
    assert_eq!(
        *chat.requests.lock().unwrap(),
        [Request::Send("8".into(), "Return to live chat".into()),]
    );
    let rows = (1..=101)
        .map(|index| retained_row(8, index))
        .collect::<Vec<_>>();
    dispatch(
        &mut chat.app,
        "relay",
        json!({"request_id": tag, "code": 200, "body": rows}),
    );
    assert!(
        !history::restoring_viewport(&chat.app, Some("relay/8")),
        "a history snapshot arriving after Send must not restore the former anchor"
    );
    for _ in 0..4 {
        chat.render_with_focus(vec![], false)
            .drop_without_applying_deltas();
    }
    assert!(chat.viewport().1 > scrolled + 100.0);
    assert_ne!(
        chat.app
            .buffer_by_id("relay/8")
            .unwrap()
            .last_read_id
            .as_deref(),
        Some("101")
    );
    assert!(!chat
        .requests
        .lock()
        .unwrap()
        .iter()
        .any(|request| matches!(request, Request::MarkRead(_))));

    chat.render(vec![]);
    assert_eq!(
        chat.app
            .buffer_by_id("relay/8")
            .unwrap()
            .last_read_id
            .as_deref(),
        Some("101")
    );
}
