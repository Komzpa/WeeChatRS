use std::sync::{Arc, Mutex};

use egui::{Context, Event, Key, Modifiers, Pos2, Rect, Shape};
use serde_json::json;

use crate::ui::{
    app::WeeChatApp,
    input::{input_id, set_cursor},
};

use super::{
    fixtures::{buffers, dispatch, irc_channel, live_matrix_room},
    ui::{irc_capture, Request},
};

struct Chat {
    app: WeeChatApp,
    ctx: Context,
    frame: eframe::Frame,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Chat {
    fn new() -> Self {
        let ctx = Context::default();
        let (mut app, requests) = irc_capture(WeeChatApp::new(
            &eframe::CreationContext::_new_kittest(ctx.clone()),
        ));
        buffers(&mut app, "relay", vec![irc_channel(7), live_matrix_room(8)]);
        app.update_check = false;
        app.show_inline_images = false;
        app.show_link_previews = false;
        app.select_buffer("relay/8".into());
        let frame = eframe::Frame::_new_kittest();
        let mut chat = Self {
            app,
            ctx,
            frame,
            requests,
        };
        chat.render(None);
        chat.requests.lock().unwrap().clear();
        chat
    }

    fn render(&mut self, key: Option<Key>) -> egui::FullOutput {
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1200.0, 900.0))),
            ..Default::default()
        };
        if let Some(key) = key {
            input.events.push(Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
        }
        let mut output = self.ctx.run_ui(input, |ui| {
            eframe::App::ui(&mut self.app, ui, &mut self.frame)
        });
        output.textures_delta.clear();
        output
    }

    fn editor_id(&self) -> egui::Id {
        crate::fork::ui::composer::input_id(&self.app, input_id())
    }

    fn request(&mut self, text: &str, caret: usize) {
        self.app.input_text = text.to_owned();
        self.render(None); // Install the focused editor's Tab lock.
        assert!(self.ctx.memory(|mem| mem.has_focus(self.editor_id())));
        set_cursor(&self.ctx, self.editor_id(), caret);
        self.render(Some(Key::Tab));
    }

    fn reply(
        &mut self,
        conn: &str,
        seq: u64,
        context: &str,
        position: usize,
        base: &str,
        words: &[&str],
    ) {
        dispatch(
            &mut self.app,
            conn,
            json!({
                "request_id": format!("_completion:input:{seq}"),
                "code": 200, "body": {"context": context, "position_replace": position,
                    "base_word": base, "add_space": true, "list": words},
            }),
        );
    }
}

fn painted(output: &egui::FullOutput, text: &str) -> bool {
    fn contains(shape: &Shape, text: &str) -> bool {
        match shape {
            Shape::Text(shape) => shape.galley.text() == text,
            Shape::Vec(shapes) => shapes.iter().any(|shape| contains(shape, text)),
            _ => false,
        }
    }
    output
        .shapes
        .iter()
        .any(|shape| contains(&shape.shape, text))
}

#[test]
fn native_command_completion_keeps_the_slash_and_adds_a_space() {
    let mut chat = Chat::new();
    chat.request("/qu", 3);
    assert_eq!(
        *chat.requests.lock().unwrap(),
        [Request::Complete("8".into(), "/qu".into(), 3)]
    );
    chat.reply("relay", 1, "command", 1, "qu", &["qurl", "query"]);
    chat.render(None);
    assert!(painted(&chat.render(None), "query"));
    assert_eq!(chat.app.input_text, "/qu");
    chat.render(Some(Key::ArrowDown));
    chat.render(Some(Key::Enter));
    assert_eq!(chat.app.input_text, "/qurl ");
    assert_eq!(
        chat.requests.lock().unwrap().len(),
        1,
        "Enter accepted without sending"
    );
}

#[test]
fn native_argument_completion_replaces_only_the_server_selected_word() {
    let mut chat = Chat::new();
    let input = "/msg #Я猫😺 #поsuffix trailing";
    let end = "/msg #Я猫😺 #по".chars().count();
    chat.request(input, end);
    assert_eq!(
        *chat.requests.lock().unwrap(),
        [Request::Complete("8".into(), input.into(), end)]
    );

    chat.reply(
        "another-relay",
        1,
        "command_arg",
        "/msg #Я猫😺 ".len(),
        "#поsuffix",
        &["#wrong"],
    );
    assert!(!painted(&chat.render(None), "#wrong"));
    chat.reply(
        "relay",
        1,
        "command_arg",
        "/msg #Я猫😺 ".len(),
        "#поsuffix",
        &["#помощь", "#порт"],
    );
    chat.render(None);
    assert!(painted(&chat.render(None), "#порт"));
    chat.render(Some(Key::ArrowDown));
    chat.render(Some(Key::Tab));
    assert_eq!(chat.app.input_text, "/msg #Я猫😺 #порт suffix trailing");
    let cursor = egui::text_edit::TextEditState::load(&chat.ctx, chat.editor_id())
        .unwrap()
        .cursor
        .char_range()
        .unwrap()
        .primary
        .index
        .0;
    assert_eq!(cursor, "/msg #Я猫😺 #порт ".chars().count());
}

