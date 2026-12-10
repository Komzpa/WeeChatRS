use std::cell::Cell;

use egui::{Color32, FontSelection, Rect, RichText, Ui, WidgetText};

use crate::ui::{app::WeeChatApp, fonts::chat_family};

use super::{side_panel, sidebar};

const COMPACT_CHAT_FLOOR: f32 = 360.0;
const STACKED_BELOW: f32 = 460.0;
const RESTORE_SPARE: f32 = 24.0;
const NICKLIST_BELOW: f32 = 1000.0;
const CHAT_WIDTH_BETWEEN_SIDEBARS: f32 = 770.0;
const NARROW_SIDE_SHARE: f32 = 0.15;

#[derive(Default)]
pub struct Visibility {
    buffers_hidden: Cell<bool>,
    nicklist_hidden: Cell<bool>,
    thread_hidden: Cell<bool>,
}

impl Visibility {
    pub(super) fn thread_hidden(&self) -> bool {
        self.thread_hidden.get()
    }
}

fn visible(enabled: bool, spare: f32, budget_hidden: &Cell<bool>) -> bool {
    let threshold = if budget_hidden.get() {
        RESTORE_SPARE
    } else {
        0.0
    };
    let hidden = enabled && spare < threshold;
    budget_hidden.set(hidden);
    enabled && !hidden
}
pub(super) const SIDE_MIN: f32 = 80.0;

pub struct PanelBudget {
    width: f32,
    thread: Option<f32>,
    manual_buffers: bool,
}

impl PanelBudget {
    pub(in crate::fork) fn new(width: f32, thread: Option<f32>) -> Self {
        Self {
            width,
            thread,
            manual_buffers: true,
        }
    }

    fn chat_floor(&self) -> f32 {
        COMPACT_CHAT_FLOOR
            .max((self.width * 0.45).min(480.0))
            .min(self.width)
    }

    pub fn with_thread_visibility(mut self, state: &Visibility) -> Self {
        let spare = self.width - self.chat_floor() - side_panel::THREAD_MIN;
        let shown = visible(self.thread.is_some(), spare, &state.thread_hidden);
        self.thread = self
            .thread
            .filter(|_| shown)
            .map(|preferred| preferred.clamp(side_panel::THREAD_MIN, self.width - self.chat_floor()));
        self
    }

    pub fn fit_thread(&self, remaining: f32) -> Option<f32> {
        self.thread
            .map(|width| width.min(remaining - self.chat_floor()))
            .filter(|width| *width >= side_panel::THREAD_MIN)
    }

    fn side_cap(&self) -> f32 {
        // Each sidebar can use half the space beyond the chat's comfortable width.
        (self.width * NARROW_SIDE_SHARE)
            .max((self.width - CHAT_WIDTH_BETWEEN_SIDEBARS) * 0.5)
            .floor()
            .max(SIDE_MIN)
    }

    fn buffers_cap(&self) -> f32 {
        self.width - self.chat_floor() - self.thread.unwrap_or_default()
    }

    pub fn buffers_visible(&self, enabled: bool, state: &Visibility) -> bool {
        visible(
            enabled,
            self.buffers_cap() - SIDE_MIN,
            &state.buffers_hidden,
        )
    }

    pub fn buffers_width(&self, preferred: f32) -> Option<f32> {
        let cap = if self.manual_buffers {
            self.buffers_cap().min(self.side_cap())
        } else {
            self.buffers_cap()
        };
        (cap >= SIDE_MIN).then(|| preferred.clamp(SIDE_MIN, cap))
    }

    pub fn nicklist_visible(&self, enabled: bool, remaining: f32, state: &Visibility) -> bool {
        let spare = remaining - self.thread.unwrap_or_default() - SIDE_MIN - self.chat_floor();
        let spare = if remaining < self.width {
            spare.min(self.width - NICKLIST_BELOW)
        } else {
            spare
        };
        visible(enabled, spare, &state.nicklist_hidden)
    }

    pub fn nicklist_width(&self, remaining: f32, preferred: f32, upstream_max: f32) -> f32 {
        preferred
            .min(upstream_max)
            .min(self.side_cap())
            .min(remaining - self.thread.unwrap_or_default() - self.chat_floor())
    }
}

pub fn budget(app: &WeeChatApp, ui: &Ui) -> PanelBudget {
    let mut budget = PanelBudget::new(ui.available_width(), side_panel::preferred_width(app, ui));
    budget.manual_buffers = app.buffers_width >= SIDE_MIN;
    budget.with_thread_visibility(&app.fork.panel_visibility)
}

pub fn stacked(chat_width: f32) -> bool {
    chat_width < STACKED_BELOW
}

fn text_width(ui: &Ui, text: RichText) -> f32 {
    WidgetText::from(text)
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            FontSelection::Default,
        )
        .size()
        .x
}

pub(super) fn auto_buffer_width(
    app: &WeeChatApp,
    ui: &Ui,
    rows: &[usize],
    labels: impl Iterator<Item = String>,
) -> f32 {
    let spacing = ui.spacing();
    let scrollbar = spacing.scroll.bar_width + spacing.scroll.bar_inner_margin;
    let mut width = text_width(ui, RichText::new("BUFFERS").strong().size(11.0));
    for (&index, text) in rows.iter().zip(labels) {
        let buffer = &app.buffers[index];
        // Approximate the row padding and disclosure slot in app.rs near sidebar-row-label.
        let root = matches!(buffer.kind.as_str(), "server" | "core");
        let label = RichText::new(text).family(chat_family());
        let label = if root {
            label.strong().size(10.0)
        } else if buffer.muted {
            label.italics()
        } else {
            label.strong()
        };
        let mut row = text_width(ui, label) + sidebar::leading_width(app, ui, buffer);
        if !root {
            row += 12.0; // Child indent.
        }
        if buffer.kind == "server" {
            row += 14.0; // Disclosure slot.
        }
        let unread = sidebar::unread(app, buffer);
        if !root && !buffer.muted && unread > 0 {
            let badge = if unread > 99 {
                "99+".into()
            } else {
                unread.to_string()
            };
            row += text_width(
                ui,
                RichText::new(badge)
                    .strong()
                    .color(Color32::WHITE)
                    .size(app.font_size * 0.72),
            ) + 8.0
                + spacing.item_spacing.x;
        }
        width = width.max(row + 10.0); // Left and right label padding.
    }
    let separator = ui.visuals().widgets.noninteractive.bg_stroke.width.round();
    (width + scrollbar + separator + 20.0).ceil().max(SIDE_MIN) // Panel's 10 pt margins.
}

