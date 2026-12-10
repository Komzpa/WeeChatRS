use crate::fork::{
    matrix::{mentions::{self, DraftText}, send},
    ForkState,
};
use crate::ui::app::WeeChatApp;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Intercept {
    Handled,
    #[default]
    Pass,
}

pub(crate) enum SendTarget {
    Matrix(crate::fork::matrix::keys::RoomKey),
    Relay(super::deferred::Destination),
}

pub(in crate::fork) struct RoomSubmission {
    send: Option<send::Pending>,
    notice: Option<String>,
    room: crate::fork::matrix::keys::RoomKey,
}

pub(in crate::fork) fn park_room_submission(
    app: &mut WeeChatApp,
    room: &crate::fork::matrix::keys::RoomKey,
) -> Option<RoomSubmission> {
    let matches = |target: &SendTarget| matches!(target, SendTarget::Matrix(key) if key == room);
    let send = app.fork.room_send.as_ref().is_some_and(|(target, _)| matches(target))
        .then(|| app.fork.room_send.take().unwrap().1);
    let notice = app.fork.room_send_notice.as_ref().is_some_and(|(key, _)| key == room)
        .then(|| app.fork.room_send_notice.take().unwrap().1);
    let notice = notice.filter(|notice| app.paste_error.as_ref() == Some(notice));
    if notice.is_some() {
        app.paste_error = None;
    }
    (send.is_some() || notice.is_some()).then(|| RoomSubmission {
        send, notice, room: room.clone(),
    })
}

pub(in crate::fork) fn restore_room_submission(app: &mut WeeChatApp, submission: RoomSubmission) {
    let RoomSubmission { send, notice, room } = submission;
    if let Some(send) = send {
        app.fork.room_send = Some((SendTarget::Matrix(room.clone()), send));
    }
    if let Some(notice) = notice {
        app.paste_error = Some(notice.clone());
        app.fork.room_send_notice = Some((room, notice));
    }
    poll_room_send(app, None);
}

fn show_send_notice(app: &mut WeeChatApp, room: Option<crate::fork::matrix::keys::RoomKey>, reason: String) {
    app.fork.room_send_notice = room.map(|room| (room, reason.clone()));
    app.paste_error = Some(reason);
}

pub(crate) type Submission = Result<(SendTarget, send::Pending), String>;

pub fn strip(app: &mut WeeChatApp, ui: &mut egui::Ui, _buffer_id: Option<&str>) {
    super::reply_card::composer_strip(app, ui);
    super::attach::strip(app, ui);
}

