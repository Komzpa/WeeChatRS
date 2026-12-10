use std::{
    collections::{HashSet, VecDeque},
    sync::{Arc, Weak},
};

use crate::fork::{matrix::keys::RoomKey, read_state, ui::{days, row}};
use crate::relay::models::{Buffer, Line};
use crate::ui::app::WeeChatApp;

use super::usable_target;

#[cfg(test)]
thread_local! {
    static PREDECESSOR_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

#[derive(Default)]
pub struct Archive {
    view: Option<View>,
    jump: Option<Jump>,
    anchor: Option<Anchor>,
    successor_anchor: Option<Anchor>,
    restore: Option<Anchor>,
    observing: bool,
    painted: Option<Anchor>,
    painted_successor: Option<Anchor>,
    #[cfg(test)]
    pub(crate) laid_out: usize,
}

impl Archive {
    #[cfg(test)]
    pub(crate) fn take_work() -> (usize, usize) {
        PREDECESSOR_WORK.take()
    }

    pub fn clear_jump(&mut self) {
        if self.jump.take().is_some() {
            self.view = None;
        }
    }

    pub(crate) fn pending_jump(&self) -> Option<(&str, &str)> {
        let jump = self.jump.as_ref().filter(|jump| !jump.scrolled)?;
        Some((&jump.source, &jump.line))
    }

    pub fn forget_viewport(&mut self) {
        self.anchor = None;
        self.successor_anchor = None;
        self.restore = None;
    }
}

pub(crate) fn predecessors<'a>(app: &'a WeeChatApp, current: &'a str) -> impl Iterator<Item = &'a str> {
    app.fork
        .matrix
        .upgrade_predecessors(current)
        .filter(move |source| usable_target(app, source) == Some(current))
}

pub fn is_displayed_source(app: &WeeChatApp, source: &str) -> bool {
    app.selected_buffer_id
        .as_deref()
        .is_some_and(|id| usable_target(app, source) == Some(id))
}

struct Jump {
    source: String,
    generation: Weak<()>,
    line: String,
    scrolled: bool,
    query: String,
    show_filtered: bool,
}

impl Jump {
    fn matches(&self, source: &Version, line: &Line) -> bool {
        self.source == source.id
            && self.generation.ptr_eq(&source.generation)
            && self.line == line.id
    }
}

#[derive(Clone)]
struct RowKey {
    room: RoomKey,
    line: String,
    event: Option<String>,
}

impl RowKey {
    fn new(app: &WeeChatApp, id: &str, line: &Line) -> Option<Self> {
        Some(Self {
            room: app.fork.matrix.room_identity(id)?,
            line: line.id.clone(),
            event: event_id(app, id, line).map(str::to_owned),
        })
    }

    fn matches(&self, app: &WeeChatApp, id: &str, line: &Line) -> bool {
        self.line == line.id && self.matches_event(app, id, line)
    }

    fn matches_event(&self, app: &WeeChatApp, id: &str, line: &Line) -> bool {
        self.event.as_deref() == event_id(app, id, line)
            && app.fork.matrix.room_identity(id).as_ref() == Some(&self.room)
    }
}

#[derive(Clone)]
struct Anchor {
    row: RowKey,
    offset: f32,
}

pub(super) struct Version {
    id: String,
    generation: Weak<()>,
    lines: Weak<VecDeque<Line>>,
    revision: u64,
}

impl Version {
    pub(super) fn new(app: &WeeChatApp, id: &str) -> Option<Self> {
        Some(Self {
            id: id.to_owned(),
            generation: app.fork.matrix.relay_target(id)?,
            lines: Arc::downgrade(&app.buffer_by_id(id)?.messages),
            revision: app.fork.matrix.line_revision(id)?,
        })
    }

    pub(super) fn matches(&self, app: &WeeChatApp, id: &str) -> bool {
        self.id == id
            && app.fork.matrix.line_revision(id) == Some(self.revision)
            && app
                .fork
                .matrix
                .relay_target(id)
                .is_some_and(|generation| generation.ptr_eq(&self.generation))
            && app
                .buffer_by_id(id)
                .is_some_and(|buffer| self.lines.ptr_eq(&Arc::downgrade(&buffer.messages)))
    }
}

struct Source {
    version: Version,
    room: RoomKey,
    unread: Option<String>,
    unread_inputs: UnreadInputs,
    rows: Vec<usize>,
}

enum UnreadInputs {
    Visit,
    Active(Box<read_state::BoundaryKey>),
    Inactive,
}

impl UnreadInputs {
    fn matches(&self, app: &WeeChatApp, buffer: &Buffer) -> bool {
        if read_state::has_archive_boundary(app, buffer) {
            return matches!(self, Self::Visit);
        }
        match self {
            Self::Visit => false,
            Self::Active(key) => super::has_activity(buffer) && key.matches(app, buffer),
            Self::Inactive => !super::has_activity(buffer),
        }
    }
}

struct View {
    successor: Version,
    visit: Weak<()>,
    predecessor_events: HashSet<String>,
    successor_overlap: HashSet<String>,
    // Paging visits the nearest predecessor first. Painting starts at the oldest.
    sources: Vec<Source>,
    query: String,
    show_filtered: bool,
    layout: Layout,
}

fn event_id<'a>(app: &'a WeeChatApp, id: &str, line: &Line) -> Option<&'a str> {
    app.fork.matrix.line(id, &line.id)?.event_id.as_deref()
}

