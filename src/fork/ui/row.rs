use egui::{text::LayoutJob, FontId};

use super::sender_layout;

use crate::fork::matrix::{keys::EventKey, meta::LineMeta, replies::ReplyProjection};
use crate::relay::models::{Buffer, Line};
use crate::ui::ansi::AnsiStyle;
use crate::ui::app::WeeChatApp;
use crate::ui::theme::AppTheme;

pub struct RowContext<'a> {
    pub connection: &'a str,
    pub buffer: &'a Buffer,
    pub line: &'a Line,
    pub meta: Option<&'a LineMeta>,
}

impl<'a> RowContext<'a> {
    pub fn lookup(app: &'a WeeChatApp, buffer_id: Option<&str>, line: &'a Line) -> Option<Self> {
        let buffer = app.buffer_by_id(buffer_id?)?;
        let (connection, _) = buffer.id.split_once('/')?;
        Some(Self {
            connection,
            buffer,
            line,
            meta: app.fork.matrix.line(&buffer.id, &line.id),
        })
    }
}

/// Buffer facts shared by the ordinary rows of one transcript paint.
pub(crate) struct FrameScope<'a> {
    id: Option<&'a str>,
    pub(crate) chat: bool,
    matrix: Option<(&'a str, super::attention::Scope)>,
}

impl<'a> FrameScope<'a> {
    fn new(app: &WeeChatApp, id: Option<&'a str>) -> Self {
        let store = &app.fork.matrix;
        Self {
            id,
            chat: id.and_then(|id| app.buffer_by_id(id))
                .is_some_and(|buffer| app.fork.timeline.is_chat(buffer, store)),
            matrix: id.and_then(|id| {
                Some((id, super::attention::Scope::new(store, id, store.buffer(id)?)))
            }),
        }
    }

    pub(crate) fn matrix_id(&self) -> Option<&'a str> {
        self.matrix.as_ref().map(|(id, _)| *id)
    }

    pub(crate) fn attention(
        &self,
        app: &WeeChatApp,
        ui: &egui::Ui,
        line: &Line,
        accent: egui::Color32,
        upstream: egui::Color32,
    ) -> (egui::Color32, Option<super::attention::RowAttention>) {
        let Some((id, scope)) = &self.matrix else { return (upstream, None) };
        super::attention::begin(ui, line, app.fork.matrix.line(id, &line.id), scope, accent)
    }
}

pub(crate) fn before_rows<'a>(
    app: &mut WeeChatApp,
    buffer: Option<&'a str>,
    messages: &std::sync::Arc<std::collections::VecDeque<Line>>,
    start: usize,
    show_filtered: bool,
    query: Option<&str>,
) -> (FrameScope<'a>, std::sync::Arc<ReplyProjection>) {
    let scope = FrameScope::new(app, buffer);
    let replies = cached_projection(app, buffer, messages, start, show_filtered, query);
    (scope, replies)
}

/// The row clicked in the chat, independent of later changes in selection.
pub struct MenuTarget {
    pub buffer_id: String,
    pub line_id: String,
    pub event: Option<EventKey>,
}

pub fn projection<'a>(
    app: &WeeChatApp,
    buffer_id: Option<&str>,
    lines: impl IntoIterator<Item = &'a Line>,
) -> ReplyProjection {
    let store = &app.fork.matrix;
    let Some(id) = buffer_id.filter(|id| store.buffer(id).is_some()) else {
        return ReplyProjection::default();
    };
    ReplyProjection::new(lines, |line| store.line(id, &line.id))
}

#[derive(Default)]
pub struct ProjectionCache(Option<CachedProjection>);

struct CachedProjection {
    buffer: String,
    messages: std::sync::Arc<std::collections::VecDeque<Line>>,
    revision: u64,
    start: usize,
    show_filtered: bool,
    query: Option<String>,
    projection: std::sync::Arc<ReplyProjection>,
}

