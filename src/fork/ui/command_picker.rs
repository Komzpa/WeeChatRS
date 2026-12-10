use std::{
    ops::Range,
    time::{Duration, Instant},
};

use crate::{
    relay::models::CompletionReply,
    ui::{
        app::{RemoteCompletion, WeeChatApp},
        input::set_cursor,
    },
};
use egui::{
    text_edit::{TextEditOutput, TextEditState},
    Context, Id, Popup, PopupCloseBehavior, Ui,
};

use super::composer::{EditKeys, Intercept};

const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct Picker {
    request_position: Option<usize>,
    pending: Option<Request>,
    choices: Option<Choices>,
}

impl Picker {
    pub(super) fn dismiss(&mut self) -> bool {
        self.choices.take().is_some()
    }
}

#[cfg(test)]
impl Picker {
    pub(in crate::fork) fn expire_request(&mut self) {
        self.pending.as_mut().unwrap().started -= TIMEOUT;
    }
}

struct Target {
    buffer: String,
    text: String,
    caret: usize,
    editor: Id,
}

impl Target {
    fn matches(&self, selected: Option<&str>, text: &str, caret: usize, editor: Id) -> bool {
        selected == Some(self.buffer.as_str())
            && self.text == text
            && self.caret == caret
            && self.editor == editor
    }
}

struct Request {
    key: String,
    target: Target,
    started: Instant,
    offer: Option<Offer>,
}

struct Offer {
    matches: Vec<String>,
    replacement: Range<usize>,
    add_space: bool,
}

struct Choices {
    target: Target,
    offer: Offer,
    active: usize,
}

fn command_draft(input: &str) -> bool {
    input.starts_with('/') && !input.starts_with("//")
}

pub fn request(
    app: &mut WeeChatApp,
    ctx: &Context,
    editor: Id,
    send: fn(&mut WeeChatApp, Id) -> bool,
) -> bool {
    if !super::composer::command_picker_allowed(app) || !command_draft(&app.input_text) {
        return false;
    }
    let Some(selected) = app.selected_buffer_id.clone() else {
        return false;
    };

    let caret = TextEditState::load(ctx, editor)
        .and_then(|state| state.cursor.char_range())
        .map_or(app.input_text.len(), |range| {
            byte_index(&app.input_text, range.primary.index.0)
        });
    let picker = &app.fork.command_picker;
    if picker.pending.as_ref().is_some_and(|request| {
        request.started.elapsed() < TIMEOUT
            && request
                .target
                .matches(Some(&selected), &app.input_text, caret, editor)
    }) {
        return true;
    }

    // WeeChat converts the request character index to a UTF-8 byte offset.
    app.fork.command_picker.request_position = Some(app.input_text[..caret].chars().count());
    let sent = send(app, editor);
    app.fork.command_picker.request_position = None;
    if !sent {
        return false;
    }
    let request = Request {
        key: app.remote_completion.as_ref().unwrap().key.clone(),
        target: Target {
            buffer: selected,
            text: app.input_text.clone(),
            caret,
            editor,
        },
        started: Instant::now(),
        offer: None,
    };
    let picker = &mut app.fork.command_picker;
    if let Some(stale) = picker.pending.replace(request) {
        app.completion_replies.remove(&stale.key);
    }
    picker.choices = None;
    ctx.request_repaint_after(TIMEOUT);
    true
}

fn byte_index(text: &str, index: usize) -> usize {
    text.char_indices()
        .nth(index)
        .map_or(text.len(), |(byte, _)| byte)
}

pub fn accepts_reply(app: &WeeChatApp, conn: &str, tag: &str) -> bool {
    !tag.starts_with("input:")
        || app
            .fork
            .command_picker
            .pending
            .as_ref()
            .is_some_and(|pending| {
                pending.started.elapsed() < TIMEOUT
                    && pending.key.rsplit_once('|') == Some((conn, tag))
            })
}

pub fn has_pending(app: &WeeChatApp) -> bool {
    app.fork.command_picker.pending.is_some()
}

/// Receive the candidates after the regular WeeChat completion path has merged
/// the client's local commands. The editor checks whether the draft still
/// matches before exposing these options.
pub(crate) fn offer(
    app: &mut WeeChatApp,
    upstream: &RemoteCompletion,
    reply: &CompletionReply,
    matches: &mut Vec<String>,
) -> bool {
    let Some(request) = app
        .fork
        .command_picker
        .pending
        .as_mut()
        .filter(|request| request.key == upstream.key)
    else {
        return false;
    };
    let target = &request.target;
    let start = reply.position_replace;
    if let Some(end) = start.checked_add(reply.base_word.len()) {
        if start <= target.caret
            && target.text.get(start..end) == Some(reply.base_word.as_str())
            && !matches.is_empty()
        {
            request.offer = Some(Offer {
                matches: std::mem::take(matches),
                replacement: start..end.min(target.caret),
                add_space: reply.add_space,
            });
        }
    }
    true
}

