use egui::{Context, Event, Id, Key, Modifiers, PointerButton, Pos2};
use serde_json::json;

use crate::{
    fork::{
        matrix::{replies::ReplyTarget, threads::OpenThread},
        ui::{composer, profile_card, row},
    },
    ui::{
        app::WeeChatApp,
        input::{input_id, set_cursor},
    },
};

use super::{
    fixtures::*,
    identity::{render_with_events, text},
    ui::capture_relay,
};

const ROOM: &str = "relay/7";

struct Chat {
    ctx: Context,
    app: WeeChatApp,
}

impl Chat {
    fn new() -> Self {
        let ctx = Context::default();
        let (mut app, _) = capture_relay(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
            ctx.clone(),
        )));
        app.update_check = false;
        app.emoji_rendering = false;
        app.show_inline_images = false;
        app.show_link_previews = false;
        app.available_fonts.clear();
        buffers(
            &mut app,
            "relay",
            vec![live_matrix_room(7), matrix_thread(8), irc_channel(9)],
        );
        for (id, event) in [(7, "$root:example.org"), (8, "$reply:example.org")] {
            snapshot(
                &mut app,
                "relay",
                id,
                vec![
                    matrix_backlog_line(
                        0,
                        "Reply target",
                        json!([
                            "matrix_text",
                            format!("matrix_id_{event}"),
                            "matrix_sender_@alice:example.org",
                            "nick_alice",
                            "notify_none",
                            "no_highlight"
                        ]),
                    ),
                    matrix_backlog_line(
                        1,
                        "Synthetic message",
                        json!([
                            "matrix_text",
                            "matrix_id_$another:example.org",
                            "matrix_sender_@alice:example.org",
                            "nick_alice",
                            "notify_none",
                            "no_highlight"
                        ]),
                    ),
                ],
            );
        }
        app.select_buffer(ROOM.into());
        let mut chat = Self { ctx, app };
        chat.frame(vec![]);
        chat
    }

    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        render_with_events(&self.ctx, &mut self.app, 1480.0, events)
    }

    fn key(&mut self, key: Key) -> egui::FullOutput {
        self.frame(vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }])
    }

    fn secondary_click(&mut self, pos: Pos2) {
        self.frame(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
    }

    fn editor(&self) -> Id {
        composer::input_id(&self.app, input_id())
    }

    fn draft(&mut self, value: &str) {
        self.app.input_text = value.into();
        self.app.focus_input = true;
        self.frame(vec![]);
        set_cursor(&self.ctx, self.editor(), value.chars().count());
    }

    fn profile(&mut self) {
        let line = self.app.buffer_by_id(ROOM).unwrap().messages[0].clone();
        self.app.fork.profile_card =
            profile_card::from_line(&self.app, Some(ROOM), &line, Pos2::new(580.0, 90.0));
        assert!(self.app.fork.profile_card.is_some());
    }

    fn reply(&mut self) {
        let line = self.app.buffer_by_id(ROOM).unwrap().messages[0].clone();
        row::capture_menu(&mut self.app, Some(ROOM), &line);
        self.app.fork.reply =
            ReplyTarget::from_row(&self.app, self.app.fork.row_menu.as_ref().unwrap());
        row::close_menu(&mut self.app);
        assert!(self.app.fork.reply.is_some());
    }

    fn assert_focus(&self, id: Id) {
        assert!(
            self.ctx.memory(|mem| mem.has_focus(id)),
            "lost focus of {id:?}"
        );
    }
}

