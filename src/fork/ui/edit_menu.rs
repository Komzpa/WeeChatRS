use std::sync::Arc;

use egui::{
    text::CCursorRange, text_edit::TextEditOutput, Context, Event, Id, Key, KeyboardShortcut,
    Modifiers, TextEdit, Ui, ViewportCommand, Widget,
};

fn pending_id() -> Id {
    Id::unique("fork-edit-menu-pending")
}

fn addressed_id() -> Id {
    Id::unique("fork-edit-menu-addressed")
}

#[derive(Clone)]
enum Action {
    Edit(Event),
    ReadClipboard,
}

type Pending = Option<(Id, Action, u64)>;
type Addressed = Option<(Id, Event)>;

#[derive(Clone, Copy)]
struct ImeEditor {
    id: Id,
    composing: bool,
}

fn ime_editor_id() -> Id {
    Id::unique("fork-ime-editor")
}

fn composition_update(event: &Event) -> Option<bool> {
    match event {
        Event::Ime(egui::ImeEvent::Preedit { text, .. }) if text != "\n" && text != "\r" => {
            Some(!text.is_empty())
        }
        Event::Ime(egui::ImeEvent::Commit(text)) if text != "\n" && text != "\r" => Some(false),
        _ => None,
    }
}

fn track_ime(ctx: &Context, id: Id) {
    if ctx.memory(|memory| memory.owns_ime_events(id)) {
        let update = ctx.input(|input| input.events.iter().rev().find_map(composition_update));
        ctx.data_mut(|data| {
            let previous = data.get_temp::<ImeEditor>(ime_editor_id());
            let composing = update.unwrap_or_else(|| {
                previous.is_some_and(|editor| editor.id == id && editor.composing)
            });
            data.insert_temp(ime_editor_id(), ImeEditor { id, composing });
        });
    } else {
        ctx.data_mut(|data| {
            if data.get_temp::<ImeEditor>(ime_editor_id()).is_some_and(|editor| editor.id == id) {
                data.remove::<ImeEditor>(ime_editor_id());
            }
        });
    }
}

pub(super) fn ime_claims_escape(ctx: &Context) -> bool {
    let Some(editor) = ctx.data(|data| data.get_temp::<ImeEditor>(ime_editor_id())) else {
        return false;
    };
    // egui can release keyboard focus on Escape before the app sees the key.
    if !ctx.memory(|memory| memory.focused().map_or_else(
        || memory.had_focus_last_frame(editor.id),
        |focused| focused == editor.id,
    )) {
        return false;
    }
    let update = ctx.input(|input| input.events.iter().rev().find_map(composition_update));
    if !editor.composing && update != Some(true) {
        return false;
    }
    ctx.memory_mut(|memory| {
        if !memory.has_focus(editor.id) {
            memory.request_focus(editor.id);
        }
        if update != Some(false) {
            memory.interrupt_ime();
        }
    });
    ctx.input_mut(|input| {
        input.consume_key(Modifiers::NONE, Key::Escape);
        if update != Some(false) {
            input.events.push(Event::Ime(egui::ImeEvent::Preedit {
                text: String::new(),
                active_range_chars: None,
            }));
        }
    });
    true
}

pub fn switcher_needs_focus(edit: &egui::Response) -> bool {
    !edit.has_focus()
        || !edit.ctx.data(|data| data.get_temp::<ImeEditor>(ime_editor_id()))
            .is_some_and(|editor| editor.id == edit.id && editor.composing)
}

pub fn install(ctx: &Context) {
    ctx.on_begin_pass(
        "fork edit menu",
        Arc::new(|ui| {
            let ctx = ui.ctx();
            let frame = ctx.cumulative_frame_nr();
            let pending = ctx.data_mut(|data| {
                let pending = data.get_temp::<Pending>(pending_id()).flatten()?;
                if pending.2 == frame {
                    return None; // The native paste command runs after all passes of this frame.
                }
                data.remove::<Pending>(pending_id());
                Some(pending)
            });
            let addressed = pending.and_then(|(id, action, _)| {
                let event = match action {
                    Action::Edit(event) => Some(event),
                    // The native integration appends the clipboard response
                    // to the viewport's events for the next pass.
                    Action::ReadClipboard => ctx.input_mut(|input| {
                        let index = input.events.iter().position(|event| {
                            matches!(event, Event::Paste(_) | Event::PasteImage(_))
                        })?;
                        Some(input.events.remove(index))
                    }),
                };
                event.map(|event| (id, event))
            });
            ctx.data_mut(|data| data.insert_temp(addressed_id(), addressed));
        }),
    );
}

