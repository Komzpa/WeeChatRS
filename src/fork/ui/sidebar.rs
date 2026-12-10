use std::{cell::RefCell, sync::Arc};

use crate::{
    fork::session::SelectionRestore,
    relay::models::{Buffer, BufferActivity},
    ui::{app::WeeChatApp, icons},
};

use super::{
    avatars,
    panels::{self, PanelBudget},
};

#[derive(Default)]
pub struct WidthCache {
    entry: RefCell<Option<NaturalWidth>>,
    #[cfg(test)]
    pub measurements: std::cell::Cell<usize>,
}

struct NaturalWidth {
    rows: Vec<(String, RowStyle)>,
    metrics: Metrics,
    fonts: egui::FontDefinitions,
    width: f32,
}

#[derive(PartialEq)]
struct RowStyle {
    server: bool,
    core: bool,
    muted: bool,
    highlighted: bool,
    badge: u32,
    leading: f32,
}

impl RowStyle {
    fn new(app: &WeeChatApp, ui: &egui::Ui, buffer: &Buffer) -> Self {
        let server = buffer.kind == "server";
        let core = buffer.kind == "core";
        Self {
            server,
            core,
            muted: buffer.muted,
            highlighted: activity(app, buffer) == BufferActivity::Highlight,
            badge: if server || core || buffer.muted {
                0
            } else {
                unread(app, buffer).min(100)
            },
            leading: leading_width(app, ui, buffer),
        }
    }
}

#[derive(PartialEq)]
struct Metrics {
    body: egui::FontId,
    badge_size: f32,
    pixels_per_point: f32,
    item_gap: f32,
    scrollbar: f32,
    separator: f32,
}

impl WidthCache {
    fn width(&self, app: &WeeChatApp, ui: &egui::Ui, rows: &[usize]) -> f32 {
        let spacing = ui.spacing();
        let metrics = Metrics {
            body: egui::FontSelection::Default.resolve(ui.style()),
            badge_size: app.font_size,
            pixels_per_point: ui.pixels_per_point(),
            item_gap: spacing.item_spacing.x,
            scrollbar: spacing.scroll.bar_width + spacing.scroll.bar_inner_margin,
            separator: ui.visuals().widgets.noninteractive.bg_stroke.width,
        };
        let mut entry = self.entry.borrow_mut();
        let unchanged = entry.as_ref().is_some_and(|cached| {
            cached.metrics == metrics
                && cached.rows.len() == rows.len()
                && cached.rows.iter().zip(rows).all(|((name, style), &index)| {
                    let buffer = &app.buffers[index];
                    name == display_name(app, buffer) && *style == RowStyle::new(app, ui, buffer)
                })
                && ui.fonts(|fonts| {
                    let definitions = fonts.definitions();
                    cached.fonts.families == definitions.families
                        && cached.fonts.font_data.len() == definitions.font_data.len()
                        && cached.fonts.font_data.iter().all(|(name, data)| {
                            definitions
                                .font_data
                                .get(name)
                                .is_some_and(|other| Arc::ptr_eq(data, other))
                        })
                })
        });
        if unchanged {
            return entry.as_ref().unwrap().width;
        }
        // Compare borrowed names and current style on a hit. Format labels only
        // when the existing width cache must measure a new sidebar revision.
        let labels = rows.iter().map(|&index| label(app, &app.buffers[index]));
        let width = panels::auto_buffer_width(app, ui, rows, labels);
        #[cfg(test)]
        self.measurements.set(self.measurements.get() + 1);
        *entry = Some(NaturalWidth {
            rows: rows
                .iter()
                .map(|&index| {
                    let buffer = &app.buffers[index];
                    (display_name(app, buffer).to_owned(), RowStyle::new(app, ui, buffer))
                })
                .collect(),
            metrics,
            fonts: ui.fonts(|fonts| fonts.definitions().clone()),
            width,
        });
        width
    }
}