impl View {
    // Some(true) still asks paint to restore its viewport after a successor edit.
    fn reuse(
        &mut self,
        app: &WeeChatApp,
        id: &str,
        query: &str,
        show_filtered: bool,
    ) -> Option<bool> {
        if self.query != query
            || self.show_filtered != show_filtered
            || self.successor.id != id
            || !self.visit.ptr_eq(&read_state::visit_token(app, id))
        {
            return None;
        }
        let mut ids = predecessors(app, id);
        let unchanged = self.sources.iter().all(|source| {
            ids.next().is_some_and(|id| source.version.matches(app, id))
        });
        if !unchanged || ids.next().is_some() {
            return None;
        }
        if self.sources.iter().any(|source| {
            let buffer = app.buffer_by_id(&source.version.id).unwrap();
            !source.unread_inputs.matches(app, buffer)
        }) {
            return None;
        }
        if self.successor.matches(app, id) {
            return Some(false);
        }
        let next = Version::new(app, id)?;
        if !self.successor.generation.ptr_eq(&next.generation) {
            return None;
        }
        // Only events also present in the predecessors can affect the archive.
        // A refresh, eviction or tag change may also remove an overlap.
        let overlap = Self::overlap(app, id, &self.predecessor_events);
        if overlap != self.successor_overlap {
            return None;
        }
        self.successor = next;
        Some(true)
    }

    fn overlap(app: &WeeChatApp, id: &str, events: &HashSet<String>) -> HashSet<String> {
        if events.is_empty() {
            return HashSet::new();
        }
        app.buffer_by_id(id)
            .into_iter()
            .flat_map(|buffer| buffer.messages.iter())
            .filter_map(|line| event_id(app, id, line))
            .filter(|event| events.contains(*event))
            .map(str::to_owned)
            .collect()
    }

