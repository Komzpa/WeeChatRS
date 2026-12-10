use egui::{
    text::{CCursor, CCursorRange, CharIndex},
    text_edit::TextEditState,
    Context, Event, Id, Modifiers, PointerButton, Pos2, Rect, Shape, TextEdit, ViewportCommand,
};

use crate::fork::ui::edit_menu;

struct Editor {
    ctx: Context,
    id: Id,
    text: String,
    rect: Rect,
    other: Option<String>,
    draw_target: bool,
}

impl Editor {
    fn new(text: &str) -> Self {
        let ctx = Context::default();
        let id = Id::unique("edit-menu-test-field");
        edit_menu::install(&ctx);
        let mut editor = Self {
            ctx,
            id,
            text: text.into(),
            rect: Rect::NOTHING,
            other: None,
            draw_target: true,
        };
        editor.frame(vec![]);
        editor
    }

    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let mut output = self.ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(480.0, 340.0))),
                events,
                ..Default::default()
            },
            |ui| {
                if let Some(other) = &mut self.other {
                    edit_menu::show(ui, TextEdit::singleline(other), self.id.with("other"));
                }
                if self.draw_target {
                    let edit = edit_menu::show(ui, TextEdit::singleline(&mut self.text), self.id);
                    self.rect = edit.response.rect;
                }
            },
        );
        output.textures_delta.clear();
        output
    }

    fn select(&mut self, start: usize, end: usize) -> CCursorRange {
        self.ctx.memory_mut(|memory| memory.request_focus(self.id));
        let mut state = TextEditState::load(&self.ctx, self.id).unwrap();
        let range = CCursorRange::two(CCursor::new(start), CCursor::new(end));
        state.cursor.set_char_range(Some(range));
        state.store(&self.ctx, self.id);
        self.frame(vec![]);
        range
    }

    fn range(&self) -> CCursorRange {
        TextEditState::load(&self.ctx, self.id)
            .unwrap()
            .cursor
            .char_range()
            .unwrap()
    }

    fn click(&mut self, pos: Pos2, button: PointerButton) -> egui::FullOutput {
        let event = |pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![event(true)]);
        self.frame(vec![event(false)])
    }

    fn activate(&mut self, name: &str) -> egui::FullOutput {
        self.click(self.rect.center(), PointerButton::Secondary);
        let menu = self.frame(vec![]);
        let position = menu
            .shapes
            .iter()
            .find_map(|shape| find_text(&shape.shape, name))
            .unwrap_or_else(|| panic!("no menu item named {name}"));
        self.click(position, PointerButton::Primary)
    }
}

fn find_text(shape: &Shape, text: &str) -> Option<Pos2> {
    match shape {
        Shape::Text(shape) if shape.galley.text() == text => {
            Some(shape.pos + shape.galley.size() * 0.5)
        }
        Shape::Vec(shapes) => shapes.iter().find_map(|shape| find_text(shape, text)),
        _ => None,
    }
}

fn requested(output: &egui::FullOutput, command: ViewportCommand) -> bool {
    output.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .iter()
        .any(|cmd| *cmd == command)
}

#[test]
fn context_menu_selection_uses_character_offsets() {
    let mut editor = Editor::new("aб😺中z");
    editor.select(1, 4);
    editor.activate("Copy");
    assert!(editor.ctx.memory(|mem| mem.has_focus(editor.id)));
    assert_eq!(
        editor.range().as_sorted_char_range(),
        CharIndex(1)..CharIndex(4)
    );
    let clipboard = editor.frame(vec![]);
    assert!(clipboard
        .platform_output
        .commands
        .contains(&egui::OutputCommand::CopyText("б😺中".into())));

    let paste = editor.activate("Paste");
    assert!(requested(&paste, ViewportCommand::RequestPaste));
    editor.frame(vec![Event::Paste("🌍".into())]);
    assert_eq!(editor.text, "a🌍z");
    assert_eq!(editor.range().primary.index, CharIndex(2));
}