/// Give one transient the Escape key before the widgets and global shortcuts
/// see it. Return true if the upstream row menu needs to be closed by its owner.
pub fn escape(ctx: &egui::Context, row_menu_open: bool, app: &mut WeeChatApp) -> bool {
    use egui::{Event, Key, Modifiers, Popup};

    if crate::fork::credentials::modal_claims_escape(app, ctx) { return false; }

    if ctx.current_pass_index() == 0 {
        app.fork.switcher_was_open = app.quick_switcher.open;
    }
    if crate::fork::credentials::modal_open(app) {
        return false;
    }
    let room = input_id(app, crate::ui::input::input_id());
    let thread = super::side_panel::thread_attachment_target(app)
        .and_then(|_| app.fork.thread.as_ref()?.composer_id);
    let editors = [Some(room), thread];
    if ctx.current_pass_index() == 0 {
        if let Some(id) = app.fork.resume_composer.take().filter(|id| editors.contains(&Some(*id))) {
            ctx.memory_mut(|memory| memory.request_focus(id));
        }
    }
    let focused = ctx.memory(|memory| {
        let current = memory.focused();
        editors.into_iter().flatten().find(|&id| Some(id) == current)
            .or_else(|| editors.into_iter().flatten().find(|&id| memory.had_focus_last_frame(id)))
    });
    let remembered = app.fork.last_composer.filter(|id| editors.contains(&Some(*id)));
    app.fork.last_composer = focused.or(remembered);

    if !ctx.input(|input| input.events.iter().any(|event| matches!(
        event,
        Event::Key { key: Key::Escape, pressed: true, modifiers, .. } if !modifiers.any()
    ))) {
        return false;
    }
    if super::edit_menu::ime_claims_escape(ctx) {
        return false;
    }

    let mut focus = app.fork.last_composer.unwrap_or(room);
    // The shortcut is normally handled later in the frame. If Escape and the
    // shortcut arrive together, dismiss the switcher before any chat control.
    let opening = ctx.input_mut(|input| {
        app.keybinds.consume(input, crate::ui::keybinds::KeybindAction::QuickSwitcher)
    });
    if app.quick_switcher.open || opening {
        app.fork.switcher_was_open = true;
        app.quick_switcher.open = false;
        ctx.input_mut(|input| {
            input.consume_key(Modifiers::NONE, Key::Escape);
            input.consume_key(Modifiers::NONE, Key::Enter);
        });
        // egui still uses the modal's focus fence for this pass.
        app.fork.resume_composer = Some(focus);
        ctx.request_repaint();
        return false;
    }
    let mut close_row = false;
    if let Some(thread) = thread.filter(|_| app.fork.thread_mention_picker.dismiss()) {
        focus = thread;
    } else if app.fork.command_picker.dismiss() || app.fork.mention_picker.dismiss() {
        focus = room;
    } else if Popup::is_any_open(ctx) {
        Popup::close_all(ctx);
    } else if row_menu_open {
        super::row::close_menu(app);
        close_row = true;
    } else if app.fork.profile_card.take().is_some() {
        // The profile is drawn later in frame_tick.
    } else if app.fork.reply.as_ref().is_some_and(|reply| !reply.is_sending()) {
        app.fork.reply = None;
    } else if ctx.memory(|memory| memory.top_modal_layer().is_none())
        && super::thread_pane::dismiss(app)
    {
        focus = room;
    } else {
        return false;
    }

    ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
    ctx.memory_mut(|memory| memory.request_focus(focus));
    close_row
}

pub fn pre_send(app: &mut WeeChatApp, message: &str) -> Intercept {
    if super::attach::composer_route_changed(app) {
        app.paste_error = Some("The displayed conversation changed. Your draft was kept.".into());
        return Intercept::Handled;
    }
    if crate::fork::relay_writes::refuse_stale_composer(app) {
        return Intercept::Handled;
    }
    if app.selected_buffer_id.as_deref().is_some_and(|id| super::deferred::relay_buffer(app, id)) {
        poll_room_send(app, None);
        if app.input_text != message {
            return Intercept::Handled;
        }
        if app.fork.room_send.as_ref().is_some_and(|(_, pending)| pending.is_waiting()) {
            return Intercept::Handled;
        }
    }
    if crate::fork::matrix::replies::pre_send(app, message) == Intercept::Handled {
        return Intercept::Handled;
    }
    let Some(id) = app.selected_buffer_id.as_deref() else {
        return Intercept::Pass;
    };
    if crate::fork::matrix::upgrades::is_replaced(app, id) {
        return Intercept::Handled;
    }
    if message.starts_with('/') {
        return Intercept::Pass;
    }
    let Some(command) = semantic_message(&app.fork, id, message) else {
        app.fork.mention_draft.reset();
        return Intercept::Pass;
    };
    let Some((conn, _)) = id.split_once('/') else {
        return Intercept::Pass;
    };
    let room = app.fork.matrix.buffer(id)
        .and_then(|meta| meta.room_key(&conn.into()));
    let result = room.ok_or_else(|| send::UNAVAILABLE.to_owned()).and_then(|room| {
        send::dispatch(app, &room, id, send::Body::Semantic(&command), message)
            .map(|pending| (SendTarget::Matrix(room), pending))
    });
    match result {
        Ok(pending) => app.fork.room_send = Some(pending),
        Err(reason) => app.paste_error = Some(reason),
    }
    poll_room_send(app, None);
    Intercept::Handled
}