    fn build(
        app: &WeeChatApp,
        id: &str,
        query: String,
        show_filtered: bool,
        jump: Option<&Jump>,
    ) -> Option<Self> {
        let successor = Version::new(app, id)?;
        let mut predecessor_events = HashSet::new();
        let mut newer_events: HashSet<_> = app
            .buffer_by_id(id)?
            .messages
            .iter()
            .filter_map(|line| event_id(app, id, line))
            .collect();
        let sources = predecessors(app, id)
            .filter_map(|id| {
                let version = Version::new(app, id)?;
                let room = app.fork.matrix.room_identity(id)?;
                let buffer = app.buffer_by_id(id)?;
                let (unread, unread_inputs) = match read_state::archive_visit_boundary(app, buffer) {
                    Some(boundary) => (
                        first_visible_from(buffer, boundary, show_filtered),
                        UnreadInputs::Visit,
                    ),
                    None if super::has_activity(buffer) => (
                        first_unread(app, id, show_filtered),
                        UnreadInputs::Active(Box::new(read_state::BoundaryKey::new(app, buffer))),
                    ),
                    None => (None, UnreadInputs::Inactive),
                };
                let unread = unread.map(|line| line.id.clone());
                let rows = buffer
                    .messages
                    .iter()
                    .enumerate()
                    .filter_map(|(index, line)| {
                        #[cfg(test)]
                        PREDECESSOR_WORK.update(|(dedup, estimates)| (dedup + 1, estimates));
                        let matches = (show_filtered || line.displayed)
                            && (line.plain_prefix_lower.contains(&query)
                                || line.plain_message_lower.contains(&query));
                        let repeated = event_id(app, id, line)
                            .is_some_and(|event| newer_events.contains(event));
                        (matches && (!repeated || unread.as_ref() == Some(&line.id))
                            || jump.is_some_and(|jump| jump.matches(&version, line)))
                        .then_some(index)
                    })
                    .collect();
                // Keep all fragments of the same event together in their newest source.
                for event in buffer.messages.iter().filter_map(|line| event_id(app, id, line)) {
                    newer_events.insert(event);
                    predecessor_events.insert(event);
                }
                Some(Source {
                    version,
                    room,
                    unread,
                    unread_inputs,
                    rows,
                })
            })
            .collect();
        let predecessor_events = predecessor_events.into_iter().map(str::to_owned).collect();
        let successor_overlap = Self::overlap(app, id, &predecessor_events);
        Some(Self {
            successor,
            predecessor_events,
            successor_overlap,
            visit: read_state::visit_token(app, id),
            sources,
            query,
            show_filtered,
            layout: Layout::default(),
        })
    }
}

fn first_unread<'a>(app: &'a WeeChatApp, id: &str, show_filtered: bool) -> Option<&'a Line> {
    let buffer = app.buffer_by_id(id)?;
    if !super::has_activity(buffer) {
        return None;
    }
    first_visible_from(buffer, read_state::current_boundary(app, buffer), show_filtered)
}

fn first_visible_from(
    buffer: &Buffer,
    boundary: usize,
    show_filtered: bool,
) -> Option<&Line> {
    buffer
        .messages
        .iter()
        .skip(boundary)
        .find(|line| show_filtered || line.displayed)
}

pub fn jump_unread(app: &mut WeeChatApp, current: &str) -> bool {
    let route = predecessors(app, current)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .find_map(|source| {
            let line = first_unread(app, source, app.shows_filtered(current))?;
            Some((source.to_owned(), line.id.clone()))
        });
    route.is_some_and(|(source, line)| show_line(app, &source, &line))
}

pub fn show_line(app: &mut WeeChatApp, source: &str, line: &str) -> bool {
    let Some(current) = usable_target(app, source).map(str::to_owned) else {
        return false;
    };
    let Some(generation) = app.fork.matrix.relay_target(source) else {
        return false;
    };
    if !app
        .buffer_by_id(source)
        .is_some_and(|buffer| buffer.messages.iter().any(|row| row.id == line))
    {
        return false;
    }
    if app.selected_buffer_id.as_deref() != Some(&current) {
        app.select_buffer_automatically(current.clone());
    }
    app.chat_view_start = None;
    app.jump_to_line = None;
    app.search_text.clear();
    let show_filtered = app.shows_filtered(&current);
    let archive = &mut app.fork.archived_history;
    archive.view = None;
    archive.forget_viewport();
    archive.jump = Some(Jump {
        source: source.to_owned(),
        generation,
        line: line.to_owned(),
        scrolled: false,
        query: app.search_text.to_lowercase(),
        show_filtered,
    });
    true
}