fn take_action(ctx: &Context, id: Id, accepts: impl FnOnce(&Event) -> bool) -> Option<Event> {
    ctx.data_mut(|data| {
        let (target, event) = data.get_temp::<Addressed>(addressed_id()).flatten()?;
        if target != id || !accepts(&event) {
            return None;
        }
        data.remove::<Addressed>(addressed_id());
        Some(event)
    })
}

/// Feed a menu shortcut to the tracked editor before TextEdit handles it.
pub(super) fn feed_history_shortcut(ctx: &Context, id: Id) {
    if let Some(event) = take_action(ctx, id, |event| {
        matches!(event, Event::Key { key: Key::Z | Key::Y, pressed: true, modifiers, .. } if modifiers.command)
    }) {
        ctx.memory_mut(|memory| memory.request_focus(id));
        ctx.input_mut(|input| input.events.push(event));
    }
}

pub(super) fn discard_addressed_paste(ctx: &Context, id: Id) -> bool {
    ctx.data_mut(|data| {
        let paste = matches!(data.get_temp::<Addressed>(addressed_id()).flatten(),
            Some((target, Event::Paste(_) | Event::PasteImage(_))) if target == id);
        if paste {
            data.remove::<Addressed>(addressed_id());
        }
        paste
    })
}

/// Let the regular composer paste chain see the addressed action before
/// TextEdit. If it consumed the event (e.g. multiline paste), the widget
/// must not receive it again.
pub fn composer_paste(ctx: &Context, id: Id, gate: impl FnOnce()) {
    let previous_events = begin_composer_paste(ctx, id);
    gate();
    finish_composer_paste(ctx, id, previous_events);
}

pub fn begin_composer_paste(ctx: &Context, id: Id) -> Option<Vec<Event>> {
    let event = take_action(ctx, id, |_| true)?;
    ctx.memory_mut(|memory| memory.request_focus(id));
    Some(ctx.input_mut(|input| std::mem::replace(&mut input.events, vec![event])))
}

pub fn finish_composer_paste(ctx: &Context, id: Id, previous_events: Option<Vec<Event>>) {
    let Some(previous_events) = previous_events else { return };
    let remaining = ctx.input_mut(|input| std::mem::replace(&mut input.events, previous_events));
    if let Some(event) = remaining.into_iter().next() {
        ctx.data_mut(|data| data.insert_temp(addressed_id(), Some((id, event))));
    }
}

pub trait WithEditMenu<'a> {
    fn with_edit_menu(self) -> EditMenuWidget<'a, ()>;
    fn with_edit_menu_id<S: egui::AsIdSalt>(self, salt: S) -> EditMenuWidget<'a, S>;
}

pub struct EditMenuWidget<'a, S> {
    edit: TextEdit<'a>,
    salt: Option<S>,
}

impl<'a, S> EditMenuWidget<'a, S> {
    pub fn desired_width(mut self, width: f32) -> Self {
        self.edit = self.edit.desired_width(width);
        self
    }

    pub fn hint_text(mut self, hint: impl egui::IntoAtoms<'static>) -> Self {
        self.edit = self.edit.hint_text(hint);
        self
    }
}

impl<S: egui::AsIdSalt> Widget for EditMenuWidget<'_, S> {
    fn ui(self, ui: &mut Ui) -> egui::Response {
        let id = match self.salt {
            Some(salt) => ui.make_persistent_id(salt),
            None => {
                let id = ui.next_auto_id();
                ui.skip_ahead_auto_ids(1);
                id
            }
        };
        show(ui, self.edit, id).response.response
    }
}

impl<'a> WithEditMenu<'a> for TextEdit<'a> {
    fn with_edit_menu(self) -> EditMenuWidget<'a, ()> {
        EditMenuWidget { edit: self, salt: None }
    }

    fn with_edit_menu_id<S: egui::AsIdSalt>(self, salt: S) -> EditMenuWidget<'a, S> {
        EditMenuWidget { edit: self, salt: Some(salt) }
    }
}