/// Match the visible rows in the upstream sidebar loop for width measurement.
pub fn panel(app: &WeeChatApp, ui: &egui::Ui, budget: &PanelBudget, upstream_max: f32) -> f32 {
    use crate::ui::app::{group_key, shown_elsewhere};

    let preferred = if app.buffers_width >= panels::SIDE_MIN {
        app.buffers_width
    } else {
        let rows: Vec<_> = app.buffers.iter().enumerate().filter_map(|(index, buffer)| {
            let root = matches!(buffer.kind.as_str(), "server" | "core");
            (visible(app, buffer)
                && (app.show_hidden_buffers || !buffer.hidden)
                && !shown_elsewhere(buffer)
                && (root || !app.collapsed_servers.contains(&group_key(buffer))))
                .then_some(index)
        }).collect();
        app.fork.sidebar_width.width(app, ui, &rows)
    };
    budget.buffers_width(preferred).unwrap_or(preferred).clamp(panels::SIDE_MIN, upstream_max)
}

fn display_name<'a>(app: &'a WeeChatApp, buffer: &'a Buffer) -> &'a str {
    crate::fork::matrix::upgrades::alias_label(app, &buffer.id).unwrap_or(&buffer.name)
}

/// Decorate the upstream label when a Matrix alias or predecessor changes it.
pub(crate) fn row_name(app: &WeeChatApp, buffer: &Buffer, upstream: String) -> String {
    let display = display_name(app, buffer);
    let inherited_highlight = !buffer.muted
        && buffer.activity != BufferActivity::Highlight
        && activity(app, buffer) == BufferActivity::Highlight;
    if inherited_highlight {
        return format!("• {display}");
    }
    if display == buffer.name {
        return upstream;
    }
    upstream.strip_suffix(&buffer.name).map_or_else(
        || display.to_owned(),
        |prefix| format!("{prefix}{display}"),
    )
}

/// Measure the painted label. The initial formatting mirrors the sidebar loop in app.rs.
pub fn label(app: &WeeChatApp, buffer: &Buffer) -> String {
    let name = if !buffer.muted && buffer.activity == BufferActivity::Highlight {
        format!("• {}", buffer.name)
    } else if buffer.muted {
        format!("{} {}", icons::BELL_SLASH, buffer.name)
    } else {
        buffer.name.clone()
    };
    let name = row_name(app, buffer, name);
    if buffer.kind == "server" || buffer.kind == "core" {
        name.to_uppercase()
    } else {
        name
    }
}

fn title_name<'a>(app: &'a WeeChatApp, id: &str) -> Option<&'a str> {
    let buffer = app.buffer_by_id(id)?;
    if buffer.kind == "private"
        && app.fork.matrix.buffer(id).is_some_and(|meta| {
            meta.room_id.is_some() && !meta.is_thread()
        })
    {
        // The Matrix plugin supplies the direct chat's name as its short name.
        return Some(display_name(app, buffer));
    }
    crate::fork::matrix::upgrades::alias_label(app, id)
}

pub fn show_title(app: &WeeChatApp, ui: &mut egui::Ui, id: Option<&str>, enabled: bool) {
    if let Some(title) = id.filter(|_| enabled).and_then(|id| title_name(app, id)) {
        // Draw the fork's title in its own row. Adding a widget to the topic's
        // wrapping row changes its indent and the filtered count's alignment.
        ui.horizontal(|ui| {
            ui.add_space(16.0); // Match the topic frame's horizontal inset in app.rs.
            ui.add(egui::Label::new(egui::RichText::new(title).strong()).truncate());
        });
    }
}

pub(in crate::fork) fn unfold_selection(app: &mut WeeChatApp, id: &str) {
    if let Some(buffer) = app.buffer_by_id(id).filter(|buffer| {
        !matches!(buffer.kind.as_str(), "core" | "server")
            && (!buffer.hidden || app.show_hidden_buffers)
            && visible(app, buffer)
    }) {
        let group = crate::ui::app::group_key(buffer);
        app.collapsed_servers.remove(&group);
    }
}