pub fn chat_start(app: &WeeChatApp, id: Option<&str>, upstream: usize) -> usize {
    if upstream > 0
        && id.is_some_and(|id| {
            predecessors(app, id).any(|source| {
                app.buffer_by_id(source)
                    .is_some_and(|buffer| !buffer.messages.is_empty())
                    || super::super::history::blocked_at_limit(app, id)
            })
        })
    {
        0
    } else {
        upstream
    }
}

#[derive(PartialEq)]
struct Metrics {
    width: f32,
    spacing: f32,
    font: egui::FontId,
    row_height: f32,
    day_height: f32,
    pixels_per_point: f32,
    stacked: bool,
    gaps: Vec<bool>,
}

#[derive(Clone, Copy)]
enum Entry {
    Line {
        source: usize,
        index: usize,
        divider: bool,
        day: Option<chrono::NaiveDate>,
    },
    Gap,
}

#[derive(Default)]
struct Layout {
    metrics: Option<Metrics>,
    entries: Vec<Entry>,
    heights: Vec<f32>,
    offsets: Vec<f32>,
}

impl Layout {
    fn prepare(
        &mut self,
        ui: &egui::Ui,
        app: &WeeChatApp,
        sources: &[Source],
        id: &str,
        font: &egui::FontId,
        stacked: bool,
    ) -> bool {
        let width = ui.available_width().max(1.0);
        let metrics = Metrics {
            width,
            spacing: ui.spacing().item_spacing.y,
            font: font.clone(),
            row_height: ui.fonts_mut(|fonts| fonts.row_height(font)),
            day_height: ui.text_style_height(&egui::TextStyle::Small) + ui.spacing().item_spacing.y,
            pixels_per_point: ui.pixels_per_point(),
            stacked,
            gaps: sources
                .iter()
                .map(|source| super::super::history::blocked_at_limit(app, &source.version.id))
                .chain(std::iter::once(super::super::history::blocked_at_limit(
                    app, id,
                )))
                .collect(),
        };
        if self.metrics.as_ref() == Some(&metrics) {
            return false;
        }
        self.entries.clear();
        self.heights.clear();
        let mut prior_rows = false;
        let mut previous_day = None;
        for (source, view) in sources.iter().enumerate().rev() {
            let Some(buffer) = app.buffer_by_id(&view.version.id) else {
                continue;
            };
            if prior_rows && metrics.gaps[source] && !view.rows.is_empty() {
                self.entries.push(Entry::Gap);
                self.heights.push(metrics.row_height + metrics.spacing);
            }
            for &index in &view.rows {
                #[cfg(test)]
                PREDECESSOR_WORK.update(|(dedup, estimates)| (dedup, estimates + 1));
                let line = &buffer.messages[index];
                let divider = view.unread.as_ref() == Some(&line.id);
                let day = days::change(&mut previous_day, line);
                self.entries.push(Entry::Line {
                    source,
                    index,
                    divider,
                    day,
                });
                // Start with cheap offscreen estimates. Visible rows replace
                // these with actual heights as they enter the viewport.
                let glyph_width = metrics.font.size * 0.55;
                let prefix = 22 + line.plain_prefix.chars().count();
                let body = line.plain_message.chars().count();
                let wrapped = |chars: usize| (chars as f32 * glyph_width / width).ceil().max(1.0);
                let lines = if metrics.stacked {
                    wrapped(prefix) + wrapped(body)
                } else {
                    wrapped(prefix + body)
                };
                let lines = lines.max(line.plain_message.lines().count() as f32);
                self.heights.push(
                    (lines + if divider { 1.0 } else { 0.0 })
                        * (metrics.row_height + metrics.spacing)
                        + if day.is_some() { metrics.day_height } else { 0.0 },
                );
            }
            prior_rows |= !view.rows.is_empty();
        }
        if prior_rows && metrics.gaps.last() == Some(&true) {
            self.entries.push(Entry::Gap);
            self.heights.push(metrics.row_height + metrics.spacing);
        }
        self.metrics = Some(metrics);
        self.update_offsets();
        true
    }

    fn update_offsets(&mut self) {
        self.offsets.clear();
        self.offsets.push(0.0);
        let mut y = 0.0;
        for height in &self.heights {
            y += height;
            self.offsets.push(y);
        }
    }