#[test]
fn secondary_click_keeps_the_existing_editor_selection() {
    let mut editor = Editor::new("copy this text");
    let selection = editor.select(0, 4);
    let at = editor.rect.center();
    editor.frame(vec![
        Event::PointerMoved(at),
        Event::PointerButton {
            pos: at,
            button: PointerButton::Secondary,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
    ]);
    assert_eq!(editor.range(), selection);
    editor.frame(vec![Event::PointerButton {
        pos: at,
        button: PointerButton::Secondary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    assert_eq!(editor.range(), selection);
}

#[test]
fn menu_dispatches_native_cut_and_editor_select_all_undo_redo() {
    let mut editor = Editor::new("delete me");
    editor.activate("Select All");
    editor.frame(vec![]);
    assert_eq!(
        editor.range().as_sorted_char_range(),
        CharIndex(0)..CharIndex(9)
    );
    editor.activate("Cut");
    assert!(editor.ctx.memory(|mem| mem.has_focus(editor.id)));
    assert_eq!(
        editor.range().as_sorted_char_range(),
        CharIndex(0)..CharIndex(9)
    );
    editor.frame(vec![]);
    assert!(editor.text.is_empty());

    editor.activate("Undo");
    editor.frame(vec![]);
    assert_eq!(editor.text, "delete me");
    editor.activate("Redo");
    editor.frame(vec![]);
    assert!(editor.text.is_empty());
}

#[test]
fn deferred_clipboard_actions_stay_with_the_clicked_editor_or_are_dropped() {
    let mut editor = Editor::new("target");
    editor.other = Some("other".into());
    editor.select(0, 3);
    let focus_other = |editor: &Editor| {
        editor.ctx.memory_mut(|memory| {
            memory.request_focus(editor.id.with("other"));
        })
    };
    editor.activate("Copy");
    focus_other(&editor);
    assert!(editor
        .frame(vec![])
        .platform_output
        .commands
        .contains(&egui::OutputCommand::CopyText("tar".into())));
    editor.activate("Cut");
    focus_other(&editor);
    editor.frame(vec![]);
    assert_eq!(editor.text, "get");
    editor.select(0, 1);
    editor.activate("Paste");
    focus_other(&editor);
    editor.frame(vec![Event::Paste("s".into())]);
    assert_eq!(editor.text, "set");

    editor.activate("Paste");
    editor.draw_target = false;
    focus_other(&editor);
    editor.frame(vec![Event::Paste("stale".into())]);
    editor.draw_target = true;
    editor.frame(vec![]);
    assert_eq!(editor.text, "set");
    assert_eq!(editor.other.as_deref(), Some("other"));
}

#[test]
fn addressed_composer_paste_runs_through_the_multiline_gate() {
    use super::ui::irc_capture;
    use crate::ui::app::WeeChatApp;

    let ctx = Context::default();
    let (mut app, _) = irc_capture(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
        ctx.clone(),
    )));
    app.update_check = false;
    app.input_text = "draft".into();
    let mut frame = eframe::Frame::_new_kittest();
    let mut render = |app: &mut WeeChatApp, events| {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 650.0))),
                events,
                ..Default::default()
            },
            |ui| eframe::App::ui(app, ui, &mut frame),
        )
    };
    render(&mut app, vec![]).drop_without_applying_deltas();
    let composer = render(&mut app, vec![]);
    let position = composer
        .shapes
        .iter()
        .find_map(|s| find_text(&s.shape, "draft"));
    composer.drop_without_applying_deltas();
    let position = position.expect("the composer painted the draft");
    let pointer = |pos, button, pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    };
    for pressed in [true, false] {
        render(
            &mut app,
            vec![pointer(position, PointerButton::Secondary, pressed)],
        )
        .drop_without_applying_deltas();
    }
    let menu = render(&mut app, vec![]);
    let paste = menu
        .shapes
        .iter()
        .find_map(|s| find_text(&s.shape, "Paste"))
        .unwrap();
    menu.drop_without_applying_deltas();
    render(&mut app, vec![Event::PointerMoved(paste)]).drop_without_applying_deltas();
    render(&mut app, vec![pointer(paste, PointerButton::Primary, true)])
        .drop_without_applying_deltas();
    let selected = render(
        &mut app,
        vec![pointer(paste, PointerButton::Primary, false)],
    );
    assert!(requested(&selected, ViewportCommand::RequestPaste));
    selected.drop_without_applying_deltas();

    render(&mut app, vec![Event::Paste("line one\nline two".into())])
        .drop_without_applying_deltas();
    assert!(
        app.pending_paste.is_some(),
        "the app shows the multiline confirmation"
    );
    assert_eq!(app.input_text, "draft");
}