pub fn wire_input(app: &WeeChatApp, id: &str, message: &str) -> bool {
    // The relay client gates these commands by its native OTR capabilities.
    if !super::deferred::relay_buffer(app, id) || native_crypto_command(message) {
        return false;
    }
    let target = SendTarget::capture(app, id);
    let result = target.dispatch(app, id, message, message);
    app.fork.wire_submission.replace(Some(result.map(|pending| (target, pending))));
    true
}

pub fn save_switch_for_send(app: &mut WeeChatApp, message: &str) -> Option<(Option<String>, Option<super::profile_card::PendingQuery>)> {
    (app.selected_buffer_id.as_deref().is_some_and(|id| super::deferred::relay_buffer(app, id))
        && ["/query ", "/join ", "/j "].iter().any(|prefix| message.starts_with(prefix)))
        .then(|| (app.pending_buffer_switch.take(), app.fork.pending_query.take()))
}

pub fn wire_refused(app: &WeeChatApp) -> bool {
    app.fork.wire_submission.borrow().as_ref().is_some_and(Result::is_err)
}

pub fn finish_refused_wire_input(
    app: &mut WeeChatApp,
    previous_switch: Option<(Option<String>, Option<super::profile_card::PendingQuery>)>,
) {
    if let Some((buffer, query)) = previous_switch {
        app.pending_buffer_switch = buffer;
        app.fork.pending_query = query;
    }
    finish_wire_input(app);
}

fn native_crypto_command(message: &str) -> bool {
    message.split_whitespace().next().is_some_and(|word| {
        word.eq_ignore_ascii_case("/otr") || word.eq_ignore_ascii_case("/signal")
    })
}

impl SendTarget {
    fn room(&self) -> Option<crate::fork::matrix::keys::RoomKey> {
        match self {
            Self::Matrix(room) => Some(room.clone()),
            Self::Relay(_) => None,
        }
    }

    fn capture(app: &WeeChatApp, id: &str) -> Self {
        app.fork.matrix.room_identity(id).map_or_else(
            || Self::Relay(super::deferred::Destination::capture(app, id.to_owned())),
            Self::Matrix,
        )
    }

    fn dispatch(&self, app: &WeeChatApp, id: &str, message: &str, draft: &str) -> Result<send::Pending, String> {
        let wire = super::profile_card::wire_query(app, id, message);
        match self {
            Self::Matrix(room) => send::dispatch(app, room, id, send::Body::Room(&wire), draft),
            Self::Relay(destination) => send::dispatch_relay(app, destination, &wire, draft),
        }
    }

    fn clear_draft(&self, app: &mut WeeChatApp, text: &str) {
        match self {
            Self::Matrix(room) => {
                crate::fork::matrix::upgrades::clear_sent_draft(app, room, text);
                if let Some(id) = app.fork.matrix.room_buffer(room).map(str::to_owned) {
                    super::send_reveal::sent(app, &id, text);
                }
            }
            Self::Relay(destination) => {
                if destination.current(app)
                    && app.selected_buffer_id.as_deref() == Some(destination.id())
                    && app.input_text == text
                {
                    app.input_text.clear();
                    app.completion = None;
                    app.history_index = None;
                }
            }
        }
    }
}

pub fn finish_wire_input(app: &mut WeeChatApp) -> bool {
    let Some(result) = app.fork.wire_submission.get_mut().take() else {
        return false;
    };
    match result {
        Ok(pending) => app.fork.room_send = Some(pending),
        Err(reason) => app.paste_error = Some(reason),
    }
    poll_room_send(app, None);
    true
}

