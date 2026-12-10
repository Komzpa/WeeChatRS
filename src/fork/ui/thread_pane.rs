use crate::fork::matrix::{
    keys::ThreadKey,
    replies::ReplyProjection,
    threads::{self, OpenThread, Transcript},
};
use crate::relay::models::{BufferActivity, Line};
use crate::ui::app::WeeChatApp;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Weak},
};

pub(super) fn open(app: &mut WeeChatApp, key: ThreadKey) {
    if app
        .fork
        .thread
        .as_ref()
        .is_some_and(|thread| thread.key() == &key)
    {
        return;
    }
    app.fork.thread_mention_picker.close(|_| true);
    let room_name = app
        .fork
        .matrix
        .room_buffer(&key.room_key())
        .and_then(|id| app.buffer_by_id(id))
        .map_or_else(|| key.room_id.clone(), |room| room.name.clone());
    if let Some(previous) = app.fork.thread.take() {
        previous.save_draft(app);
    }
    let saved = app.fork.thread_drafts.remove(&key);
    let mut thread = OpenThread::new(key, room_name);
    if let Some(saved) = saved {
        thread.restore_draft(saved);
    }
    app.fork.thread = Some(thread);
}

pub(super) fn dismiss(app: &mut WeeChatApp) -> bool {
    if super::side_panel::thread_attachment_target(app).is_none() {
        return false;
    }
    let Some(thread) = app.fork.thread.take() else {
        return false;
    };
    park(app, thread);
    true
}

fn park(app: &mut WeeChatApp, thread: OpenThread) {
    thread.save_draft(app);
    app.fork.thread_mention_picker.close(|_| true);
}

pub(super) fn show_line(app: &mut WeeChatApp, id: &str, line: &str) -> bool {
    let Some(meta) = app.fork.matrix.buffer(id).filter(|meta| meta.is_thread()) else {
        return false;
    };
    if let Some((key, room_id)) = id.split_once('/').and_then(|(conn, _)| {
        let key = meta.thread_key(&conn.into())?;
        let parent = app.fork.matrix.room_buffer(&key.room_key())?.to_owned();
        Some((key, parent))
    }) {
        if app.selected_buffer_id.as_deref() != Some(&room_id) {
            app.select_buffer(room_id);
        }
        open(app, key);
        app.fork.thread.as_mut().unwrap().jump = Some(line.to_owned());
    }
    true
}

pub fn menu_item(app: &mut WeeChatApp, ui: &mut egui::Ui) -> bool {
    let Some(row) = &app.fork.row_menu else {
        return false;
    };
    if app.fork.matrix.event_key(&row.buffer_id, &row.line_id) != row.event {
        return false;
    }
    let Some(key) = threads::root_key(app, &row.buffer_id, &row.line_id)
        .filter(|key| threads::resolve(app, key).is_some())
    else {
        return false;
    };
    if ui.button("Open thread").clicked() {
        open(app, key);
        ui.ctx().request_repaint();
        return true;
    }
    false
}

pub fn marker(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    buffer_id: Option<&str>,
    line: &crate::relay::models::Line,
) {
    let Some(key) = buffer_id.and_then(|id| threads::root_key(app, id, &line.id)) else {
        return;
    };
    if app.fork.thread_markers.contains(&key) {
        return;
    }
    let Some(thread) = threads::resolve(app, &key) else {
        return;
    };
    let unread = thread.unread_count > 0 || thread.activity != BufferActivity::None;
    let id = thread.id.clone();
    let count = threads::reply_count(app, &key, &id).unwrap_or(0);
    app.fork.thread_markers.insert(key.clone());
    let label = match count {
        0 => "Open thread".into(),
        1 => "Thread · 1 reply".into(),
        _ => format!("Thread · {count} replies"),
    };
    let label = if unread {
        format!("• {label}")
    } else {
        label
    };
    if ui.small_button(label).clicked() {
        open(app, key);
        ui.ctx().request_repaint();
    }
}

pub fn width(remaining: f32) -> f32 {
    // Keep most of the remaining space for the room at narrow widths.
    (remaining * 0.48).clamp(0.0, 640.0)
}

