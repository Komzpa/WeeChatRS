use crate::ui::app::WeeChatApp;

pub(super) const THREAD_MIN: f32 = 220.0;

/// Propose the side panel's width in egui points before central chat layout.
/// None means there is currently no fork panel to reserve space for.
pub(super) fn preferred_width(app: &WeeChatApp, root_ui: &egui::Ui) -> Option<f32> {
    app.fork.thread.as_ref().filter(|thread| thread.beside_parent(app)).map(|_| super::thread_pane::width(root_ui.available_width()))
}

pub(crate) fn before_chat(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    budget: &super::panels::PanelBudget,
) -> bool {
    // The thread pane takes its share before measuring the remaining chat width.
    let width = width(ui, budget);
    show(app, ui, width);
    super::panels::stacked(ui.available_width())
}

pub fn width(root_ui: &egui::Ui, budget: &super::panels::PanelBudget) -> Option<f32> {
    budget.fit_thread(root_ui.available_width())
}

/// Lay out the side panel in the root UI using the proposal for this frame.
pub fn show(app: &mut WeeChatApp, root_ui: &mut egui::Ui, width: Option<f32>) {
    if let Some(width) = width.filter(|_| thread_attachment_target(app).is_some()) {
        super::thread_pane::show(app, root_ui, width);
    } else if let Some(id) = app.fork.thread.as_mut().and_then(|thread| thread.composer_id.take()) {
        root_ui.memory_mut(|memory| memory.surrender_focus(id));
    }
}

/// Capture this key when an attachment action starts in the thread composer.
/// Resolve it again against the live relay before dispatching the attachment.
pub fn thread_attachment_target(app: &WeeChatApp) -> Option<&crate::fork::matrix::keys::ThreadKey> {
    app.fork.thread.as_ref()
        .filter(|thread| !app.fork.panel_visibility.thread_hidden() && thread.beside_parent(app))
        .map(|thread| thread.key())
}

pub fn show_line(app: &mut WeeChatApp, buffer_id: &str, line_id: &str) -> bool {
    super::thread_pane::show_line(app, buffer_id, line_id)
        || crate::fork::matrix::upgrades::show_line(app, buffer_id, line_id)
}