pub fn show(ui: &mut Ui, edit: TextEdit<'_>, id: Id) -> TextEditOutput {
    let secondary = ui.input(|input| {
        input.pointer.button_pressed(egui::PointerButton::Secondary)
            || input
                .pointer
                .button_released(egui::PointerButton::Secondary)
    });
    let previous_selection = secondary
        .then(|| {
            egui::text_edit::TextEditState::load(ui.ctx(), id)?
                .cursor
                .char_range()
        })
        .flatten()
        .filter(|range| !range.is_empty());
    let ctx = ui.ctx().clone();
    let event_index = take_action(&ctx, id, |_| true).map(|event| {
        ctx.memory_mut(|memory| memory.request_focus(id));
        ctx.input_mut(|input| {
            let index = input.events.len();
            input.events.push(event);
            index
        })
    });
    track_ime(&ctx, id);
    let mut output = edit.id(id).show(ui);
    if let Some(index) = event_index {
        ctx.input_mut(|input| input.events.truncate(index));
    }
    let response = &output.response;
    if secondary && response.contains_pointer() {
        response.request_focus();
        let selection = previous_selection.or_else(|| {
            let pointer = ui.input(|input| input.pointer.interact_pos())?;
            let pointer = ui
                .ctx()
                .layer_transform_from_global(ui.layer_id())
                .map_or(pointer, |transform| transform * pointer);
            let relative = pointer - output.galley_pos + egui::vec2(output.galley.rect.left(), 0.0);
            Some(CCursorRange::one(output.galley.cursor_from_pos(relative)))
        });
        if let Some(selection) = selection {
            output.state.cursor.set_char_range(Some(selection));
            output.state.clone().store(ui.ctx(), response.id);
            output.cursor_range = Some(selection);
        }
    }

    let selection_id = id.with("edit-menu-selection");
    let menu_selection = ui
        .ctx()
        .data(|data| data.get_temp::<CCursorRange>(selection_id))
        .or_else(|| output.state.cursor.char_range());

    let mut activated = false;
    response.context_menu(|ui| {
        let selected = menu_selection.is_some_and(|range| !range.is_empty());
        let command = Modifiers::COMMAND;
        let redo = if ui.ctx().os().is_mac() {
            KeyboardShortcut::new(command | Modifiers::SHIFT, Key::Z)
        } else {
            KeyboardShortcut::new(command, Key::Y)
        };
        let actions = [
            ("Cut", Key::X, selected, Some(Action::Edit(Event::Cut))),
            ("Copy", Key::C, selected, Some(Action::Edit(Event::Copy))),
            ("Paste", Key::V, true, Some(Action::ReadClipboard)),
            ("Select All", Key::A, true, None),
            ("Undo", Key::Z, true, None),
            ("Redo", redo.logical_key, true, None),
        ];
        for (label, key, enabled, command_action) in actions {
            let shortcut = if label == "Redo" {
                redo
            } else {
                KeyboardShortcut::new(command, key)
            };
            let button =
                egui::Button::new(label).shortcut_text(ui.ctx().format_shortcut(&shortcut));
            if ui.add_enabled(enabled, button).clicked() {
                let action = command_action.unwrap_or(Action::Edit(Event::Key {
                    key: shortcut.logical_key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: shortcut.modifiers,
                }));
                if matches!(action, Action::ReadClipboard) {
                    ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
                }
                let frame = ui.ctx().cumulative_frame_nr();
                ui.ctx().data_mut(|data| {
                    data.insert_temp(pending_id(), Some((response.id, action, frame)));
                });
                ui.close();
                activated = true;
            }
        }
    });
    let menu_open = response.context_menu_opened();
    if activated || menu_open {
        response.request_focus();
        output.state.cursor.set_char_range(menu_selection);
        output.state.clone().store(ui.ctx(), id);
        output.cursor_range = menu_selection;
    }
    ui.ctx().data_mut(|data| {
        if let (true, Some(range)) = (menu_open, menu_selection) {
            data.insert_temp(selection_id, range);
        } else {
            data.remove::<CCursorRange>(selection_id);
        }
    });
    if activated {
        ui.ctx().request_repaint();
    }
    output
}