pub fn show(app: &mut WeeChatApp, root_ui: &mut egui::Ui, max_width: f32) {
    let Some(mut thread) = app.fork.thread.take() else {
        return;
    };
    thread.refresh(app);
    let mut follow = thread.poll_send();
    if thread.is_sending() {
        root_ui
            .ctx()
            .request_repaint_after(std::time::Duration::from_millis(500));
    }
    let mut layout = std::mem::take(&mut app.fork.thread_layout);

    let keep_open = egui::Panel::right("matrix-thread")
        .resizable(true)
        .default_size(max_width.min(370.0))
        .size_range(max_width.min(super::side_panel::THREAD_MIN)..=max_width)
        .show(root_ui, |ui| {
            ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
            ui.set_min_width(ui.available_width());
            let close = ui
                .horizontal(|ui| {
                    let close = ui
                        .small_button("Close")
                        .on_hover_text("Close thread")
                        .clicked();
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!("Thread · {}", thread.room_name)).strong(),
                        )
                        .truncate(),
                    );
                    close
                })
                .inner;
            if close {
                return false;
            }
            let availability = thread.availability(app);
            let sending = thread.is_sending();
            if sending {
                ui.weak("Sending Matrix thread message…");
            } else if let Some(reason) = availability.err().or(thread.error.as_deref()) {
                ui.weak(reason);
            }
            ui.separator();
            let mut send = false;
            egui::Panel::bottom("matrix-thread-composer").show(ui, |ui| {
                let id = ui.scope_id().with(("matrix-thread-draft", thread.key()));
                thread.composer_id = Some(id);
                app.fork.attachments.thread_composer = Some((id, thread.key().clone()));
                super::composer::paste_thread(app, ui.ctx(), id, thread.key());
                super::attach::strip_thread(app, ui, thread.key());
                let enter = !super::composer::switcher_owns_enter(app)
                    && ui.memory(|memory| memory.has_focus(id))
                    && ui.input_mut(|input| {
                        input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                    });
                let input = super::composer::edit_field(
                    ui,
                    egui::TextEdit::multiline(&mut thread.draft)
                        .id(id)
                        .desired_rows(1)
                        .lock_focus(true)
                        .return_key(egui::KeyboardShortcut::new(
                            egui::Modifiers::SHIFT,
                            egui::Key::Enter,
                        ))
                        .hint_text("Reply in thread")
                        .desired_width(f32::INFINITY),
                    id,
                );
                let mut keys = std::mem::take(&mut app.fork.thread_picker_keys);
                keys.enter = enter;
                keys.escape = !crate::fork::credentials::modal_open(app)
                    && (input.response.has_focus() || input.response.lost_focus())
                    && ui.input(|input| input.key_pressed(egui::Key::Escape));
                let claimed = super::mention_picker::edit_thread(app, ui, &mut thread, &input, keys);
                if claimed.escape == super::composer::Intercept::Handled {
                    ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                }
                let enter = enter && claimed.enter == super::composer::Intercept::Pass;
                let available = availability.is_ok() && !sending && !thread.draft.trim().is_empty();
                let (submit, attach) = ui
                    .horizontal(|ui| {
                        let submit = ui
                            .add_enabled(available, egui::Button::new("Send to thread"))
                            .clicked();
                        let attach = ui.small_button("Attach file…").clicked();
                        (submit, attach)
                    })
                    .inner;
                send = submit || (available && enter);
                if send || enter || attach {
                    input.response.request_focus();
                }
                if attach {
                    super::attach::start_thread(app, thread.key(), &[]);
                }
            });

            if send {
                follow |= thread.send(app);
                ui.ctx().request_repaint();
            }
            let key = thread.key().clone();
            if follow {
                thread.jump = None;
            }
            let read_buffer = thread.live_read_buffer(app).map(str::to_owned);
            let scroll = egui::ScrollArea::vertical()
                .id_salt(&key)
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .content_margin(egui::Margin::ZERO)
                .show_viewport(ui, |ui, viewport| {
                    layout.show(
                        ui,
                        app,
                        &thread.transcript,
                        &mut thread.jump,
                        viewport,
                        read_buffer.as_deref(),
                    );
                });
            if follow {
                super::send_reveal::follow_scroll(ui.ctx(), scroll.id);
            }
            true
        })
        .inner;

    if keep_open {
        app.fork.thread_layout = layout;
        app.fork.thread = Some(thread);
    } else {
        park(app, thread);
    }
}