    fn row<'a>(
        &self,
        entry: Entry,
        app: &'a WeeChatApp,
        sources: &'a [Source],
    ) -> Option<(&'a Source, &'a Line)> {
        let Entry::Line { source, index, .. } = entry else {
            return None;
        };
        let source = &sources[source];
        Some((
            source,
            app.buffer_by_id(&source.version.id)?.messages.get(index)?,
        ))
    }

    fn rect(&self, origin: egui::Pos2, index: usize) -> egui::Rect {
        egui::Rect::from_min_max(
            origin + egui::vec2(0.0, self.offsets[index]),
            origin
                + egui::vec2(
                    self.metrics.as_ref().unwrap().width,
                    self.offsets[index + 1],
                ),
        )
    }

    fn anchor_top(&self, entry: Entry, rect: egui::Rect) -> f32 {
        if matches!(entry, Entry::Line { day: Some(_), .. }) {
            rect.top() + self.metrics.as_ref().unwrap().day_height
        } else {
            rect.top()
        }
    }
}

fn preserve_offset(ui: &egui::Ui, offset: f32, row_y: f32) -> bool {
    let delta = offset - (row_y - ui.clip_rect().top());
    if delta.abs() < 0.5 {
        return false;
    }
    ui.scroll_with_delta_animation(egui::vec2(0.0, delta), egui::style::ScrollAnimation::none());
    ui.ctx()
        .request_discard("Preserve the upgrade history viewport");
    ui.ctx().request_repaint();
    true
}

pub fn show_archive(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    id: Option<&str>,
    chat_start: usize,
    font: &egui::FontId,
    stacked: bool,
    accent: egui::Color32,
) -> Option<chrono::NaiveDate> {
    let id = id?;
    let mut archive = std::mem::take(&mut app.fork.archived_history);
    let last_day = archive.paint(app, ui, id, chat_start, font, stacked, accent);
    app.fork.archived_history = archive;
    last_day
}

impl Archive {
    fn prepare(&mut self, app: &WeeChatApp, id: &str) -> bool {
        let query = app.search_text.to_lowercase();
        let show_filtered = app.shows_filtered(id);
        let criteria_changed = self
            .view
            .as_ref()
            .is_some_and(|view| view.query != query || view.show_filtered != show_filtered);
        if self
            .jump
            .as_ref()
            .is_some_and(|jump| jump.query != query || jump.show_filtered != show_filtered)
        {
            self.clear_jump();
        }
        if let Some(successor_changed) = self.view.as_mut()
            .and_then(|view| view.reuse(app, id, &query, show_filtered))
        {
            return successor_changed;
        }
        let same_chat = self
            .view
            .as_ref()
            .is_some_and(|view| view.successor.id == id);
        if criteria_changed || !same_chat {
            self.forget_viewport();
        }
        let may_have_archive = app
            .fork
            .matrix
            .buffer(id)
            .is_some_and(|meta| meta.predecessor_room_id.is_some())
            || predecessors(app, id).next().is_some();
        if !same_chat && !may_have_archive {
            self.view = None;
        } else {
            self.view = View::build(app, id, query, show_filtered, self.jump.as_ref());
        }
        true
    }