pub fn cached_projection(
    app: &mut WeeChatApp,
    buffer: Option<&str>,
    messages: &std::sync::Arc<std::collections::VecDeque<Line>>,
    start: usize,
    show_filtered: bool,
    query: Option<&str>,
) -> std::sync::Arc<ReplyProjection> {
    let Some((buffer, revision)) = buffer.and_then(|id| Some((id, app.fork.matrix.line_revision(id)?))) else {
        return Default::default();
    };
    let entry = &app.fork.reply_projection.0;
    if let Some(cached) = entry.as_ref().filter(|cached| {
        cached.buffer == buffer
            && cached.revision == revision
            && cached.start == start
            && cached.show_filtered == show_filtered
            && cached.query.as_deref() == query
            && std::sync::Arc::ptr_eq(&cached.messages, messages)
    }) {
        return cached.projection.clone();
    }
    let lines = messages.iter().skip(start)
        .filter(|line| show_filtered || line.displayed)
        .filter(|line| query.is_none_or(|q| line.plain_prefix_lower.contains(q) || line.plain_message_lower.contains(q)));
    let projection = std::sync::Arc::new(projection(app, Some(buffer), lines));
    app.fork.reply_projection.0 = Some(CachedProjection {
        buffer: buffer.into(),
        messages: messages.clone(),
        revision,
        start,
        show_filtered,
        query: query.map(str::to_owned),
        projection: projection.clone(),
    });
    projection
}

pub fn reply_before_body(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    buffer_id: Option<&str>,
    rows: &ReplyProjection,
    line: &Line,
) {
    if let Some(card) = rows.card(line) {
        show_reply(app, ui, buffer_id, card);
    }
}

fn show_reply(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    buffer_id: Option<&str>,
    card: &crate::fork::matrix::replies::ProjectedReply,
) -> egui::Response {
    let response = super::reply_card::show(app, ui, buffer_id, card);
    if let Some((id, target)) = buffer_id.filter(|_| ui.is_rect_visible(response.rect)).and_then(|id| {
        super::reply_card::jump_target(app, id, card).map(|target| (id, target))
    }) {
        if super::reply_card::jump_clicked(ui, response.clone()) {
            app.show_line(id.to_owned(), target);
        }
    }
    response
}

/// Replace the ordinary row. The returned response supplies its rectangle and
/// scroll target to the shared jump and row-menu handling.
pub fn replace(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    buffer_id: Option<&str>,
    line: &Line,
    replies: &ReplyProjection,
) -> Option<egui::InnerResponse<()>> {
    replies
        .card(line)
        .filter(|card| card.orphaned)
        .map(|card| ui.vertical(|ui| {
            show_reply(app, ui, buffer_id, card);
            super::thread_pane::marker(app, ui, buffer_id, line);
        }))
}

pub(crate) fn attention_begin(
    app: &WeeChatApp, ui: &egui::Ui, buffer_id: Option<&str>, line: &Line,
    accent: egui::Color32, upstream: egui::Color32,
) -> (egui::Color32, Option<super::attention::RowAttention>) {
    FrameScope::new(app, buffer_id).attention(app, ui, line, accent, upstream)
}

pub(crate) fn attention_margin(
    mut margin: egui::Margin, attention: &Option<super::attention::RowAttention>,
) -> egui::Margin {
    if attention.is_some() {
        margin.left += super::attention::GUTTER;
    }
    margin
}

pub(crate) trait WithAttentionMargin {
    fn with_attention_margin(self, attention: &Option<super::attention::RowAttention>) -> Self;
}

impl WithAttentionMargin for egui::Frame {
    fn with_attention_margin(self, attention: &Option<super::attention::RowAttention>) -> Self {
        self.inner_margin(attention_margin(self.inner_margin, attention))
    }
}

pub(crate) fn scroll_projected_jump(
    replies: &ReplyProjection,
    id: &str,
    line: &Line,
    response: &egui::Response,
    scrolled: &mut bool,
) {
    if !*scrolled && id != line.id && replies.anchor_for(id) == line.id {
        response.scroll_to_me(Some(egui::Align::Center));
        *scrolled = true;
    }
}

pub(crate) fn after_render(
    app: &mut WeeChatApp,
    ui: &egui::Ui,
    buffer_id: Option<&str>,
    index: usize,
    line: &Line,
    rect: egui::Rect,
    attention: Option<super::attention::RowAttention>,
) {
    // Paint the gutter, then use the final row rectangle for paging and read tracking.
    attention_finish(ui, rect, attention);
    crate::fork::matrix::history::observe_row(app, buffer_id, ui, index, line, rect);
    crate::fork::read_state::observe_row(app, buffer_id, ui, index, line, rect);
}

