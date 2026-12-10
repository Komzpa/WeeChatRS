use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use egui::{Context, Event, Key, Pos2, Rect, Shape};
use serde_json::json;

use crate::{
    fork::{
        matrix::{history, replies, threads::OpenThread},
        ui::{composer, profile_card, row},
    },
    ui::{
        app::WeeChatApp,
        input::{input_id, set_cursor},
    },
};

use super::{fixtures::*, ui::capture_matrix_batches};

const ROOM: &str = "relay/7";

struct Chat {
    app: WeeChatApp,
    ctx: Context,
    frame: eframe::Frame,
    time: f64,
}

impl Chat {
    fn render(&mut self, key: Option<Key>, focused: bool) -> egui::FullOutput {
        self.time += 0.097;
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1366.0, 768.0))),
            focused,
            time: Some(self.time),
            ..Default::default()
        };
        if let Some(key) = key {
            input.events.push(Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let mut output = self.ctx.run_ui(input, |ui| {
            eframe::App::ui(&mut self.app, ui, &mut self.frame)
        });
        output.textures_delta.clear();
        output
    }

    fn assert_idle(&mut self, state: &str, label: &str, focused: bool) {
        self.assert_repaint_delay(state, label, focused, Duration::from_millis(500));
    }

    fn assert_repaint_delay(&mut self, state: &str, label: &str, focused: bool, minimum: Duration) {
        for _ in 0..8 {
            self.render(None, focused);
        }
        let delays = Arc::new(Mutex::new(Vec::new()));
        self.ctx.set_repaint_observer({
            let delays = delays.clone();
            move |info| delays.lock().unwrap().push(info.delay)
        });
        for _ in 0..8 {
            let output = self.render(None, focused);
            assert!(
                output
                    .shapes
                    .iter()
                    .any(|shape| painted(&shape.shape, label)),
                "{state}: missing {label}"
            );
        }
        let delays = delays.lock().unwrap();
        assert!(
            delays.iter().all(|delay| {
                // The focused upstream editor still schedules its caret blink.
                !delay.is_zero() && (focused || *delay >= minimum)
            }),
            "{state}: rapid repaint requests {delays:?}"
        );
    }

    fn scheduled_repaints(&mut self, state: &str, focused: bool) -> usize {
        let window = Duration::from_millis(2100);
        let end = Instant::now() + window;
        let mut wakes = 0;
        loop {
            let output = self.render(None, focused);
            let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            assert!(!delay.is_zero(), "{state} requested an immediate repaint");
            if delay >= end.saturating_duration_since(Instant::now()) {
                break;
            }
            std::thread::sleep(delay);
            wakes += 1;
        }
        eprintln!("{state}: {wakes} repaint wakeups in {} s", window.as_secs_f64());
        wakes
    }

    fn draft(&mut self, text: &str) {
        self.app.input_text = text.into();
        self.app.focus_input = true;
        self.render(None, true);
        let id = composer::input_id(&self.app, input_id());
        assert!(self.ctx.memory(|memory| memory.has_focus(id)));
        set_cursor(&self.ctx, id, text.chars().count());
    }
}

fn painted(shape: &Shape, label: &str) -> bool {
    match shape {
        Shape::Text(text) => text.galley.text().contains(label),
        Shape::Vec(shapes) => shapes.iter().any(|shape| painted(shape, label)),
        _ => false,
    }
}