pub(super) fn poll_room_send(app: &mut WeeChatApp, ctx: Option<&egui::Context>) {
    let Some((target, pending)) = &mut app.fork.room_send else {
        return;
    };
    match pending.poll() {
        Some(Ok(())) => {
            let (target, pending) = app.fork.room_send.take().unwrap();
            target.clear_draft(app, &pending.text);
            if app.paste_error.as_deref() == Some(send::UNCONFIRMED) {
                app.paste_error = None;
                app.fork.room_send_notice = None;
            }
            app.record_history(pending.text);
            app.typing_submitted = true;
        }
        Some(Err(reason)) => {
            let room = target.room();
            if pending.is_waiting() {
                app.fork.room_send = None;
            }
            show_send_notice(app, room, reason);
        }
        None if pending.is_waiting() => {
            if let Some(ctx) = ctx {
                ctx.request_repaint_after(std::time::Duration::from_millis(500));
            }
        }
        None => {}
    }
}

pub fn paste(app: &mut WeeChatApp, ctx: &egui::Context, input_id: egui::Id) -> Intercept {
    if super::attach::paste(app, ctx, input_id) == Intercept::Handled || app.fork.reply.is_some() {
        Intercept::Handled
    } else {
        Intercept::Pass
    }
}

pub fn before_paste(
    app: &WeeChatApp,
    ctx: &egui::Context,
    upstream_id: egui::Id,
) -> (egui::Id, Option<Vec<egui::Event>>) {
    // An addressed paste must target the active room editor.
    let id = input_id(app, upstream_id);
    (id, super::edit_menu::begin_composer_paste(ctx, id))
}

pub fn after_paste(
    app: &WeeChatApp,
    ctx: &egui::Context,
    id: egui::Id,
    addressed_paste: Option<Vec<egui::Event>>,
) -> bool {
    // Restore the frame's input before looking for the reply send key.
    super::edit_menu::finish_composer_paste(ctx, id, addressed_paste);
    take_send_key(app, ctx, id)
}

pub fn paste_focused(app: &mut WeeChatApp, ctx: &egui::Context, id: egui::Id, focused: bool) -> bool {
    focused && paste(app, ctx, id) == Intercept::Pass
}

pub fn paste_thread(
    app: &mut WeeChatApp,
    ctx: &egui::Context,
    id: egui::Id,
    key: &crate::fork::matrix::keys::ThreadKey,
) {
    super::edit_menu::composer_paste(ctx, id, || super::attach::paste_thread(app, ctx, id, key));
}

pub fn edit_field(
    ui: &mut egui::Ui,
    edit: egui::TextEdit<'_>,
    id: egui::Id,
) -> egui::text_edit::TextEditOutput {
    super::edit_menu::show(ui, edit, id)
}

pub(crate) fn capture_room_editor<'a>(
    widget: egui::TextEdit<'a>,
    id: egui::Id,
    captured: &'a mut Option<egui::text_edit::TextEditOutput>,
) -> impl egui::Widget + 'a {
    move |ui: &mut egui::Ui| {
        let output = edit_field(ui, widget, id);
        let response = output.response.response.clone();
        *captured = Some(output);
        response
    }
}

pub(crate) fn after_editor(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    buffer: Option<&str>,
    output: &egui::text_edit::TextEditOutput,
    keys: EditKeys<bool>,
) -> EditKeys<Intercept> {
    if output.response.changed() {
        crate::fork::session::cancel_restore(app);
    }
    // Give focused pickers their keys before upstream completion, history and send.
    let focused = output.response.has_focus();
    let claimed = edit(app, ui, buffer, output, EditKeys {
        tab: focused && keys.tab,
        history_up: focused && keys.history_up,
        history_down: focused && keys.history_down,
        ..keys
    });
    if keys.escape && claimed.escape == Intercept::Handled {
        ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    }
    claimed
}

fn take_send_key(app: &WeeChatApp, ctx: &egui::Context, id: egui::Id) -> bool {
    app.fork.reply.is_some()
        && !switcher_owns_enter(app)
        && ctx.memory(|memory| memory.has_focus(id))
        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
}

pub(super) fn switcher_owns_enter(app: &WeeChatApp) -> bool {
    app.quick_switcher.open || app.fork.switcher_was_open
}