pub(crate) fn attention_finish(
    ui: &egui::Ui, rect: egui::Rect, attention: Option<super::attention::RowAttention>,
) {
    super::attention::finish(ui, rect, attention);
}

pub(crate) fn after_scroll(
    app: &mut WeeChatApp,
    ctx: &egui::Context,
    buffer: Option<&str>,
    scroll: &egui::scroll_area::ScrollAreaOutput<()>,
) {
    // Settle history anchors before send follow observes the final transcript.
    crate::fork::matrix::history::finish_frame(app, buffer);
    super::send_reveal::after_scroll(app, ctx, buffer, scroll);
}

pub(crate) fn group(
    app: &WeeChatApp,
    buffer: Option<&str>,
    previous: Option<&Line>,
    line: &Line,
    grouped: bool,
) -> bool {
    grouped && matching_authors(app, buffer, previous, line)
}

pub(crate) fn grouping_predecessor<'a>(
    replies: &ReplyProjection,
    previous: Option<&'a Line>,
) -> Option<&'a Line> {
    previous.and_then(|line| replies.grouping_predecessor(line))
}

pub(crate) fn measure_author(
    app: &WeeChatApp,
    ui: &egui::Ui,
    buffer: Option<&str>,
    line: &Line,
    mode: Option<(char, AnsiStyle)>,
    font: &FontId,
    theme: &AppTheme,
    upstream_width: f32,
    upstream_cap: f32,
    stacked: bool,
) -> (f32, f32) {
    // The name measurement must use the same cap as the painted column.
    let cap = super::panels::inline_author_budget(ui, upstream_cap, stacked, &app.prefix_suffix, font);
    let cap = buffer.map_or(cap, |_| sender_layout::cap(ui, cap));
    (author_width(app, ui, buffer, line, mode, font, theme, upstream_width, cap), cap)
}

pub(crate) fn show_author(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    frame: &FrameScope<'_>,
    line: &Line,
    mut label: LayoutJob,
    stacked: bool,
    measured: f32,
    column: f32,
    cap: f32,
    upstream: impl FnOnce(LayoutJob) -> egui::Label,
) {
    // Profiles use the response from whichever author widget was actually drawn.
    let response = frame.matrix_id().and_then(|id| sender_layout::author(app, ui, id, line, &mut label, if stacked { column } else { cap }))
        .unwrap_or_else(|| ui.add(super::panels::prefix_label(upstream(label), stacked, measured, column)));
    author_response(app, ui, frame.id, line, &response);
}

/// Limit the existing column maximum to the current Matrix viewport.
pub(crate) fn author_cap(app: &WeeChatApp, ui: &egui::Ui, buffer_id: Option<&str>, cap: f32) -> f32 {
    if buffer_id.is_some_and(|id| app.fork.matrix.buffer(id).is_some()) {
        sender_layout::cap(ui, cap)
    } else {
        cap
    }
}

pub(crate) fn author_width(
    app: &WeeChatApp,
    ui: &egui::Ui,
    buffer_id: Option<&str>,
    line: &Line,
    nick_mode: Option<(char, AnsiStyle)>,
    font: &FontId,
    theme: &AppTheme,
    measured_w: f32,
    cap: f32,
) -> f32 {
    let Some(id) = buffer_id else { return measured_w };
    let width = sender_layout::measure(app, ui, id, line, nick_mode, font, theme, cap);
    if width > app.prefix_col_widths.get(id).copied().unwrap_or_default() {
        ui.ctx().request_discard("Matrix author column grew");
    }
    width
}

/// Draw the styled Matrix name in the author slot.
pub fn author(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    buffer_id: Option<&str>,
    line: &Line,
    label: &mut LayoutJob,
    cap: f32,
) -> Option<egui::Response> {
    let id = buffer_id.filter(|id| app.fork.matrix.buffer(id).is_some())?;
    sender_layout::author(app, ui, id, line, label, cap)
}