pub fn reveal_selection(
    restore: &mut SelectionRestore,
    ui: &egui::Ui,
    selected: bool,
    row: &egui::Response,
) {
    if selected && std::mem::take(&mut restore.reveal_sidebar) {
        let clip = ui.clip_rect();
        if row.rect.top() < clip.top() || row.rect.bottom() > clip.bottom() {
            row.scroll_to_me_animation(Some(egui::Align::Center), egui::style::ScrollAnimation::none());
        }
    }
}

/// Decide whether the fork wants this buffer in the sidebar. Upstream also
/// applies its hidden-buffer and collapsed-group rules.
pub fn visible(app: &WeeChatApp, buffer: &Buffer) -> bool {
    crate::fork::matrix::threads::visible(app, buffer)
        && crate::fork::matrix::upgrades::navigation_target(app, &buffer.id).is_none()
}

fn predecessors<'a>(app: &'a WeeChatApp, buffer: &'a Buffer) -> impl Iterator<Item = &'a Buffer> {
    let target = &buffer.id;
    app.fork.matrix.upgrade_predecessors(target).filter_map(move |id| {
        (crate::fork::matrix::upgrades::navigation_target(app, id) == Some(target))
            .then(|| app.buffer_by_id(id))
            .flatten()
    })
}

pub fn badge_unread(app: &WeeChatApp, buffer: &Buffer, hide: bool, upstream: u32) -> u32 {
    if hide {
        upstream
    } else {
        unread(app, buffer)
    }
}

pub fn badge_activity(app: &WeeChatApp, buffer: &Buffer, upstream: BufferActivity) -> BufferActivity {
    upstream.max(activity(app, buffer))
}

pub fn activity(app: &WeeChatApp, buffer: &Buffer) -> BufferActivity {
    predecessors(app, buffer).fold(buffer.activity, |activity, old| activity.max(old.activity))
}

pub fn unread(app: &WeeChatApp, buffer: &Buffer) -> u32 {
    let mut earlier = predecessors(app, buffer).peekable();
    if earlier.peek().is_none() {
        return buffer.unread_count;
    }
    crate::fork::matrix::upgrades::inherited_unread(app, buffer, earlier)
}

pub fn cycle_order(app: &WeeChatApp, mut upstream: Vec<String>) -> Vec<String> {
    upstream.retain(|id| app.buffer_by_id(id).is_none_or(|buffer| visible(app, buffer)));
    upstream
}

pub fn cycle_target(app: &WeeChatApp, upstream: String) -> Option<String> {
    if app.selected_buffer_id.is_some() {
        return Some(upstream);
    }
    app.buffers.iter().find(|buffer| visible(app, buffer)).map(|buffer| buffer.id.clone())
}

pub fn select_unread(app: &mut WeeChatApp, id: String) {
    if !crate::fork::matrix::upgrades::jump_unread(app, &id) {
        app.select_buffer(id);
    }
}

pub fn has_unread(app: &WeeChatApp, buffer: &Buffer, own_unread: bool) -> bool {
    own_unread || predecessors(app, buffer).any(|old| old.activity != BufferActivity::None || old.unread_count > 0)
}

/// Paint decorations immediately before the upstream label.
pub fn leading(app: &WeeChatApp, ui: &mut egui::Ui, buffer: &Buffer) {
    if let Some(mut avatar) = avatars::room(app, buffer) {
        avatar.name = display_name(app, buffer);
        let (rect, _) = ui.allocate_exact_size(
            egui::Vec2::splat(avatars::small_edge(app)),
            egui::Sense::hover(),
        );
        avatars::paint(app, ui, rect, &buffer.id, avatar);
    }
}

/// Width reserved by the leading decoration, including the gap before the label.
pub fn leading_width(app: &WeeChatApp, ui: &egui::Ui, buffer: &Buffer) -> f32 {
    avatars::room(app, buffer)
        .map_or(0.0, |_| avatars::small_edge(app) + ui.spacing().item_spacing.x)
}