#[cfg(test)]
pub fn size(panel: egui::Panel, width: f32) -> egui::Panel {
    // Keep the frame's effective width out of the manual resize preference.
    panel.exact_size(width).resizable(false)
}

pub enum Side {
    Buffers,
    Nicklist,
}

impl Side {
    fn id(&self) -> &'static str {
        match self {
            Self::Buffers => "buffers_panel",
            Self::Nicklist => "nicks_panel_2",
        }
    }

    pub fn resized(&self, ui: &mut Ui, rect: Rect, mut preferred: f32) -> f32 {
        self.resize(ui, rect, &mut preferred);
        preferred
    }

    pub fn resize(&self, ui: &mut Ui, rect: Rect, preferred: &mut f32) {
        let (edge, fixed, direction, label) = match self {
            Self::Buffers => (rect.right(), rect.left(), 1.0, "Resize buffer list"),
            Self::Nicklist => (rect.left(), rect.right(), -1.0, "Resize nick list"),
        };
        let grab = ui.style().interaction.resize_grab_radius_side;
        let target = Rect::from_x_y_ranges(edge - grab..=edge + grab, rect.y_range());
        let response = ui
            .interact(
                target,
                ui.make_persistent_id((self.id(), "width")),
                egui::Sense::click_and_drag(),
            )
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        let pointer_on_handle = ui
            .ctx()
            .pointer_hover_pos()
            .is_some_and(|pointer| target.contains(pointer));
        let suppress_tooltip = ui.data_mut(|data| {
            let suppressed = data.get_temp_mut_or_default::<bool>(response.id.with("after-drag"));
            if response.drag_stopped() {
                *suppressed = true;
            } else if !pointer_on_handle {
                *suppressed = false;
            }
            *suppressed
        });
        let response = if pointer_on_handle
            && !suppress_tooltip
            && !ui.input(|input| input.pointer.any_down())
        {
            response.on_hover_text_at_pointer(label)
        } else {
            response
        };
        if response.double_clicked() {
            *preferred = 0.0;
        } else if response.dragged() || response.drag_stopped() {
            if let Some(pointer) = response.interact_pointer_pos() {
                *preferred = ((pointer.x - fixed) * direction).max(SIDE_MIN);
                ui.ctx().request_repaint();
            }
        }
    }
}

pub fn message_layout(upstream: egui::Layout, stacked: bool) -> egui::Layout {
    if stacked {
        egui::Layout::top_down(egui::Align::Min)
    } else {
        upstream
    }
}

pub fn row_metadata(ui: &mut Ui, metadata: impl FnOnce(&mut Ui)) {
    if ui.layout().is_vertical() {
        ui.with_layout(egui::Layout::left_to_right(egui::Align::TOP), metadata);
    } else {
        metadata(ui);
    }
}

pub fn prefix_width(ui: &Ui, width: f32, stacked: bool) -> f32 {
    if stacked {
        width.min(ui.available_width().max(0.0) * 0.7)
    } else {
        width
    }
}

pub fn author_width(measured: f32, column: f32, stacked: bool) -> f32 {
    if stacked {
        measured.min(column)
    } else {
        measured
    }
}

pub fn inline_author_budget(
    ui: &Ui,
    upstream: f32,
    stacked: bool,
    suffix: &str,
    font: &egui::FontId,
) -> f32 {
    if stacked {
        return upstream;
    }
    // app.rs gives the chat scroll area 16 points of margin on each side.
    let body = (ui.max_rect().width() + 32.0) * 0.55;
    let gap = ui.spacing().item_spacing.x;
    let separator = if suffix.is_empty() {
        0.0
    } else {
        ui.fonts_mut(|fonts| {
            fonts.layout_no_wrap(suffix.to_owned(), font.clone(), Color32::WHITE).size().x
        }) + gap
    };
    let usable = ui.available_width() - separator - gap;
    let forty_columns = ui.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap("MMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMM".into(), font.clone(), Color32::WHITE)
            .size()
            .x
    });
    let body = body.max(forty_columns.min(usable - 24.0));
    upstream.min((usable - body).max(0.0).floor())
}

pub fn prefix_label(label: egui::Label, stacked: bool, measured: f32, column: f32) -> egui::Label {
    if stacked || measured > column {
        label.truncate()
    } else {
        label
    }
}

pub(crate) fn topic_row(ui: &mut Ui, filtered_count: usize, draw: impl FnOnce(&mut Ui)) {
    if filtered_count == 0 {
        ui.horizontal_wrapped(draw);
        return;
    }
    // app.rs reserves 130 points for the toggle, but egui cannot shrink its
    // maximum width below the minimum already set for the full-width frame.
    let mut rect = ui.available_rect_before_wrap();
    rect.max.x = (ui.min_rect().right() - 130.0).clamp(rect.left(), rect.right());
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.horizontal_wrapped(draw);
    });
}