#[cfg(test)]
pub fn group_authors(
    app: &WeeChatApp,
    buffer_id: Option<&str>,
    prev: Option<&Line>,
    line: &Line,
) -> bool {
    matching_authors(app, FrameScope::new(app, buffer_id).matrix_id(), prev, line)
}

fn matching_authors(
    app: &WeeChatApp,
    matrix_id: Option<&str>,
    prev: Option<&Line>,
    line: &Line,
) -> bool {
    use crate::fork::matrix::identity::sender_id;
    let Some(id) = matrix_id else { return true };
    let previous = prev.and_then(|prev| sender_id(&app.fork.matrix, id, prev));
    let current = sender_id(&app.fork.matrix, id, line);
    match (previous, current) {
        (Some(prev), Some(current)) => prev == current,
        _ => true,
    }
}

/// Observe the rendered author's response, including its click and hover area.
pub fn author_response(
    app: &mut WeeChatApp,
    _ui: &mut egui::Ui,
    buffer_id: Option<&str>,
    line: &Line,
    response: &egui::Response,
) {
    super::profile_card::open_author(app, buffer_id, line, response);
}

pub fn after_body(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    buffer_id: Option<&str>,
    line: &Line,
) {
    super::previews::after_body(app, ui, buffer_id, line);
    super::thread_pane::marker(app, ui, buffer_id, line);
}

/// The upstream art path also catches prose with wide spaces. Wrap oversized
/// words while preserving spacing, ANSI styles and horizontal diagrams.
pub fn art_layout(
    ui: &egui::Ui,
    direct: Option<&str>,
    mut job: LayoutJob,
) -> egui::WidgetText {
    let width = ui.available_width();
    if direct.is_none()
        || job
            .text
            .trim_start()
            .starts_with(|ch| matches!(ch, '\u{2500}'..='\u{257F}'))
        || job
            .text
            .split(|ch| !matches!(ch, '\u{2500}'..='\u{259F}'))
            .any(|run| run.chars().nth(2).is_some())
    {
        return job.into();
    }
    ui.fonts_mut(|fonts| {
        let original = fonts.layout_job(job.clone());
        let words = original
            .rows
            .iter()
            .flat_map(|row| row.glyphs.split(|glyph| glyph.chr.is_whitespace()));
        for word in words {
            let Some((first, last)) = word.first().zip(word.last()) else {
                continue;
            };
            if last.pos.x + last.advance_width - first.pos.x <= width {
                continue;
            }
            if !word.iter().all(|glyph| glyph.chr.is_ascii_punctuation()) {
                job.wrap.max_width = width;
                return fonts.layout_job(job).into();
            }
        }
        job.into()
    })
}

/// Raw row clicks must respect the scroll viewport and overlapping UI layers.
pub fn menu_rect(ui: &egui::Ui, row: egui::Rect) -> egui::Rect {
    if ui.input(|input| input.pointer.secondary_clicked()) && ui.rect_contains_pointer(row) {
        row
    } else {
        egui::Rect::NOTHING
    }
}

pub fn capture_menu(app: &mut WeeChatApp, buffer_id: Option<&str>, line: &Line) {
    app.fork.row_menu = menu_target(app, buffer_id, line);
}

pub(super) fn menu_target(app: &WeeChatApp, buffer_id: Option<&str>, line: &Line) -> Option<MenuTarget> {
    RowContext::lookup(app, buffer_id, line)
        .filter(|row| app.fork.matrix.buffer(&row.buffer.id).is_some())
        .map(|row| MenuTarget {
            buffer_id: row.buffer.id.clone(),
            line_id: row.line.id.clone(),
            event: app.fork.matrix.event_key(&row.buffer.id, &row.line.id),
        })
}

pub fn menu_items(app: &mut WeeChatApp, ui: &mut egui::Ui) -> bool {
    let reply = super::reply_card::menu_item(app, ui);
    let thread = super::thread_pane::menu_item(app, ui);
    reply || thread
}

pub fn menu_tail(app: &mut WeeChatApp, ui: &mut egui::Ui) -> bool {
    crate::fork::matrix::redact::menu_item(app, ui)
}

pub fn close_menu(app: &mut WeeChatApp) {
    app.fork.row_menu = None;
}