pub fn edit(
    app: &mut WeeChatApp,
    ui: &mut Ui,
    buffer: Option<&str>,
    edit: &TextEditOutput,
    keys: &EditKeys<bool>,
) -> Option<EditKeys<Intercept>> {
    let mut claimed = EditKeys::default();
    let owns_draft = command_draft(&app.input_text);
    let response = &edit.response;
    let caret = edit
        .state
        .cursor
        .char_range()
        .map_or(app.input_text.len(), |range| {
            byte_index(&app.input_text, range.primary.index.0)
        });
    let selected = buffer.filter(|id| Some(*id) == app.selected_buffer_id.as_deref());
    let picker = &mut app.fork.command_picker;
    let matches = |target: &Target| target.matches(selected, &app.input_text, caret, response.id);

    if let Some(pending) = picker.pending.as_ref() {
        if keys.escape
            || !response.has_focus()
            || !matches(&pending.target)
            || pending.started.elapsed() >= TIMEOUT
        {
            app.completion_replies.remove(&pending.key);
            app.remote_completion = None;
            picker.pending = None;
        } else if app.remote_completion.is_none() {
            let Request { target, offer, .. } = picker.pending.take().unwrap();
            picker.choices = offer.map(|offer| Choices {
                target,
                offer,
                active: 0,
            });
        }
    }

    let Some(mut choices) = picker
        .choices
        .take()
        .filter(|choices| matches(&choices.target))
    else {
        return owns_draft.then_some(claimed);
    };
    if keys.escape {
        response.request_focus();
        claimed.escape = Intercept::Handled;
        return owns_draft.then_some(claimed);
    }
    if response.context_menu_opened() {
        return owns_draft.then_some(claimed);
    }
    if keys.history_up {
        choices.active =
            (choices.active + choices.offer.matches.len() - 1) % choices.offer.matches.len();
        claimed.history_up = Intercept::Handled;
    }
    if keys.history_down {
        choices.active = (choices.active + 1) % choices.offer.matches.len();
        claimed.history_down = Intercept::Handled;
    }

    let anchor = edit
        .galley
        .pos_from_cursor(egui::text::CCursor::new(
            app.input_text[..caret].chars().count(),
        ))
        .translate(edit.galley_pos.to_vec2() - egui::vec2(edit.galley.rect.left(), 0.0));
    let anchor = anchor.intersect(edit.text_clip_rect);
    let popup = Popup::new(
        response.id.with("command-completions"),
        ui.ctx().clone(),
        anchor,
        response.layer_id,
    )
    .align(egui::RectAlign::TOP_START)
    .close_behavior(PopupCloseBehavior::IgnoreClicks)
    .show(|ui| {
        ui.set_min_width(140.0);
        egui::ScrollArea::vertical()
            .max_height(180.0)
            .show(ui, |ui| {
                let mut clicked = None;
                for (index, label) in choices.offer.matches.iter().enumerate() {
                    let active = index == choices.active;
                    let row = ui.selectable_label(active, label);
                    if active && (keys.history_up || keys.history_down) {
                        row.scroll_to_me(None);
                    }
                    if row.clicked() {
                        clicked = Some(index);
                    }
                }
                clicked
            })
            .inner
    });
    let clicked = popup.as_ref().and_then(|popup| popup.inner);
    if let Some(index) = clicked.or_else(|| (keys.tab || keys.enter).then_some(choices.active)) {
        let suffix = &app.input_text[choices.offer.replacement.end..];
        let mut text = app.input_text[..choices.offer.replacement.start].to_owned();
        text.push_str(&choices.offer.matches[index]);
        let caret = if choices.offer.add_space && suffix.starts_with(' ') {
            text.chars().count() + 1
        } else {
            if choices.offer.add_space {
                text.push(' ');
            }
            text.chars().count()
        };
        text.push_str(suffix);
        app.input_text = text;
        set_cursor(ui.ctx(), response.id, caret);
        response.request_focus();
        ui.ctx().request_repaint();
        if keys.tab {
            claimed.tab = Intercept::Handled;
        }
        if keys.enter {
            claimed.enter = Intercept::Handled;
        }
    } else if response.has_focus() || popup.is_some_and(|popup| popup.response.contains_pointer()) {
        picker.choices = Some(choices);
    }

    Some(claimed)
}

pub(super) fn cancel(app: &mut WeeChatApp) {
    let picker = &mut app.fork.command_picker;
    if let Some(pending) = picker.pending.take() {
        app.completion_replies.remove(&pending.key);
        app.remote_completion = None;
    }
    picker.choices = None;
}

pub fn buffer_selected(app: &mut WeeChatApp, buffer: &str) {
    let picker = &mut app.fork.command_picker;
    if picker
        .pending
        .as_ref()
        .is_some_and(|pending| pending.target.buffer != buffer)
    {
        if let Some(pending) = picker.pending.take() {
            app.completion_replies.remove(&pending.key);
            app.remote_completion = None;
        }
    }
    if picker
        .choices
        .as_ref()
        .is_some_and(|choices| choices.target.buffer != buffer)
    {
        picker.choices = None;
    }
}


pub fn complete_at_caret(
    fork: &mut crate::fork::ForkState,
    client: &dyn crate::relay::backend::BackendClient,
    raw_id: &str,
    text: &str,
    tag: &str,
) -> bool {
    let Some(position) = fork.command_picker.request_position.take() else {
        return false;
    };
    client.complete(raw_id, text, position, tag);
    true
}