    fn paint(
        &mut self,
        app: &mut WeeChatApp,
        ui: &mut egui::Ui,
        id: &str,
        chat_start: usize,
        font: &egui::FontId,
        stacked: bool,
        accent: egui::Color32,
    ) -> Option<chrono::NaiveDate> {
        #[cfg(test)]
        {
            self.laid_out = 0;
        }
        self.painted = None;
        self.painted_successor = None;
        self.restore = None;
        let changed = self.prepare(app, id);
        self.observing = self.view.is_some();
        let view = self.view.as_mut()?;
        let layout_changed = view
            .layout
            .prepare(ui, app, &view.sources, id, font, stacked);
        let can_restore = !super::super::history::restoring_viewport(app, Some(id))
            && self.jump.as_ref().is_none_or(|jump| jump.scrolled)
            && app
                .jump_to_line
                .as_ref()
                .is_none_or(|(_, _, scrolled)| *scrolled)
            && app
                .chat_positions
                .get(id)
                .is_some_and(|(_, bottom)| !bottom);
        if can_restore && (changed || layout_changed) {
            self.restore = self.anchor.clone();
        }
        if chat_start > 0 || view.layout.entries.is_empty() {
            self.restore = self.restore.take().and(self.successor_anchor.clone());
            return None;
        }

        ui.separator();
        ui.label("Earlier messages from before the room upgrade");
        let origin = ui.cursor().min;
        let clip = ui.clip_rect();
        let offsets = &view.layout.offsets;
        let first = offsets
            .partition_point(|offset| *offset <= clip.top() - origin.y)
            .saturating_sub(1);
        let end = offsets
            .partition_point(|offset| *offset < clip.bottom() - origin.y)
            .min(view.layout.entries.len());

        if let Some(jump) = self.jump.as_mut().filter(|jump| !jump.scrolled) {
            if let Some(index) = view.layout.entries.iter().position(|&entry| {
                view.layout
                    .row(entry, app, &view.sources)
                    .is_some_and(|(source, line)| jump.matches(&source.version, line))
            }) {
                ui.scroll_to_rect_animation(
                    view.layout.rect(origin, index),
                    Some(egui::Align::Center),
                    egui::style::ScrollAnimation::none(),
                );
                ui.ctx().request_repaint();
                jump.scrolled = true;
            }
        }
        if let Some(anchor) = self.restore.take() {
            let matching = |test: fn(&RowKey, &WeeChatApp, &str, &Line) -> bool| {
                view.layout.entries.iter().position(|&entry| {
                    view.layout
                        .row(entry, app, &view.sources)
                        .is_some_and(|(source, line)| {
                            test(&anchor.row, app, &source.version.id, line)
                        })
                })
            };
            let found = matching(RowKey::matches).or_else(|| {
                anchor.row.event.as_ref()?;
                matching(RowKey::matches_event)
            });
            if let Some(index) = found {
                let rect = view.layout.rect(origin, index);
                preserve_offset(ui, anchor.offset, view.layout.anchor_top(view.layout.entries[index], rect));
            } else {
                self.restore = self.successor_anchor.clone();
            }
        }

        let mut resized = false;
        let mut delta_above_anchor = 0.0;
        let metrics = view.layout.metrics.as_ref().unwrap();
        let (width, spacing, stacked) = (metrics.width, metrics.spacing, metrics.stacked);
        for i in first..end {
            let rect = view.layout.rect(origin, i);
            let entry = view.layout.entries[i];
            let salt = view.layout.row(entry, app, &view.sources).map_or_else(
                || egui::IdSalt::new(("archive-gap", i)),
                |(source, line)| egui::IdSalt::new(("archive-line", &source.room, &line.id)),
            );
            let mut row = ui.new_child(egui::UiBuilder::new().id_salt(salt).max_rect(rect));
            row.set_clip_rect(rect.intersect(clip));
            row.set_max_width(width);
            match entry {
                Entry::Gap => {
                    row.weak("Earlier messages are missing at WeeChat’s line limit.");
                }
                Entry::Line {
                    source,
                    index,
                    divider,
                    day,
                } => {
                    let source = &view.sources[source];
                    let id = &source.version.id;
                    let lines = app.buffer_by_id(id).unwrap().messages.clone();
                    let line = &lines[index];
                    if let Some(day) = day {
                        days::show(&mut row, day);
                    }
                    if divider {
                        row.label("Unread messages");
                    }
                    let response = archived_row(app, &mut row, id, line, font, stacked, accent);
                    #[cfg(test)]
                    {
                        self.laid_out += 1;
                    }
                    if row.is_rect_visible(response.rect) {
                        if self.painted.is_none() {
                            self.painted = RowKey::new(app, id, line).map(|row| Anchor {
                                row,
                                offset: view.layout.anchor_top(entry, rect) - clip.top(),
                            });
                        }
                        read_state::observe_row(app, Some(id), &row, index, line, response.rect);
                    }
                }
            }
            let actual = (row.min_size().y + spacing).max(1.0);
            let delta = actual - view.layout.heights[i];
            if delta.abs() >= 0.5 {
                view.layout.heights[i] = actual;
                resized = true;
                if rect.bottom() <= clip.top() {
                    delta_above_anchor += delta;
                }
            }
        }
        if resized {
            view.layout.update_offsets();
            if delta_above_anchor != 0.0 {
                ui.scroll_with_delta_animation(
                    egui::vec2(0.0, -delta_above_anchor),
                    egui::style::ScrollAnimation::none(),
                );
            }
            ui.ctx().request_repaint();
        }
        let height = view.layout.offsets.last().copied().unwrap_or_default();
        ui.advance_cursor_after_rect(egui::Rect::from_min_size(origin, egui::vec2(width, height)));
        ui.separator();
        view.layout.entries.iter().rev().find_map(|&entry| {
            view.layout.row(entry, app, &view.sources).map(|(_, line)| days::local_date(line))
        })
    }
}