pub fn input_id(app: &WeeChatApp, upstream: egui::Id) -> egui::Id {
    app.selected_buffer_id.as_deref()
        .and_then(|id| app.fork.matrix.room_identity(id))
        .map_or(upstream, |room| upstream.with(room))
}

pub fn rekey(app: &mut WeeChatApp, id: &str) {
    crate::fork::matrix::upgrades::selected(app, id);
    app.fork.last_composer = None;
    app.fork.resume_composer = None;
    super::command_picker::cancel(app);
    app.remote_completion = None;
    app.fork.mention_picker.close(|_| true);
}

pub fn join_paste(app: &mut WeeChatApp, ctx: &egui::Context, buffer_id: &str, lines: &[String]) -> bool {
    use egui::TextBuffer;

    let Some(scope) = mentions::scope(&app.fork.matrix, Some(buffer_id)) else {
        return false;
    };
    if app.selected_buffer_id.as_deref() != Some(buffer_id) {
        app.paste_error = Some("The original Matrix room is no longer selected.".into());
        return true;
    }
    let id = input_id(app, crate::ui::input::input_id());
    let mut text = lines.join(" ");
    if !app.input_text.is_empty() && !app.input_text.ends_with(' ') {
        text.insert(0, ' ');
    }
    let end = app.input_text.chars().count();
    let mut draft = DraftText::new(&mut app.input_text, &mut app.fork.mention_draft, Some(scope));
    let inserted = draft.insert_text(&text, egui::text::CharIndex(end));
    app.focus_input = true;
    crate::ui::input::set_cursor(ctx, id, end + inserted);
    true
}

fn tracked_buffer<'a>(
    text: &'a mut String, fork: &'a mut ForkState, buffer_id: Option<&str>,
    ctx: &egui::Context, input_id: egui::Id,
) -> DraftText<'a> {
    let scope = mentions::scope(&fork.matrix, buffer_id);
    let draft = &mut fork.mention_draft;
    draft.check_source(text, scope.clone());
    if scope.is_some() {
        super::edit_menu::feed_history_shortcut(ctx, input_id);
    }
    if scope.is_some() && ctx.memory(|memory| memory.has_focus(input_id)) {
        use egui::{Key, Modifiers};
        let undo = ctx.input_mut(|input| {
            if input.consume_key(Modifiers::SHIFT | Modifiers::COMMAND, Key::Z)
                || input.consume_key(Modifiers::COMMAND, Key::Y) {
                Some(true)
            } else if input.consume_key(Modifiers::COMMAND, Key::Z) {
                Some(false)
            } else {
                None
            }
        });
        if let (Some(redo), Some(mut state)) = (undo, egui::TextEdit::load_state(ctx, input_id)) {
            if let Some(cursor) = draft.restore(text, state.cursor.char_range().unwrap_or_default(), redo) {
                state.cursor.set_char_range(Some(cursor));
                state.store(ctx, input_id);
            }
        }
    }
    DraftText::new(text, draft, scope)
}

pub(crate) fn semantic_message(fork: &ForkState, buffer_id: &str, message: &str) -> Option<String> {
    let scope = mentions::scope(&fork.matrix, Some(buffer_id))?;
    fork.mention_draft.command(message, scope, fork.matrix.buffer(buffer_id)?)
}

pub enum RoomDraft<'a> {
    Tracked(DraftText<'a>),
    Plain(&'a mut String),
}

pub fn text_buffer<'a>(
    text: &'a mut String,
    fork: &'a mut ForkState,
    scope: Option<&str>,
    ctx: &egui::Context,
    id: egui::Id,
) -> (bool, RoomDraft<'a>) {
    let reply = fork.reply.is_some();
    let draft = if mentions::scope(&fork.matrix, scope).is_some() {
        RoomDraft::Tracked(tracked_buffer(text, fork, scope, ctx, id))
    } else {
        fork.mention_draft.reset();
        RoomDraft::Plain(text)
    };
    (reply, draft)
}