#[test]
fn escape_dismisses_picker_then_context_menu_then_profile_then_reply() {
    let mut chat = Chat::new();
    chat.reply();
    chat.profile();
    chat.draft("@ali");
    assert!(text(&chat.frame(vec![]), "@alice:example.org").is_some());
    chat.key(Key::Escape);
    assert!(chat.app.fork.profile_card.is_some());
    assert!(chat.app.fork.reply.is_some());
    chat.assert_focus(chat.editor());

    chat.draft("preserve room draft");
    let output = chat.frame(vec![]);
    let row_text = text(&output, "Synthetic message").unwrap();
    chat.secondary_click(row_text.pos + row_text.galley.size() * 0.5);
    assert!(text(&chat.frame(vec![]), "Copy message").is_some());
    chat.key(Key::Escape);
    assert!(text(&chat.frame(vec![]), "Copy message").is_none());
    assert!(chat.app.fork.profile_card.is_some());
    assert!(chat.app.fork.reply.is_some());
    chat.assert_focus(chat.editor());

    let editor_rect = chat.ctx.read_response(chat.editor()).unwrap().rect;
    chat.secondary_click(editor_rect.center());
    assert!(egui::Popup::is_any_open(&chat.ctx));
    chat.key(Key::Escape);
    assert!(!egui::Popup::is_any_open(&chat.ctx));
    assert!(chat.app.fork.profile_card.is_some());
    assert!(chat.app.fork.reply.is_some());
    chat.assert_focus(chat.editor());

    chat.key(Key::Escape);
    assert!(chat.app.fork.profile_card.is_none());
    assert!(chat.app.fork.reply.is_some());
    chat.assert_focus(chat.editor());

    chat.key(Key::Escape);
    assert!(chat.app.fork.reply.is_none());
    assert_eq!(chat.app.input_text, "preserve room draft");
    chat.assert_focus(chat.editor());
}

#[test]
fn escape_returns_to_thread_composer_and_preserves_irc_fallback() {
    let mut chat = Chat::new();
    let key = chat
        .app
        .fork
        .matrix
        .buffer("relay/8")
        .unwrap()
        .thread_key(&"relay".into())
        .unwrap();
    let mut thread = OpenThread::new(key, "#room".into());
    thread.draft = "preserve thread draft".into();
    chat.app.fork.thread = Some(thread);
    chat.frame(vec![]);
    let editor = chat.app.fork.thread.as_ref().unwrap().composer_id.unwrap();
    chat.ctx.memory_mut(|mem| mem.request_focus(editor));
    chat.frame(vec![]);
    chat.profile();
    chat.ctx.memory_mut(|mem| mem.surrender_focus(editor));
    chat.frame(vec![]);
    chat.frame(vec![]);
    assert!(!chat.ctx.memory(|mem| mem.has_focus(editor)));
    chat.key(Key::Escape);
    assert!(chat.app.fork.profile_card.is_none());
    assert_eq!(
        chat.app.fork.thread.as_ref().unwrap().draft,
        "preserve thread draft"
    );
    chat.assert_focus(editor);

    chat.key(Key::Escape);
    assert!(chat.app.fork.thread.is_none());
    chat.assert_focus(chat.editor());
    chat.app.show_line("relay/8".into(), "0".into());
    assert_eq!(
        chat.app.fork.thread.as_ref().unwrap().draft,
        "preserve thread draft"
    );

    chat.app.fork.thread.as_mut().unwrap().draft.clear();
    chat.frame(vec![]);
    let empty = chat.app.fork.thread.as_ref().unwrap().composer_id.unwrap();
    chat.ctx.memory_mut(|mem| mem.request_focus(empty));
    chat.frame(vec![]);
    chat.assert_focus(empty);
    chat.key(Key::Escape);
    assert!(chat.app.fork.thread.is_none());
    chat.assert_focus(chat.editor());

    chat.app.select_buffer("relay/9".into());
    chat.draft("preserve IRC draft");
    chat.app.show_connection_log = true;
    chat.key(Key::Escape);
    assert!(!chat.app.show_connection_log);
    assert_eq!(chat.app.input_text, "preserve IRC draft");
}