pub fn observe_successor(
    app: &mut WeeChatApp,
    id: &str,
    ui: &egui::Ui,
    line: &Line,
    rect: egui::Rect,
) -> bool {
    let archive = &app.fork.archived_history;
    if !archive.observing {
        return false;
    }
    if let Some(anchor) = archive.restore.as_ref() {
        if anchor.row.matches(app, id, line) {
            preserve_offset(ui, anchor.offset, rect.top());
            app.fork.archived_history.restore = None;
        }
        return true;
    }
    if archive.painted_successor.is_none() && ui.is_rect_visible(rect) && rect.height() > 0.0 {
        app.fork.archived_history.painted_successor =
            RowKey::new(app, id, line).map(|row| Anchor {
                row,
                offset: rect.top() - ui.clip_rect().top(),
            });
    }
    false
}

pub fn finish_frame(app: &mut WeeChatApp) {
    let archive = &mut app.fork.archived_history;
    if !archive.observing {
        return;
    }
    archive.anchor = archive
        .painted
        .take()
        .or_else(|| archive.painted_successor.clone());
    archive.successor_anchor = archive.painted_successor.take();
    archive.observing = false;
}

fn archived_row(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    source: &str,
    line: &Line,
    font: &egui::FontId,
    stacked: bool,
    accent: egui::Color32,
) -> egui::Response {
    use egui::{Color32, Label, RichText};
    let (_, attention) =
        row::attention_begin(app, ui, Some(source), line, accent, Color32::TRANSPARENT);
    let body = || {
        Label::new(RichText::new(&line.plain_message).font(font.clone()))
            .wrap()
            .selectable(true)
    };
    let response = egui::Frame::NONE
        .inner_margin(row::attention_margin(egui::Margin::ZERO, &attention))
        .show(ui, |ui| {
            // Text rows use the font height even when an author is clickable.
            ui.spacing_mut().interact_size.y = 0.0;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let timestamp = line.timestamp.with_timezone(&chrono::Local).format("%F %R");
                ui.label(
                    RichText::new(timestamp.to_string())
                        .font(font.clone())
                        .weak(),
                );
                if !line.plain_prefix.is_empty() {
                    let mut job = egui::text::LayoutJob::simple(
                        line.plain_prefix.clone(),
                        font.clone(),
                        ui.visuals().weak_text_color(),
                        f32::INFINITY,
                    );
                    let budget = row::author_cap(app, ui, Some(source), f32::INFINITY);
                    let author = row::author(app, ui, Some(source), line, &mut job, budget)
                        .unwrap_or_else(|| ui.add(Label::new(job)));
                    row::author_response(app, ui, Some(source), line, &author);
                }
                if !stacked {
                    ui.add(body());
                }
            });
            if stacked {
                ui.add(body());
            }
        })
        .response;
    row::attention_finish(ui, response.rect, attention);
    response
}