#[test]
fn waiting_matrix_widgets_do_not_drive_repaint() {
    let ctx = Context::default();
    let (mut app, batches, _) = capture_matrix_batches(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    app.sync_read_weechat = false;
    app.emoji_rendering = false;
    app.show_link_previews = false;
    app.show_inline_images = false;
    app.available_fonts.clear();
    let mut room = live_matrix_room(7);
    room["last_read_line_id"] = json!(0);
    let mut replaced = matrix_room(10);
    replaced["name"] = json!("matrix.home.#retired:example.org");
    replaced["local_variables"]["room_id"] = json!("!retired:example.org");
    buffers(
        &mut app,
        "relay",
        vec![room, matrix_thread(8), irc_channel(9), replaced],
    );
    let root = matrix_backlog_line(
        0,
        "Room transcript",
        json!([
            "matrix_text",
            "matrix_id_$root:example.org",
            "matrix_sender_@alice:example.org",
            "nick_alice",
            "notify_none",
            "no_highlight"
        ]),
    );
    snapshot(&mut app, "relay", 7, vec![root.clone()]);
    snapshot(
        &mut app,
        "relay",
        8,
        vec![matrix_backlog_line(
            0,
            "Thread transcript",
            json!([
                "matrix_text",
                "matrix_id_$reply:example.org",
                "matrix_sender_@alice:example.org",
                "nick_alice",
                "notify_none",
                "no_highlight"
            ]),
        )],
    );
    snapshot(
        &mut app,
        "relay",
        9,
        vec![line(0, "IRC control", json!(["irc_privmsg"]))],
    );
    app.select_buffer_automatically(ROOM.into());
    app.selected_view_since = Some(Instant::now() - Duration::from_secs(31));
    let mut chat = Chat {
        app,
        ctx,
        frame: eframe::Frame::_new_kittest(),
        time: 0.0,
    };

    history::request_older(&mut chat.app, ROOM);
    chat.assert_idle("pending retained history", "Loading older messages…", false);
    assert_eq!(chat.scheduled_repaints("pending retained history", false), 0);
    dispatch(
        &mut chat.app,
        "relay",
        json!({
            "request_id": "_buffer_lines:7:1", "code": 200, "body": [root]
        }),
    );
    history::request_older(&mut chat.app, ROOM);
    chat.assert_idle(
        "pending Matrix history command",
        "Loading older messages…",
        false,
    );

    let key = chat
        .app
        .fork
        .matrix
        .buffer("relay/8")
        .unwrap()
        .thread_key(&"relay".into())
        .unwrap();
    chat.app.fork.thread = Some(OpenThread::new(key, "#room".into()));
    chat.assert_idle("open thread", "Thread transcript", false);

    let line = chat.app.buffer_by_id(ROOM).unwrap().messages[0].clone();
    chat.app.fork.profile_card =
        profile_card::from_line(&chat.app, Some(ROOM), &line, Pos2::new(620.0, 80.0));
    chat.assert_idle("open profile", "Member profile", false);
    chat.app.fork.profile_card = None;

    chat.draft("@ali");
    chat.assert_idle("open mention picker", "@alice:example.org", true);

    chat.app.fork.thread = None;
    chat.draft("/qu");
    chat.render(None, true);
    chat.render(Some(Key::Tab), true);
    assert_eq!(
        chat.app
            .remote_completion
            .as_ref()
            .map(|request| request.key.as_str()),
        Some("relay|input:1")
    );
    dispatch(
        &mut chat.app,
        "relay",
        json!({
            "request_id": "_completion:input:1", "code": 200,
            "body": {"context": "command", "position_replace": 1, "base_word": "qu",
                     "add_space": true, "list": ["qurl", "query"]}
        }),
    );
    chat.assert_idle("open command picker", "qurl", true);

    row::capture_menu(&mut chat.app, Some(ROOM), &line);
    chat.app.fork.reply =
        replies::ReplyTarget::from_row(&chat.app, chat.app.fork.row_menu.as_ref().unwrap());
    chat.assert_idle("pending reply target", "Replying to", false);
    chat.app.input_text = "Reply draft".into();
    chat.app.send_current_message();
    chat.assert_idle("pending reply write", "Sending Matrix reply…", false);
    assert_eq!(batches.lock().unwrap().len(), 1);

    chat.app.fork.previews = crate::fork::matrix::media::Cache::for_test().into();
    let mut tags = media_tags("mxc://example.org/idle-test")
        .as_array()
        .unwrap()
        .clone();
    tags.extend([json!("notify_none"), json!("no_highlight")]);
    event(
        &mut chat.app,
        "relay",
        "buffer_line_added",
        7,
        matrix_backlog_line(1, "Synthetic image", json!(tags)),
    );
    chat.app.show_inline_images = true;
    chat.assert_idle("pending Matrix image", "Loading Matrix image…", false);
    {
        let batches = batches.lock().unwrap();
        let downloads = |uri: &str| {
            batches
                .iter()
                .flat_map(|batch| &batch.commands)
                .filter(|command| command.starts_with(&format!("/matrix media download {uri} ")))
                .count()
        };
        assert_eq!(downloads("mxc://example.org/idle-test"), 1);
        assert_eq!(downloads("mxc://example.org/room-avatar"), 1);
    }

    chat.app.select_buffer("relay/9".into());
    chat.app.selected_view_since = Some(Instant::now() - Duration::from_secs(31));
    chat.assert_idle("IRC relay control", "IRC control", false);
    chat.app.select_buffer("relay/10".into());
    chat.app.selected_view_since = Some(Instant::now() - Duration::from_secs(31));
    chat.assert_idle("upgrade banner", "This Matrix room was upgraded.", false);
}
#[tokio::test]
async fn an_open_matrix_file_picker_wakes_only_when_it_returns() {
    use crate::fork::ui::{attach, composer::Intercept};
    use tokio::sync::{oneshot, Notify};

    let ctx = Context::default();
    let (mut app, batches, _) = capture_matrix_batches(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    app.available_fonts.clear();
    buffers(&mut app, "relay", vec![live_matrix_room(7), irc_channel(9)]);
    app.select_buffer_automatically(ROOM.into());
    app.selected_view_since = Some(Instant::now() - Duration::from_secs(31));
    let mut chat = Chat {
        app,
        ctx,
        frame: eframe::Frame::_new_kittest(),
        time: 0.0,
    };
    let (close, wait) = oneshot::channel();
    assert!(matches!(
        attach::start_with_picker(&mut chat.app, ROOM, &[], async {
            wait.await.unwrap();
            None
        }),
        Intercept::Handled
    ));
    chat.assert_repaint_delay(
        "open Matrix file picker",
        "Preparing attachment",
        false,
        Duration::from_secs(1),
    );
    assert_eq!(chat.scheduled_repaints("open Matrix file picker", false), 0);
    let repaint = Arc::new(Notify::new());
    chat.ctx.set_repaint_observer({
        let repaint = repaint.clone();
        move |info| {
            if info.delay.is_zero() {
                repaint.notify_one();
            }
        }
    });
    close.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(1), repaint.notified())
        .await
        .expect("closing the picker requests a frame even while the UI is idle");
    assert!(!chat
        .render(None, false)
        .shapes
        .iter()
        .any(|shape| painted(&shape.shape, "Preparing attachment")));
    assert!(batches.lock().unwrap().is_empty());

    assert!(matches!(
        attach::start_with_picker(&mut chat.app, "relay/9", &[], async {
            panic!("the Matrix picker must not run for IRC");
        }),
        Intercept::Pass
    ));
}

#[test]
fn waiting_avatar_and_inline_image_use_the_deadline_and_keep_their_placeholders() {
    use crate::fork::matrix::media::Cache;

    let ctx = Context::default();
    let (mut app, batches, _) = capture_matrix_batches(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    app.available_fonts.clear();
    app.show_inline_images = true;
    let mut room = live_matrix_room(7);
    room["local_variables"]["matrix_members_v1"] = json!("[]");
    buffers(&mut app, "relay", vec![room]);
    snapshot(
        &mut app,
        "relay",
        7,
        vec![matrix_backlog_line(
            1,
            "Synthetic inline image",
            media_tags("mxc://example.org/idle-inline"),
        )],
    );
    app.select_buffer_automatically(ROOM.into());
    app.selected_view_since = Some(Instant::now() - Duration::from_secs(31));
    app.fork.previews = Cache::for_test().into();
    let mut chat = Chat {
        app,
        ctx,
        frame: eframe::Frame::_new_kittest(),
        time: 0.0,
    };
    chat.assert_idle("pending avatar and image", "Loading Matrix image…", false);
    assert!(chat.scheduled_repaints("pending avatar and image receipts", false) <= 4);
    let paths = std::mem::take(&mut *batches.lock().unwrap())
        .into_iter()
        .map(|batch| {
            let fields: Vec<_> = batch.commands[0].split_whitespace().collect();
            assert_eq!(&fields[..3], ["/matrix", "media", "download"]);
            let path = fields[4].to_owned();
            batch.sent.send(Ok(())).unwrap();
            path
        })
        .collect::<Vec<_>>();
    assert_eq!(paths.len(), 2);
    chat.assert_repaint_delay(
        "relay accepted avatar and image",
        "Loading Matrix image…",
        false,
        Duration::from_secs(1),
    );
    assert_eq!(chat.scheduled_repaints("relay accepted avatar and image", false), 0);
    for (index, path) in paths.iter().enumerate() {
        event(
            &mut chat.app,
            "relay",
            "buffer_line_added",
            7,
            line(
                index as i64 + 10,
                &format!("matrix: Error writing media to {path}: synthetic failure"),
                json!([]),
            ),
        );
    }
    chat.assert_repaint_delay(
        "failed avatar and image",
        "synthetic failure",
        false,
        Duration::from_secs(1),
    );
    assert!(
        batches.lock().unwrap().is_empty(),
        "terminal errors stay failed"
    );
}
#[test]
fn focused_read_badge_clears_once_then_connected_matrix_chat_sleeps() {
    let ctx = Context::default();
    let (mut app, batches, _) = capture_matrix_batches(WeeChatApp::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
    ));
    app.update_check = false;
    app.sync_read_weechat = true;
    app.follow_weechat = false;
    app.show_inline_images = false;
    app.show_link_previews = false;
    app.available_fonts.clear();
    buffers(&mut app, "relay", vec![live_matrix_room(7), irc_channel(9)]);
    app.select_buffer_automatically(ROOM.into());
    app.selected_view_since = Some(Instant::now() - Duration::from_secs(31));
    event(
        &mut app,
        "relay",
        "buffer_line_added",
        7,
        line(
            1,
            "An unread Matrix row",
            json!([
                "matrix_text",
                "matrix_id_$idle:example.org",
                "matrix_sender_@alice:example.org",
                "nick_alice",
                "notify_message"
            ]),
        ),
    );
    let mut chat = Chat {
        app,
        ctx,
        frame: eframe::Frame::_new_kittest(),
        time: 0.0,
    };
    assert_eq!(chat.app.buffer_by_id(ROOM).unwrap().unread_count, 1);
    for _ in 0..5 {
        chat.render(None, false);
    }
    let editor = composer::input_id(&chat.app, input_id());
    chat.ctx.memory_mut(|memory| memory.surrender_focus(editor));
    let output = chat.render(None, true);
    let root = egui::ViewportId::ROOT;
    assert_eq!(output.viewport_output[&root].repaint_delay, Duration::ZERO);
    assert_eq!(chat.app.buffer_by_id(ROOM).unwrap().unread_count, 0);
    assert!(batches.lock().unwrap().is_empty());
    let after_settle = Instant::now() + Duration::from_secs(3);
    crate::fork::read_state::sync_tick(&mut chat.app, &chat.ctx, after_settle);
    {
        let mut captured = batches.lock().unwrap();
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].buffer_id, 7);
        assert_eq!(captured[0].commands, ["/buffer set hotlist -1"]);
        captured.clear();
    }
    for _ in 0..4 {
        chat.render(None, true);
    }
    assert_eq!(chat.scheduled_repaints("fully-read Matrix room", true), 0);
    assert_eq!(
        chat.render(None, true).viewport_output[&root].repaint_delay,
        Duration::from_secs(5)
    );

    crate::fork::read_state::sync_tick(&mut chat.app, &chat.ctx, after_settle);
    assert!(batches.lock().unwrap().is_empty());

    chat.app.select_buffer_automatically("relay/9".into());
    chat.app.selected_view_since = Some(Instant::now() - Duration::from_secs(31));
    for _ in 0..4 {
        chat.render(None, false);
    }
    assert_eq!(
        chat.render(None, false).viewport_output[&root].repaint_delay,
        Duration::from_secs(1)
    );
}