#[test]
fn escape_gives_the_switcher_priority_over_the_picker_and_preserves_draft() {
    let mut chat = Chat::new();
    chat.reply();
    chat.profile();
    chat.draft("@ali");
    chat.frame(vec![]);
    assert!(chat.app.fork.mention_picker.is_open());

    chat.app.quick_switcher.toggle();
    chat.frame(vec![]);
    assert!(chat.app.quick_switcher.open);
    chat.frame(vec![
        key_event(Key::Escape, Modifiers::NONE),
        key_event(Key::Enter, Modifiers::NONE),
    ]);
    assert!(!chat.app.quick_switcher.open);
    assert!(chat.app.fork.profile_card.is_some());
    assert!(chat
        .app
        .fork
        .reply
        .as_ref()
        .is_some_and(|reply| !reply.is_sending()));
    assert_eq!(chat.app.input_text, "@ali");
    chat.frame(vec![]);
    assert!(chat.app.fork.mention_picker.is_open());

    let shortcut = crate::ui::keybinds::SerdeModifiers {
        command: true,
        ..Default::default()
    }
    .to_egui();
    chat.frame(vec![
        key_event(Key::P, shortcut),
        key_event(Key::Escape, Modifiers::NONE),
    ]);
    assert!(!chat.app.quick_switcher.open);
    chat.frame(vec![]);
    assert!(chat.app.fork.mention_picker.is_open());
    chat.key(Key::Escape);
    chat.frame(vec![]);
    assert!(!chat.app.fork.mention_picker.is_open());
    assert!(chat.app.fork.profile_card.is_some());
    assert!(chat.app.fork.reply.is_some());
    assert_eq!(chat.app.input_text, "@ali");
}

