mod buffer_kind;
pub mod credentials;
pub(crate) mod hotlist;
pub mod matrix;
pub mod read_state;
pub mod relay_writes;
pub mod session;
pub mod timeline;
pub mod ui;

#[derive(Default)]
pub struct ForkState {
    pub(crate) credentials: credentials::StartupCredentials,
    pub history: matrix::history::History,
    pub upgrade_drafts: matrix::upgrades::RoomDrafts,
    pub panel_visibility: ui::panels::Visibility,
    pub sidebar_width: ui::sidebar::WidthCache,
    pub archived_history: matrix::upgrades::Archive,
    pub matrix: matrix::meta::MatrixStore,
    pub timeline: timeline::Timeline,
    pub read_state: read_state::ReadState,
    pub session: session::ForkSettings,
    pub(crate) settings_recovery: session::SettingsRecovery,
    pub selection_restore: session::SelectionRestore,
    pub(crate) program_selection: bool,
    pub(crate) event_routes: ui::event_queue::Routes,
    pub redaction: matrix::redact::State,
    pub previews: std::cell::RefCell<matrix::media::Cache>,
    pub attachments: ui::attach::State,
    pub(crate) deferred: ui::deferred::State,
    pub(crate) buffer_list_retries: std::collections::HashMap<String, matrix::relay::BufferListRetry>,
    pub reply: Option<matrix::replies::ReplyTarget>,
    pub reply_projection: ui::row::ProjectionCache,
    pub thread: Option<matrix::threads::OpenThread>,
    pub thread_counts: matrix::threads::ReplyCounts,
    pub thread_layout: ui::ThreadTranscriptLayout,
    pub thread_drafts: std::collections::HashMap<matrix::keys::ThreadKey, matrix::threads::SavedDraft>,
    pub thread_markers: std::collections::HashSet<matrix::keys::ThreadKey>,
    pub send_reveal: ui::send_reveal::SendReveal,
    pub command_picker: ui::command_picker::Picker,
    pub mention_draft: matrix::mentions::Draft,
    pub mention_picker: ui::mention_picker::Picker,
    pub thread_mention_picker: ui::mention_picker::Picker,
    pub thread_picker_keys: ui::composer::EditKeys<bool>,
    pub(crate) switcher_was_open: bool,
    pub(crate) room_send_notice: Option<(matrix::keys::RoomKey, String)>,
    pub(crate) room_send: Option<(ui::composer::SendTarget, matrix::send::Pending)>,
    pub(crate) wire_submission: std::cell::RefCell<Option<ui::composer::Submission>>,
    pub(crate) input_responses: matrix::ack::Responses,
    pub(crate) last_composer: Option<egui::Id>,
    pub(crate) resume_composer: Option<egui::Id>,
    pub profile_card: Option<ui::profile_card::Card>,
    pub pending_query: Option<ui::profile_card::PendingQuery>,
    pub row_menu: Option<ui::row::MenuTarget>,
}

impl ForkState {
    pub fn reset_connection(&mut self, conn: &str) {
        self.buffer_list_retries.remove(conn);
        self.input_responses.disconnect(conn);
        self.previews.get_mut().reset_connection(conn);
        self.matrix.reset_connection(conn);
        self.thread_counts.reset_connection(conn);
        if let Some(thread) = self.thread.as_mut().filter(|thread| thread.key().conn.0 == conn) {
            thread.reset_request();
        }
    }

    pub(crate) fn load(
        settings: session::ForkSettings,
        legacy_read_markers: std::collections::HashMap<String, session::SavedReadMarker>,
        legacy_last_chat: Option<String>,
        settings_recovery: session::SettingsRecovery,
        ctx: egui::Context,
    ) -> Self {
        let session = settings.import_legacy(legacy_read_markers, legacy_last_chat);
        Self {
            selection_restore: session::SelectionRestore::new(session.last_chat_buffer_name.clone()),
            session,
            settings_recovery,
            attachments: ui::attach::State::with_context(ctx),
            ..Self::default()
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