#[test]
fn menu_paste_preserves_the_reply_editor_and_the_threads_image_destination() {
    use super::{
        fixtures::{buffers, live_matrix_room, matrix_backlog_line, matrix_thread, snapshot},
        ui::irc_capture,
    };
    use crate::fork::{
        matrix::{replies::ReplyTarget, threads::OpenThread},
        ui::row::MenuTarget,
    };
    use crate::ui::app::WeeChatApp;
    use serde_json::json;

    let ctx = Context::default();
    let (mut app, requests) = irc_capture(WeeChatApp::new(&eframe::CreationContext::_new_kittest(
        ctx.clone(),
    )));
    buffers(
        &mut app,
        "relay",
        vec![live_matrix_room(8), matrix_thread(9)],
    );
    app.select_buffer("relay/8".into());
    app.update_check = false;
    snapshot(
        &mut app,
        "relay",
        8,
        vec![matrix_backlog_line(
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
    app.fork.reply = ReplyTarget::from_row(
        &app,
        &MenuTarget {
            buffer_id: "relay/8".into(),
            line_id: "10".into(),
            event: app.fork.matrix.event_key("relay/8", "10"),
        },
    );
    assert!(app.fork.reply.is_some());
    app.input_text = "Room draft".into();
    let key = app
        .fork
        .matrix
        .buffer("relay/9")
        .unwrap()
        .thread_key(&"relay".into())
        .unwrap();
    let mut thread = OpenThread::new(key, "#room".into());
    thread.draft = "Thread draft".into();
    app.fork.thread = Some(thread);

    let width = std::cell::Cell::new(1200.0);
    let mut frame = eframe::Frame::_new_kittest();
    let mut render = |app: &mut WeeChatApp, events| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(width.get(), 780.0),
                )),
                events,
                ..Default::default()
            },
            |ui| eframe::App::ui(app, ui, &mut frame),
        );
        output.textures_delta.clear();
        output
    };
    let click = |render: &mut dyn FnMut(&mut WeeChatApp, Vec<Event>) -> egui::FullOutput,
                 app: &mut WeeChatApp,
                 pos: Pos2,
                 button: PointerButton| {
        render(app, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let out = render(
                app,
                vec![Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            );
            if !pressed {
                return out;
            }
        }
        unreachable!()
    };
    let find = |output: &egui::FullOutput, text: &str| {
        output.shapes.iter().find_map(|s| find_text(&s.shape, text))
    };
    let paste_menu = |render: &mut dyn FnMut(&mut WeeChatApp, Vec<Event>) -> egui::FullOutput,
                      app: &mut WeeChatApp,
                      witness: &str| {
        render(app, vec![]);
        let pos =
            find(&render(app, vec![]), witness).unwrap_or_else(|| panic!("missing {witness}"));
        click(render, app, pos, PointerButton::Secondary);
        let paste = find(&render(app, vec![]), "Paste").expect("composer edit menu");
        assert!(requested(
            &click(render, app, paste, PointerButton::Primary),
            ViewportCommand::RequestPaste
        ));
    };

    paste_menu(&mut render, &mut app, "Room draft");
    let pasted = "first line\nsecond line";
    render(&mut app, vec![Event::Paste(pasted.into())]);
    assert!(app.input_text.contains(pasted));
    assert!(app.pending_paste.is_none());
    assert!(app.fork.reply.is_some());

    let room_draft = app.input_text.clone();
    paste_menu(&mut render, &mut app, "Thread draft");
    requests.lock().unwrap().clear();
    let image = egui::ColorImage::filled([2, 2], egui::Color32::GREEN);
    render(
        &mut app,
        vec![Event::PasteImage(std::sync::Arc::new(image))],
    );
    let output = render(&mut app, vec![]);
    let target = app.buffer_by_id("relay/9").unwrap().full_name.clone();
    let preview = format!("Paste image into {target}");
    let label = find(&output, &preview).expect("thread image preview");
    let thread = find(&output, "Thread draft").expect("thread editor still painted");
    assert!((label.x - thread.x).abs() < 280.0);
    assert!(find(&output, "Send image").is_some());
    assert_eq!(app.input_text, room_draft);
    assert_eq!(app.fork.thread.as_ref().unwrap().draft, "Thread draft");
    assert!(app.fork.reply.is_some());
    assert!(
        requests.lock().unwrap().is_empty(),
        "preview waits for explicit Send"
    );

    width.set(400.0);
    let output = render(&mut app, vec![]);
    assert!(
        find(&output, &preview).is_some(),
        "the room exposes the preview while the thread pane is hidden"
    );
    assert!(app.fork.thread.as_ref().unwrap().composer_id.is_none());
    assert_eq!(app.fork.thread.as_ref().unwrap().draft, "Thread draft");

    width.set(1200.0);
    let output = render(&mut app, vec![]);
    assert!(find(&output, &preview).is_some());
    assert!(find(&output, "Send image").is_some());
}