#[test]
fn replies_for_a_changed_caret_text_or_buffer_do_not_open_the_picker() {
    let mut chat = Chat::new();
    for seq in 1..=3 {
        chat.request("/qu", 3);
        assert_eq!(
            chat.requests
                .lock()
                .unwrap()
                .iter()
                .filter(|request| matches!(request, Request::Complete(..)))
                .count(),
            seq as usize
        );
        match seq {
            1 => set_cursor(&chat.ctx, chat.editor_id(), 2),
            2 => chat.app.input_text = "/qa".into(),
            _ => chat.app.select_buffer("relay/7".into()),
        }
        chat.reply("relay", seq, "command", 1, "qu", &["query"]);
        chat.render(None);
        assert!(!painted(&chat.render(None), "query"));
        if seq == 3 {
            assert!(chat.app.input_text.is_empty());
            chat.app.select_buffer("relay/8".into());
        }
        assert_eq!(chat.app.input_text, if seq == 2 { "/qa" } else { "/qu" });
    }
    dispatch(
        &mut chat.app,
        "relay",
        json!({
            "request_id": "_completion:script:other-consumer", "code": 200,
            "body": {"context": "command_arg", "base_word": "list", "list": ["list"]},
        }),
    );
    assert!(chat
        .app
        .completion_replies
        .contains_key("relay|script:other-consumer"));
}

#[test]
fn command_picker_includes_the_clients_local_commands() {
    let mut chat = Chat::new();
    chat.request("/sh", 3);
    chat.reply("relay", 1, "command", 1, "sh", &["shutdown"]);
    chat.render(None);
    let popup = chat.render(None);
    assert!(painted(&popup, "share"));
    assert!(painted(&popup, "shutdown"));
    chat.render(Some(Key::Tab));
    assert_eq!(chat.app.input_text, "/share ");
}

#[test]
fn escape_dismisses_the_picker_and_leaves_focus_in_the_composer() {
    let mut chat = Chat::new();
    chat.request("/qu", 3);
    chat.reply("relay", 1, "command", 1, "qu", &["query"]);
    chat.render(None);
    assert!(painted(&chat.render(None), "query"));
    assert!(!painted(&chat.render(Some(Key::Escape)), "query"));
    assert!(chat.ctx.memory(|mem| mem.has_focus(chat.editor_id())));
}

#[test]
fn replies_expire_even_if_the_frame_has_not_run_since_the_deadline() {
    let mut chat = Chat::new();
    chat.request("/qu", 3);
    chat.app.fork.command_picker.expire_request();
    chat.reply("relay", 1, "command", 1, "qu", &["query"]);
    assert!(!chat.app.completion_replies.contains_key("relay|input:1"));
    assert!(!painted(&chat.render(None), "query"));
    chat.request("/qu", 3);
    chat.reply("relay", 2, "command", 1, "qu", &["query"]);
    chat.render(None);
    assert!(painted(&chat.render(None), "query"));
}

#[test]
fn tab_still_completes_nicks_in_an_irc_relay_channel() {
    let mut chat = Chat::new();
    chat.app.select_buffer("relay/7".into());
    dispatch(
        &mut chat.app,
        "relay",
        json!({
            "request_id": "_nicks:7", "code": 200,
            "body": {"name": "root", "groups": [], "nicks": [{"name": "Alice", "visible": true}]},
        }),
    );
    chat.render(None); // Apply the focus requested when selecting a different chat.
    chat.requests.lock().unwrap().clear();
    chat.request("Al", 2);
    assert_eq!(chat.app.input_text, "Alice: ");
    assert!(chat.requests.lock().unwrap().is_empty());
}

#[test]
fn picker_yields_to_reply_and_room_image_preview() {
    use crate::fork::{matrix::replies::ReplyTarget, ui::row::MenuTarget};

    let mut chat = Chat::new();
    super::fixtures::snapshot(
        &mut chat.app,
        "relay",
        8,
        vec![super::fixtures::matrix_backlog_line(
            10,
            "Quoted message",
            json!([
                "matrix_text",
                "matrix_id_$quoted:example.org",
                "matrix_sender_@alice:example.org",
                "notify_none",
                "no_highlight"
            ]),
        )],
    );
    chat.request("/qu", 3);
    chat.reply("relay", 1, "command", 1, "qu", &["query"]);
    chat.render(None);
    assert!(painted(&chat.render(None), "query"));

    chat.app.fork.reply = ReplyTarget::from_row(
        &chat.app,
        &MenuTarget {
            buffer_id: "relay/8".into(),
            line_id: "10".into(),
            event: chat.app.fork.matrix.event_key("relay/8", "10"),
        },
    );
    assert!(chat.app.fork.reply.is_some());
    assert!(!painted(&chat.render(None), "query"));
    chat.requests.lock().unwrap().clear();
    chat.request("/qu", 3);
    assert!(chat.requests.lock().unwrap().is_empty());

    chat.app.fork.reply = None;
    chat.render(None);
    let screenshot = egui::ColorImage::filled([2, 2], egui::Color32::GREEN);
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1200.0, 900.0))),
        events: vec![Event::PasteImage(Arc::new(screenshot))],
        ..Default::default()
    };
    chat.ctx
        .run_ui(input, |ui| {
            eframe::App::ui(&mut chat.app, ui, &mut chat.frame);
        })
        .drop_without_applying_deltas();
    let name = chat.app.buffer_by_id("relay/8").unwrap().full_name.clone();
    assert!(painted(
        &chat.render(None),
        &format!("Paste image into {name}")
    ));
    chat.request("/qu", 3);
    assert!(chat.requests.lock().unwrap().is_empty());
}