fn key_event(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[path = "menu_ownership.rs"]
mod menu_ownership;

fn open_thread(chat: &mut Chat, draft: &str) -> Id {
    chat.app.show_line("relay/8".into(), "0".into());
    chat.app.fork.thread.as_mut().unwrap().draft = draft.into();
    chat.frame(vec![]);
    let editor = chat.app.fork.thread.as_ref().unwrap().composer_id.unwrap();
    chat.ctx.memory_mut(|memory| memory.request_focus(editor));
    chat.frame(vec![]);
    set_cursor(&chat.ctx, editor, draft.chars().count());
    editor
}

fn preedit(text: &str) -> Event {
    Event::Ime(egui::ImeEvent::Preedit {
        text: text.into(),
        active_range_chars: None,
    })
}

#[test]
fn escape_cancels_thread_preedit_before_dismissing_the_pane() {
    let mut chat = Chat::new();
    let editor = open_thread(&mut chat, "thread draft");
    chat.frame(vec![preedit("未確定")]);
    assert_eq!(chat.app.fork.thread.as_ref().unwrap().draft, "thread draft未確定");
    chat.key(Key::Escape);
    assert_eq!(chat.app.fork.thread.as_ref().unwrap().draft, "thread draft");
    chat.assert_focus(editor);
    chat.key(Key::Escape);
    assert!(chat.app.fork.thread.is_none());
    chat.app.show_line("relay/8".into(), "0".into());
    assert_eq!(chat.app.fork.thread.as_ref().unwrap().draft, "thread draft");
}

#[test]
fn escape_cancels_room_and_switcher_preedit_before_dismissing_controls() {
    let mut chat = Chat::new();
    chat.reply();
    chat.draft("room draft");
    chat.frame(vec![preedit("仮")]);
    assert_eq!(chat.app.input_text, "room draft仮");
    chat.frame(vec![preedit(""), key_event(Key::Escape, Modifiers::NONE)]);
    assert!(chat.app.fork.reply.is_some());
    assert_eq!(chat.app.input_text, "room draft");
    chat.assert_focus(chat.editor());

    chat.app.quick_switcher.toggle();
    for _ in 0..3 {
        chat.frame(vec![]);
    }
    let composing = chat.frame(vec![preedit("switcher preedit")]);
    assert!(composing.platform_output.ime.is_some(), "switcher editor must own IME");
    assert!(!composing.platform_output.ime.unwrap().should_interrupt_composition);
    assert!(text(&chat.frame(vec![]), "No matching buffers").is_some());
    let cancelled = chat.frame(vec![key_event(Key::Escape, Modifiers::NONE), preedit("")]);
    assert!(chat.app.quick_switcher.open);
    assert!(cancelled.platform_output.ime.is_some());
    assert!(text(&chat.frame(vec![]), "No matching buffers").is_none());
    chat.key(Key::Escape);
    assert!(!chat.app.quick_switcher.open);
    assert_eq!(chat.app.input_text, "room draft");
}

#[test]
fn escape_dismisses_thread_picker_and_room_reply_before_closing_thread() {
    let mut chat = Chat::new();
    chat.draft("room draft");
    let editor = open_thread(&mut chat, "");
    chat.frame(vec![Event::Text("@ali".into())]);
    assert!(chat.app.fork.thread_mention_picker.is_open());
    chat.key(Key::Escape);
    assert!(!chat.app.fork.thread_mention_picker.is_open());
    assert_eq!(chat.app.fork.thread.as_ref().unwrap().draft, "@ali");
    chat.assert_focus(editor);
    chat.key(Key::Escape);
    assert!(chat.app.fork.thread.is_none());
    assert_eq!(chat.app.input_text, "room draft");

    chat.app.show_line("relay/8".into(), "0".into());
    chat.reply();
    chat.key(Key::Escape);
    assert!(chat.app.fork.reply.is_none());
    assert_eq!(chat.app.fork.thread.as_ref().unwrap().draft, "@ali");
    assert_eq!(chat.app.input_text, "room draft");
    chat.key(Key::Escape);
    assert!(chat.app.fork.thread.is_none());
    chat.assert_focus(chat.editor());
}

#[cfg(target_os = "linux")]
#[test]
fn embedded_password_modal_gets_escape_before_the_room_reply() {
    const ISOLATED: &str = "WEECHAT_RS_TEST_EMBEDDED_PASSWORD_MODAL";
    if std::env::var_os(ISOLATED).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "fork::tests::escape::embedded_password_modal_gets_escape_before_the_room_reply"])
            .env(ISOLATED, "1")
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null/weechat-rs-test-wallet")
            .env_remove("XDG_CURRENT_DESKTOP")
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
        return;
    }

    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let mut chat = Chat::new();
        chat.ctx.set_embed_viewports(true);
        chat.app.profiles.push(crate::ui::app::ConnectionProfile {
            label: "Test connection".into(),
            ..Default::default()
        });
        chat.reply();
        chat.draft("Keep my reply");
        chat.app.open_connections(&chat.ctx);
        let click = |chat: &mut Chat, label: &str| {
            let output = chat.frame(vec![]);
            let pos = text(&output, label).unwrap_or_else(|| panic!("missing {label}"))
                .visual_bounding_rect().center();
            for pressed in [true, false] {
                chat.frame(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
                ]);
            }
        };
        chat.frame(vec![]);
        click(&mut chat, "Connect");
        let enter_password = "Enter password for this session…";
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while text(&chat.frame(vec![]), enter_password).is_none() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        }).await.expect("credential error must expose the session password action");
        click(&mut chat, enter_password);
        chat.frame(vec![]);
        assert!(text(&chat.frame(vec![]), "Connect for this session").is_some());

        chat.key(Key::Escape);
        assert!(chat.app.fork.reply.is_some(), "Escape cleared the reply behind the modal");
        assert_eq!(chat.app.input_text, "Keep my reply");
        assert!(text(&chat.frame(vec![]), "Connect for this session").is_none());

        chat.key(Key::Escape);
        assert!(chat.app.fork.reply.is_none(), "ordinary Escape must still dismiss a reply");
    });
}
