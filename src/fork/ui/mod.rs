mod attention;
pub(super) mod avatars;
pub mod attach;
pub mod command_picker;
pub mod composer;
pub(crate) mod deferred;
pub mod days;
pub mod edit_menu;
pub mod event_queue;
pub mod history;
pub mod link_click;
pub mod mention_picker;
pub mod nicklist;
pub mod previews;
mod reply_card;
pub mod panels;
pub mod profile_card;
pub mod row;
pub mod send_reveal;
mod sender_layout;
pub mod side_panel;
pub mod sidebar;
pub mod text;
mod thread_pane;
pub mod window_size;
pub use thread_pane::ThreadTranscriptLayout;

use crate::ui::app::WeeChatApp;

/// Matrix work wakes its own frames, with a slower fallback for missed requests.
pub fn connected_repaint_fallback(app: &WeeChatApp, ctx: &egui::Context, upstream: bool) -> bool {
    let idle_matrix = app.selected_buffer_id.as_deref()
        .is_some_and(|id| app.fork.matrix.buffer(id).is_some())
        && !app.file_share_uploading
        && !app.fork.deferred.has_pending()
        && !app.connections.iter().any(|conn| {
            conn.backend_type != crate::ui::app::BackendType::WeeChat && conn.client.is_connected()
        });
    if upstream && idle_matrix {
        ctx.request_repaint_after(std::time::Duration::from_secs(5));
    }
    upstream && !idle_matrix
}

pub fn after_event_drain(
    ctx: &egui::Context,
    applied_events: bool,
    row_menu_open: bool,
    app: &mut WeeChatApp,
    close_row_menu: impl FnOnce(&mut WeeChatApp),
) {
    // Wake after buffering relay updates, then settle Escape before opening controls.
    event_queue::wake(ctx, applied_events);
    // Give Escape to the current transient before frame work can open another one.
    if composer::escape(ctx, row_menu_open, app) {
        close_row_menu(app);
    }
    frame_tick(app, ctx);
}

pub fn frame_tick(app: &mut WeeChatApp, ctx: &egui::Context) {
    app.fork.settings_recovery.show(ctx);
    app.fork.switcher_was_open = app.quick_switcher.open;
    attach::begin_frame(app);
    super::matrix::upgrades::follow_selected(app);
    super::matrix::identity::prepare(app);
    attach::refuse_stale_thread_paste(app, ctx);
    text::update_matrix_chat_font(app, ctx);
    super::matrix::history::tick(app, ctx, std::time::Instant::now());
    super::matrix::relay::retry_buffer_lists(app, ctx, std::time::Instant::now());
    super::matrix::replies::tick(app, Some(ctx));
    composer::poll_room_send(app, Some(ctx));
    attach::tick(app, ctx);
    previews::tick(app, ctx);
    crate::fork::matrix::redact::tick(app, ctx);
    thread_pane::frame_tick(app);
    profile_card::resolve_query(app, ctx);
    attach::reject_stale_paste(app, ctx);
    profile_card::show(app, ctx);
}

pub fn finish_frame(app: &mut WeeChatApp, ctx: &egui::Context) {
    // Apply completed credential actions before attachments validate their destinations.
    super::credentials::poll(app, ctx);
    attach::finish_frame(app, ctx);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionOrigin {
    User,
    Program,
}

/// Marks only the next selection. The selection seam clears this even if a thread
/// cannot be resolved to a main-chat destination.
pub(crate) fn program_selection(app: &mut WeeChatApp) {
    app.fork.program_selection = true;
}

pub(crate) fn take_selection_origin(app: &mut WeeChatApp) -> SelectionOrigin {
    if std::mem::take(&mut app.fork.program_selection) {
        SelectionOrigin::Program
    } else {
        SelectionOrigin::User
    }
}

pub(crate) fn finish_buffer_fallback(app: &mut WeeChatApp) {
    let id = app.selected_buffer_id.take();
    app.assign_buffer_fallback(id);
}

impl WeeChatApp {
    pub(crate) fn select_buffer_automatically(&mut self, id: String) {
        program_selection(self);
        self.select_buffer(id);
    }

    /// Backends that only assigned the fallback ID keep that lightweight path.
    pub(crate) fn assign_buffer_fallback(&mut self, id: Option<String>) {
        let id = id.and_then(|id| super::matrix::threads::main_buffer_target(self, id));
        self.selected_buffer_id = id.clone();
        if let Some(id) = id {
            buffer_selected(self, &id, SelectionOrigin::Program);
        }
    }
}

/// The active buffer changed. Programmatic selections include fallback after
/// startup, close or disconnect; deferred user commands keep User origin.
pub fn buffer_selected(app: &mut WeeChatApp, buffer_id: &str, origin: SelectionOrigin) {
    app.fork.last_composer = None;
    app.fork.resume_composer = None;
    app.fork.archived_history.clear_jump();
    super::matrix::upgrades::selected(app, buffer_id);
    super::session::selected(app, buffer_id, origin);
    super::read_state::selected(app, buffer_id);
    if origin == SelectionOrigin::User {
        thread_pane::room_selected(app, buffer_id);
    }
    command_picker::buffer_selected(app, buffer_id);
    app.fork.mention_picker.close(|id| id != buffer_id);
    app.fork.thread_mention_picker.close(|id| id != buffer_id);
    if origin == SelectionOrigin::User {
        app.fork.pending_query = None;
    }
}