#[derive(Default)]
pub struct ThreadTranscriptLayout {
    lines: Weak<VecDeque<Line>>,
    revision: Option<u64>,
    replies: ReplyProjection,
    groups: Vec<Vec<usize>>,
    group_of_line: HashMap<String, usize>,
    metrics: Option<LayoutMetrics>,
    offsets: Vec<f32>,
    #[cfg(test)]
    pub(crate) drawn_groups: usize,
}

#[derive(PartialEq)]
struct LayoutMetrics {
    width: f32,
    pixels_per_point: f32,
    font_size: f32,
    body_height: f32,
    line_spacing: f32,
    emoji: bool,
    fonts: usize,
}

impl ThreadTranscriptLayout {
    fn prior_day(&self, group: usize, transcript: &Transcript) -> Option<chrono::NaiveDate> {
        let previous = group.checked_sub(1)?;
        let last = *self.groups[previous].last()?;
        Some(super::days::local_date(&transcript.lines[last]))
    }

    fn prepare(&mut self, ui: &mut egui::Ui, app: &mut WeeChatApp, transcript: &Transcript) {
        let lines = Arc::downgrade(&transcript.lines);
        if !self.lines.ptr_eq(&lines) || self.revision != transcript.revision {
            self.lines = lines;
            self.revision = transcript.revision;
            let displayed = transcript.lines.iter().filter(|line| line.displayed);
            self.replies =
                ReplyProjection::new(displayed.clone(), |line| transcript.line_meta(line));
            let line_indices = transcript
                .lines
                .iter()
                .enumerate()
                .map(|(index, line)| (line.id.as_str(), index))
                .collect::<HashMap<_, _>>();
            self.groups.clear();
            self.group_of_line.clear();
            let groups =
                threads::group_lines(displayed.filter(|line| !self.replies.hides(line)), |line| {
                    self.replies.grouping_predecessor(line)?;
                    transcript.line_meta(line)
                });
            for group in groups {
                let index = self.groups.len();
                self.groups.push(
                    group
                        .into_iter()
                        .map(|line| {
                            self.group_of_line.insert(line.id.clone(), index);
                            line_indices[line.id.as_str()]
                        })
                        .collect(),
                );
            }
            self.metrics = None;
        }

        let metrics = LayoutMetrics {
            width: ui.available_width(),
            pixels_per_point: ui.pixels_per_point(),
            font_size: app.font_size,
            body_height: ui.text_style_height(&egui::TextStyle::Body),
            line_spacing: ui.spacing().item_spacing.y,
            emoji: app.emoji_rendering,
            fonts: ui.fonts(|fonts| std::ptr::from_ref(fonts.definitions()).addr()),
        };
        if self.metrics.as_ref() == Some(&metrics) {
            return;
        }
        self.offsets.clear();
        self.offsets.push(0.0);
        for (index, group) in self.groups.iter().enumerate() {
            let mut measure = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("measure-thread", index))
                    .max_rect(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(metrics.width, f32::INFINITY),
                    ))
                    .sizing_pass(),
            );
            measure.set_max_width(metrics.width);
            render_group(
                &mut measure,
                app,
                transcript,
                &self.replies,
                group,
                self.prior_day(index, transcript),
                None,
                None,
                &mut None,
            );
            self.offsets
                .push(self.offsets[index] + measure.min_size().y + 5.0);
        }
        self.metrics = Some(metrics);
    }

    fn show(
        &mut self,
        ui: &mut egui::Ui,
        app: &mut WeeChatApp,
        transcript: &Transcript,
        jump: &mut Option<String>,
        viewport: egui::Rect,
        read_buffer: Option<&str>,
    ) {
        self.prepare(ui, app, transcript);
        let base = ui.cursor().min;
        let width = ui.available_width();
        ui.set_min_height(self.offsets.last().copied().unwrap_or_default());
        let first = self
            .offsets
            .partition_point(|offset| *offset <= viewport.top())
            .saturating_sub(1);
        let end = self
            .offsets
            .partition_point(|offset| *offset < viewport.bottom())
            .min(self.groups.len());
        #[cfg(test)]
        {
            self.drawn_groups = end.saturating_sub(first);
        }
        let target = jump.as_deref().map(|id| self.replies.anchor_for(id));
        let group_rect = |index: usize| {
            egui::Rect::from_min_size(
                base + egui::vec2(0.0, self.offsets[index]),
                egui::vec2(width, self.offsets[index + 1] - self.offsets[index]),
            )
        };

        if let Some(index) = target.and_then(|id| self.group_of_line.get(id)).copied() {
            if !(first..end).contains(&index) {
                ui.scroll_to_rect(group_rect(index), Some(egui::Align::Center));
            }
        }

        let mut jumped = false;
        let mut requested_jump = None;
        let mut resized = Vec::new();
        let clip =
            egui::Rect::from_min_max(base + viewport.min.to_vec2(), base + viewport.max.to_vec2())
                .intersect(ui.clip_rect());
        for index in first..end {
            let rect = group_rect(index);
            let mut row = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("thread-group", index))
                    .max_rect(rect),
            );
            // A loaded or expanded preview can change this group's height.
            // Clip to its current allocation until the offsets catch up.
            let row_clip = rect.intersect(clip);
            row.set_clip_rect(row_clip);
            let read_buffer = read_buffer
                .filter(|_| !row.is_sizing_pass())
                .map(|id| (id, row_clip));
            jumped |= render_group(
                &mut row,
                app,
                transcript,
                &self.replies,
                &self.groups[index],
                self.prior_day(index, transcript),
                read_buffer,
                target,
                &mut requested_jump,
            );
            let delta = row.min_size().y + 5.0 - rect.height();
            if delta.abs() >= 0.5 {
                resized.push((index, delta));
            }
        }
        if !resized.is_empty() {
            let mut resized = resized.into_iter().peekable();
            let mut shift = 0.0;
            for (index, offset) in self.offsets.iter_mut().enumerate().skip(first + 1) {
                if resized.peek().is_some_and(|(row, _)| row + 1 == index) {
                    shift += resized.next().unwrap().1;
                }
                *offset += shift;
            }
            ui.ctx().request_repaint();
        }
        if requested_jump.is_some() {
            *jump = requested_jump;
            ui.ctx().request_repaint();
        } else if jumped {
            *jump = None;
        }
    }
}