pub fn room_editor<'a>(buffer: &'a mut RoomDraft<'_>, reply: bool) -> egui::TextEdit<'a> {
    let text: &mut dyn egui::TextBuffer = match buffer {
        RoomDraft::Tracked(text) => text,
        RoomDraft::Plain(text) => *text,
    };
    if reply {
        egui::TextEdit::multiline(text)
            .desired_rows(1)
            .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter))
    } else {
        egui::TextEdit::singleline(text)
    }
}

/// The keys signalled for this edit, or their individual dispositions.
#[derive(Clone, Copy, Default)]
pub struct EditKeys<T> {
    pub tab: T,
    pub history_up: T,
    pub history_down: T,
    pub enter: T,
    pub escape: T,
}

impl EditKeys<bool> {
    pub fn navigation_pressed(self) -> bool {
        self.tab || self.history_up || self.history_down
    }
}

impl EditKeys<Intercept> {
    pub fn unclaimed_navigation(self, keys: EditKeys<bool>) -> (bool, bool, bool) {
        (
            keys.tab && self.tab == Intercept::Pass,
            keys.history_up && self.history_up == Intercept::Pass,
            keys.history_down && self.history_down == Intercept::Pass,
        )
    }
}

/// Run after TextEdit and before local completion, history, or send. The text
/// is app.input_text and cursor indices count characters. Claim only the keys a
/// visible popup owns. The response remains available to anchor or refocus it.
pub fn edit(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    buffer_id: Option<&str>,
    output: &egui::text_edit::TextEditOutput,
    keys: EditKeys<bool>,
) -> EditKeys<Intercept> {
    let keys = EditKeys {
        escape: keys.escape && !crate::fork::credentials::modal_open(app),
        ..keys
    };
    if let Some(cursor) = output.cursor_range {
        app.fork.mention_draft.feed_undo(ui.input(|input| input.time), &app.input_text, cursor);
    }
    if switcher_owns_enter(app)
        && buffer_id.is_some_and(|id| app.fork.matrix.room_identity(id).is_some())
    {
        return EditKeys { enter: Intercept::Handled, ..EditKeys::default() };
    }
    if app.fork.thread.as_ref().and_then(|thread| thread.composer_id)
        .is_some_and(|id| ui.memory(|memory| memory.has_focus(id)))
    {
        super::command_picker::cancel(app);
        app.fork.mention_picker.close(|_| true);
        return EditKeys::default();
    }
    if command_picker_allowed(app) {
        if let Some(claimed) = super::command_picker::edit(app, ui, buffer_id, output, &keys) {
            app.fork.mention_picker.close(|_| true);
            return claimed;
        }
    } else {
        super::command_picker::cancel(app);
    }
    if output.response.context_menu_opened() || super::attach::room_clipboard_open(app) {
        app.fork.mention_picker.close(|_| true);
        return EditKeys::default();
    }
    super::mention_picker::edit(app, ui, buffer_id, &output.response, output.cursor_range, keys)
}

pub fn take_thread_picker_keys(app: &mut WeeChatApp, ctx: &egui::Context) {
    app.fork.thread_picker_keys = EditKeys::default();
    let Some(id) = app.fork.thread.as_ref().and_then(|thread| thread.composer_id) else {
        return;
    };
    if app.fork.thread_mention_picker.is_open() && ctx.memory(|memory| memory.has_focus(id)) {
        use egui::{Key, Modifiers};
        app.fork.thread_picker_keys = ctx.input_mut(|input| EditKeys {
            tab: input.consume_key(Modifiers::NONE, Key::Tab),
            history_up: input.consume_key(Modifiers::NONE, Key::ArrowUp),
            history_down: input.consume_key(Modifiers::NONE, Key::ArrowDown),
            ..EditKeys::default()
        });
    }
}

pub(super) fn command_picker_allowed(app: &WeeChatApp) -> bool {
    app.fork.reply.is_none() && !super::attach::room_clipboard_open(app)
}
