use std::{ops::Range, sync::Arc};

use egui::{text::CCursorRange, Align2, Area, Frame, Order, Rect, Response, RichText, Ui};

use crate::fork::matrix::{
    identity,
    mentions::{self, Candidate, Draft, PickerMatches, Scope},
};
use crate::ui::app::{BackendType, WeeChatApp};
use crate::ui::input::set_cursor;

use super::composer::{EditKeys, Intercept};

#[derive(Default)]
pub struct Picker {
    active: Option<Target>,
    dismissed: Option<Target>,
    selected: Option<CandidateKey>,
    rect: Option<Rect>,
    matrix_matches: PickerMatches,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CandidateKey {
    matrix: bool,
    key: String,
}

impl CandidateKey {
    fn new(candidate: &Candidate) -> Self {
        Self {
            matrix: candidate.user_id.is_some(),
            key: candidate.key().into(),
        }
    }

    fn matches(&self, candidate: &Candidate) -> bool {
        self.matrix == candidate.user_id.is_some() && self.key == candidate.key()
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Target {
    buffer: String,
    trigger: Range<usize>,
    query: String,
}

pub(super) fn edit(
    app: &mut WeeChatApp,
    ui: &mut Ui,
    buffer_id: Option<&str>,
    response: &Response,
    cursor: Option<CCursorRange>,
    keys: EditKeys<bool>,
) -> EditKeys<Intercept> {
    let Some(id) = buffer_id else {
        return EditKeys::default();
    };
    let scope = mentions::scope(&app.fork.matrix, Some(id));
    let mut picker = std::mem::take(&mut app.fork.mention_picker);
    let mut draft = std::mem::take(&mut app.fork.mention_draft);
    let mut input = std::mem::take(&mut app.input_text);
    let claims = picker.edit(
        app,
        ui,
        id,
        &mut input,
        &mut draft,
        scope,
        response,
        cursor,
        keys,
    );
    app.input_text = input;
    app.fork.mention_draft = draft;
    app.fork.mention_picker = picker;
    claims
}

pub(super) fn edit_thread(
    app: &mut WeeChatApp,
    ui: &mut Ui,
    thread: &mut crate::fork::matrix::threads::OpenThread,
    output: &egui::text_edit::TextEditOutput,
    keys: EditKeys<bool>,
) -> EditKeys<Intercept> {
    let mut picker = std::mem::take(&mut app.fork.thread_mention_picker);
    let roster = app
        .fork
        .matrix
        .room_buffer(&thread.key().room_key())
        .map(str::to_owned);
    let room_id = super::composer::input_id(app, crate::ui::input::input_id());
    let room_focused = ui.memory(|memory| memory.has_focus(room_id));
    let claims = if let Some(parent) = roster
        .as_deref()
        .filter(|_| !room_focused && !output.response.context_menu_opened())
    {
        // The thread send path accepts literal input only. Insert the visible
        // label without attaching a semantic range to this draft.
        picker.edit(
            app,
            ui,
            parent,
            &mut thread.draft,
            &mut Draft::default(),
            None,
            &output.response,
            output.cursor_range,
            keys,
        )
    } else {
        picker.close(|_| true);
        EditKeys::default()
    };
    app.fork.thread_mention_picker = picker;
    claims
}

impl Picker {
    pub(super) fn close(&mut self, matches: impl Fn(&str) -> bool) {
        if self
            .active
            .as_ref()
            .is_some_and(|target| matches(&target.buffer))
            || self
                .dismissed
                .as_ref()
                .is_some_and(|target| matches(&target.buffer))
        {
            *self = Self::default();
        }
    }

    pub(in crate::fork) fn is_open(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn dismiss(&mut self) -> bool {
        let Some(target) = self.active.take() else {
            return false;
        };
        self.dismissed = Some(target);
        self.rect = None;
        true
    }

    fn edit(
        &mut self,
        app: &mut WeeChatApp,
        ui: &mut Ui,
        buffer: &str,
        text: &mut String,
        draft: &mut Draft,
        scope: Option<Scope>,
        response: &Response,
        cursor: Option<CCursorRange>,
        keys: EditKeys<bool>,
    ) -> EditKeys<Intercept> {
        let mut claimed = EditKeys::default();
        // Escape can surrender egui focus before TextEdit emits a cursor range.
        if keys.escape
            && response.enabled()
            && self
                .active
                .as_ref()
                .is_some_and(|target| target.buffer == buffer)
        {
            self.dismiss();
            claimed.escape = Intercept::Handled;
            refocus(response);
            return claimed;
        }

        let over_picker = self.rect.is_some_and(|rect| {
            ui.input(|input| input.pointer.hover_pos().is_some_and(|p| rect.contains(p)))
        });
        let focused = response.has_focus() || keys.enter || keys.escape || over_picker;
        let target = cursor
            .filter(|range| range.is_empty())
            .and_then(|range| mentions::mention_query(text, range.primary.index.0))
            .filter(|_| response.enabled() && focused)
            .map(|query| Target {
                buffer: buffer.into(),
                trigger: query.before_cursor,
                query: query.value.into(),
            })
            .or_else(|| {
                self.active
                    .as_ref()
                    .filter(|target| {
                        over_picker
                            && response.enabled()
                            && target.buffer == buffer
                            && text
                                .get(target.trigger.clone())
                                .and_then(|token| token.strip_prefix('@'))
                                == Some(target.query.as_str())
                    })
                    .cloned()
            });
        let Some(target) = target else {
            *self = Self::default();
            return claimed;
        };
        // An accepted mention has a trailing separator. A dismissed token stays
        // dismissed while the caret and query are unchanged.
        if self.dismissed.as_ref() == Some(&target) {
            return claimed;
        }
        self.dismissed = None;
        let matches = self.matches(app, &target);
        let same_target = self.active.as_ref() == Some(&target);
        if matches.is_empty() {
            // If the user was accepting the last visible choice when the
            // roster changed, consume that one key and close the popup.
            if same_target && (keys.tab || keys.enter) {
                if keys.tab {
                    claimed.tab = Intercept::Handled;
                }
                if keys.enter {
                    claimed.enter = Intercept::Handled;
                }
                refocus(response);
            }
            let matrix_matches = std::mem::take(&mut self.matrix_matches);
            *self = Self { matrix_matches, ..Self::default() };
            return claimed;
        }
        if !same_target {
            self.selected = matches.first().map(CandidateKey::new);
        }
        let selected = self
            .selected
            .as_ref()
            .and_then(|key| matches.iter().position(|candidate| key.matches(candidate)));
        if keys.history_up || keys.history_down {
            let index = if keys.history_up {
                claimed.history_up = Intercept::Handled;
                selected.map_or(matches.len() - 1, |index| {
                    (index + matches.len() - 1) % matches.len()
                })
            } else {
                claimed.history_down = Intercept::Handled;
                selected.map_or(0, |index| (index + 1) % matches.len())
            };
            self.selected = Some(CandidateKey::new(&matches[index]));
        }

        let choose = if keys.tab || keys.enter {
            if keys.tab {
                claimed.tab = Intercept::Handled;
            }
            if keys.enter {
                claimed.enter = Intercept::Handled;
            }
            refocus(response);
            self.selected
                .as_ref()
                .and_then(|key| matches.iter().find(|candidate| key.matches(candidate)))
                .map(CandidateKey::new)
        } else {
            self.show(ui, response, &target, &matches, |ui, candidate, selected| {
                name_button(app, ui, candidate, selected)
            })
        };
        if let Some(candidate) =
            choose.and_then(|key| matches.iter().find(|candidate| key.matches(candidate)))
        {
            let end = token_end(text, target.trigger.end);
            let cursor = draft.accept(text, scope, target.trigger.start..end, candidate);
            set_cursor(ui.ctx(), response.id, cursor);
            refocus(response);
            *self = Self::default();
            self.dismissed = mentions::mention_query(text, cursor).map(|query| Target {
                buffer: buffer.into(),
                trigger: query.before_cursor,
                query: query.value.into(),
            });
        } else {
            self.active = Some(target);
        }
        claimed
    }

    fn matches(&mut self, app: &WeeChatApp, target: &Target) -> Arc<[Candidate]> {
        let id = target.buffer.as_str();
        if let Some(roster) = identity::roster(&app.fork.matrix, id) {
            return self.matrix_matches.get(roster, &target.query);
        }
        self.matrix_matches = PickerMatches::default();
        let Some(irc) = app.buffer_by_id(id).filter(|buffer| {
            buffer.plugin == "irc"
                && id.split_once('/').is_some_and(|(conn, _)| {
                    app.connections
                        .iter()
                        .any(|c| c.prefix == conn && c.backend_type == BackendType::WeeChat)
                })
        }) else {
            return Arc::default();
        };
        let candidates: Vec<_> = irc.nicks.iter().map(|nick| Candidate::irc(&nick.name)).collect();
        mentions::matching_mentions(&candidates, &target.query).into()
    }

    fn show(
        &mut self,
        ui: &Ui,
        response: &Response,
        target: &Target,
        candidates: &[Candidate],
        mut render: impl FnMut(&mut Ui, &Candidate, bool) -> Response,
    ) -> Option<CandidateKey> {
        let panel = Area::new(response.id.with("mention-picker"))
            .order(Order::Foreground)
            .movable(false)
            .pivot(Align2::LEFT_BOTTOM)
            .fixed_pos(response.rect.left_top())
            .show(ui.ctx(), |ui| {
                Frame::popup(ui.style())
                    .show(ui, |ui| {
                        ui.set_max_width(response.rect.width().min(420.0));
                        let mut clicked = None;
                        for candidate in candidates {
                            let key = CandidateKey::new(candidate);
                            let id = response.id.with((
                                "mention",
                                &target.buffer,
                                target.trigger.start,
                                &key,
                            ));
                            let selected = self.selected.as_ref() == Some(&key);
                            let button = ui
                                .scope_builder(egui::UiBuilder::new().scope_id(id), |ui| {
                                    render(ui, candidate, selected)
                                })
                                .inner;
                            if button.clicked() {
                                clicked = Some(key);
                            }
                        }
                        clicked
                    })
                    .inner
            });
        self.rect = Some(panel.response.rect);
        panel.inner
    }
}

fn token_end(text: &str, cursor: usize) -> usize {
    let mut end = cursor;
    let mut tail = text[cursor..].chars().peekable();
    while let Some(ch) = tail.next() {
        if !(ch.is_alphanumeric()
            || matches!(ch, '_' | '-')
            || (matches!(ch, '.' | ':') && tail.peek().is_some_and(|next| next.is_alphanumeric())))
        {
            break;
        }
        end += ch.len_utf8();
    }
    end
}

fn name_button(
    app: &mut WeeChatApp,
    ui: &mut Ui,
    candidate: &Candidate,
    selected: bool,
) -> Response {
    let label = candidate.user_id.as_ref().map_or_else(
        || candidate.name.clone(),
        |id| format!("{}   {id}", candidate.name),
    );
    if candidate.user_id.is_some() && app.emoji_rendering {
        let mut font = egui::TextStyle::Body.resolve(ui.style());
        font.family = super::text::matrix_chat_family(
            app.selected_buffer_id
                .as_deref()
                .and_then(|id| app.buffer_by_id(id)),
        );
        let job = egui::text::LayoutJob::simple(
            label.clone(),
            font,
            ui.visuals().text_color(),
            f32::INFINITY,
        );
        let cap = (ui.available_width() - 8.0).max(0.0);
        if let Some(layout) = super::text::layout_name(ui, &job, cap, true) {
            let fill = if selected {
                ui.visuals().selection.bg_fill
            } else {
                egui::Color32::TRANSPARENT
            };
            return Frame::NONE
                .fill(fill)
                .inner_margin(egui::Margin::symmetric(4, 2))
                .show(ui, |ui| layout.show(ui, app, &label))
                .inner;
        }
    }
    ui.add(egui::Button::selectable(selected, RichText::new(&label)).truncate())
        .on_hover_text(label)
}

fn refocus(response: &Response) {
    if !response.has_focus() {
        response.request_focus();
        response.ctx.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: true,
                    ..Default::default()
                },
            );
        });
    }
}