fn thread_author_label(
    ui: &mut egui::Ui,
    app: &mut WeeChatApp,
    job: &egui::text::LayoutJob,
) -> egui::Response {
    if let Some(layout) =
        super::text::layout_name(ui, job, ui.available_width(), app.emoji_rendering)
    {
        layout.show(ui, app, &job.text)
    } else {
        let label = egui::Label::new(egui::RichText::new(&job.text).strong());
        if ui.layout().is_horizontal() {
            ui.add(label.truncate())
        } else {
            ui.add(label)
        }
    }
}

fn render_group(
    ui: &mut egui::Ui,
    app: &mut WeeChatApp,
    transcript: &Transcript,
    replies: &ReplyProjection,
    group: &[usize],
    mut previous_day: Option<chrono::NaiveDate>,
    read_buffer: Option<(&str, egui::Rect)>,
    target: Option<&str>,
    requested_jump: &mut Option<String>,
) -> bool {
    let first = &transcript.lines[group[0]];
    super::days::show_change(ui, &mut previous_day, first);
    let family = super::text::matrix_chat_family(
        app.selected_buffer_id
            .as_deref()
            .and_then(|id| app.buffer_by_id(id)),
    );
    let font = egui::FontId::new(app.font_size, family);
    if !first.plain_prefix.is_empty() && replies.grouping_predecessor(first).is_some() {
        let mut job = egui::text::LayoutJob::default();
        for section in &first.parsed_prefix {
            job.append(
                &section.text,
                0.0,
                section.style.to_format(font.clone(), &app.theme),
            );
        }
        let scope = read_buffer.map(|(id, _)| id).or(app.selected_buffer_id.as_deref());
        let author = scope.and_then(|id| {
            crate::fork::matrix::identity::author_for_line(
                &app.fork.matrix, id, first, transcript.line_meta(first)?,
            )
        });
        let response = if let Some(author) = author {
            super::sender_layout::apply_author(&mut job, first, &author);
            let size = egui::vec2(ui.available_width(), ui.text_style_height(&egui::TextStyle::Body));
            super::avatars::label_row(ui, size, |ui| {
                let scope = read_buffer.map(|(id, _)| id).or(app.selected_buffer_id.as_deref());
                let avatar = scope.and_then(|id| {
                    let sender = transcript.line_meta(first)?.sender.as_deref()?;
                    super::avatars::member_slot(app, ui, id, &first.plain_prefix, Some(sender))
                });
                let label = thread_author_label(ui, app, &job);
                if let Some(avatar) = avatar {
                    label.union(avatar)
                } else {
                    label
                }
            })
        } else {
            thread_author_label(ui, app, &job)
        };
        if let Some((id, _)) = read_buffer {
            super::row::author_response(app, ui, Some(id), first, &response);
        }
    }
    let mut jumped = false;
    for &index in group {
        let line = &transcript.lines[index];
        super::days::show_change(ui, &mut previous_day, line);
        let response = egui::Frame::NONE
            .fill(if target == Some(&line.id) {
                ui.visuals().selection.bg_fill.gamma_multiply(0.45)
            } else {
                egui::Color32::TRANSPARENT
            })
            .show(ui, |ui| {
                if let Some(card) = replies.card(line) {
                    let card_response = super::reply_card::show(app, ui, read_buffer.map(|(id, _)| id), card);
                    if let Some((id, _)) = read_buffer {
                        let thread_target = super::reply_card::jump_target(app, id, card);
                        let room_target = thread_target
                            .is_none()
                            .then(|| {
                                let (room, _) = app.fork.matrix.parent_room(id)?;
                                let target = super::reply_card::jump_target(app, room, card)?;
                                Some((room.to_owned(), target))
                            })
                            .flatten();
                        if (thread_target.is_some() || room_target.is_some())
                            && super::reply_card::jump_clicked(ui, card_response)
                        {
                            if let Some((room, target)) = room_target {
                                app.show_line(room, target);
                            } else {
                                *requested_jump = thread_target;
                            }
                        }
                    }
                    if card.orphaned {
                        return;
                    }
                }
                let mut job = egui::text::LayoutJob::default();
                for section in &line.parsed_message {
                    job.append(
                        &section.text,
                        0.0,
                        section.style.to_format(font.clone(), &app.theme),
                    );
                }
                ui.add(egui::Label::new(job).wrap());
                if let Some((id, _)) = read_buffer {
                    super::previews::after_body(app, ui, Some(id), line);
                } else if ui.is_sizing_pass()
                    && transcript
                        .line_meta(line)
                        .and_then(crate::fork::matrix::media::image_mxc)
                        .is_some()
                {
                    ui.add_space(ui.text_style_height(&egui::TextStyle::Small));
                }
            })
            .response;
        if let Some((id, _)) = read_buffer {
            if let Some(row) =
                super::row::menu_target(app, Some(id), line).filter(|row| row.event.is_some())
            {
                crate::fork::matrix::redact::pane_menu(app, &response, &row);
            }
        }
        if target == Some(&line.id) {
            response.scroll_to_me(Some(egui::Align::Center));
            jumped = true;
        }
        if let Some((id, clip)) = read_buffer {
            if response.rect.intersects(clip) {
                crate::fork::read_state::observe_row(app, Some(id), ui, index, line, response.rect);
            }
        }
    }
    jumped
}

pub fn frame_tick(app: &mut WeeChatApp) {
    app.fork.thread_markers.clear();
    if let Some(id) = app.selected_buffer_id.clone().filter(|id| {
        app.buffer_by_id(id)
            .is_some_and(|buffer| !threads::visible(app, buffer))
    }) {
        if let Some(target) = threads::main_buffer_target(app, id) {
            app.assign_buffer_fallback(None);
            app.select_buffer_automatically(target);
        } else {
            app.assign_buffer_fallback(None);
        }
    }
}

pub fn room_selected(app: &mut WeeChatApp, buffer_id: &str) {
    if app.fork.thread.as_ref().is_some_and(|thread| {
        app.fork
            .matrix
            .room_buffer(&thread.key().room_key())
            .is_some_and(|parent| parent != buffer_id)
    }) {
        if let Some(thread) = app.fork.thread.take() {
            thread.save_draft(app);
        }
    }
}
