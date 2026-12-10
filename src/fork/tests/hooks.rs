use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, path::Path};

/// Extend this table with the marker ID and the left-trimmed source from the
/// next line through the end of its statement, declaration, or match arm.
/// For a seam within an expression, start at the marker and include its terminator.
const HOOKS: &[(&str, &[(&str, &str)])] = &[
    ("src/relay/models.rs", &[
        ("relay-response-generation", "#[serde(skip)]\npub(crate) socket_generation: Option<u64>,"),
    ]),
    ("src/main.rs", &[
        ("module-root", "pub mod fork;"),
        ("restore-legacy-window-size", "let viewport = crate::fork::ui::window_size::restore_legacy_size(&app_id(), viewport);"),
    ]),
    ("src/relay/backend.rs", &[
        ("relay-buffer-list-retry-api", "fn refetch_buffer_list(&self, _generation: u64) -> bool { false }"),
        ("backend-first-lines", "fn fetch_first_lines(&self, buffer_id: &str, count: usize) { self.fetch_lines(buffer_id, count); }"),
        ("backend-tagged-lines", "fn fetch_tagged_lines(&self, _buffer_id: &str, _count: usize, _tag: &str) {}"),
        ("matrix-io-session-event", "_WeeChatSocket(u64),"),
        ("matrix-io-session-api", "fn matrix_input_session(&self) -> Option<u64> { None }"),
        ("relay-event-session-api", "fn relay_event_session(&self) -> Option<&crate::fork::matrix::upload::RelaySession> { None }"),
        ("relay-write-observe-api", "fn observe_relay_map(&self, _generation: u64) {}"),
        ("matrix-io-queue-api", "fn queue_matrix_input(&self, _batch: crate::fork::matrix::upload::RelayBatch) -> bool { false }"),
    ]),
    ("src/relay/irc/mod.rs", &[
        ("matrix-io-irc-event", "BackendEvent::_WeeChatSocket(id) => BackendEvent::_WeeChatSocket(id),"),
    ]),
    ("src/relay/weechat/mod.rs", &[
        ("relay-buffer-list-retry-send", "fn refetch_buffer_list(&self, generation: u64) -> bool { self.matrix_input_session() == Some(generation) && self.cmd_tx.send(ClientCommand::Text(crate::fork::relay_writes::RelayWrite::buffer_list_retry(generation))).is_ok() }"),
        ("relay-first-lines", "fn fetch_first_lines(&self, id: &str, count: usize) { self.send_api(&crate::fork::relay_writes::first_lines_request(id, count), Some(&format!(\"_buffer_lines:{id}\")), None); }"),
        ("relay-tagged-lines", "fn fetch_tagged_lines(&self, buffer_id: &str, count: usize, tag: &str) {\nself.send_api(\n&format!(\"GET /api/buffers/{}/lines?lines=-{}&filtered=between\", buffer_id, count),\nSome(tag),\nNone,\n);\n}"),
        ("matrix-io-command", "MatrixInput(crate::fork::matrix::upload::RelayBatch),"),
        ("matrix-io-relay-session", "input_session: crate::fork::matrix::upload::RelaySession,"),
        ("matrix-io-relay-init", "input_session: Default::default(),"),
        ("matrix-io-relay-capture", "let input_session = self.input_session.for_new_client();"),
        ("matrix-io-socket-open", "let socket_session = input_session.open();"),
        ("matrix-io-test-session", "let Some(BackendEvent::_WeeChatSocket(generation)) = rx.recv().await else { panic!(\"missing relay generation\") };"),
        ("relay-write-test-observe", "client.observe_relay_map(generation);"),
        ("relay-write-tests", "mod relay_write_tests;"),
        ("relay-write-command", "Text(crate::fork::relay_writes::RelayWrite),"),
        ("relay-write-enqueue", "let _ = self.cmd_tx.send(ClientCommand::Text(crate::fork::relay_writes::RelayWrite::new(json, request, payload.get(\"body\"), self.input_session.observed())));"),
        ("relay-write-socket", "let Some(t) = t.for_socket(socket_session) else { continue };"),
        ("relay-write-observe", "fn observe_relay_map(&self, generation: u64) { self.input_session.observe(generation); }"),
        ("relay-write-guarded", "self.input_session.observed() == batch.session && self.matrix_input_session() == Some(batch.session) && self.cmd_tx.send(ClientCommand::MatrixInput(batch)).is_ok()\n}"),
        ("relay-stamp-response", "let resp = crate::fork::ui::event_queue::stamp_response(resp, socket_session);"),
        ("matrix-io-socket-event", "send!(BackendEvent::_WeeChatSocket(socket_session));"),
        ("matrix-io-write", "if let Err(error) = batch.write(socket_session, &mut ws_tx).await {\nsend!(BackendEvent::Error(error));\nbreak;\n}"),
        ("matrix-io-session", "fn matrix_input_session(&self) -> Option<u64> { self.input_session.current(self.is_connected()) }"),
        ("relay-event-session", "fn relay_event_session(&self) -> Option<&crate::fork::matrix::upload::RelaySession> { Some(&self.input_session) }"),
        ("matrix-io-queue", "fn queue_matrix_input(&self, batch: crate::fork::matrix::upload::RelayBatch) -> bool {\n// fork-hook: relay-write-guarded\nself.input_session.observed() == batch.session && self.matrix_input_session() == Some(batch.session) && self.cmd_tx.send(ClientCommand::MatrixInput(batch)).is_ok()\n}"),
    ]),
    ("src/relay/weechat/event_handler.rs", &[
        ("relay-program-open", "crate::fork::ui::program_selection(self);"),
        ("relay-program-nearest", "crate::fork::ui::program_selection(self);"),
        ("relay-program-first", "crate::fork::ui::program_selection(self);"),
        ("relay-fallback-disconnect", "crate::fork::ui::finish_buffer_fallback(self);"),
        ("relay-fallback-close", "crate::fork::ui::finish_buffer_fallback(self);"),
        ("relay-response-fixture", "socket_generation: None,"),
        ("sidebar-alias-buffer-hidden", "self.fork.matrix.invalidate_aliases();"),
        ("sidebar-alias-buffer-unhidden", "self.fork.matrix.invalidate_aliases();"),
        ("relay-hotlist-bounded-counts", "let n = crate::fork::hotlist::bounded_counts(n);"),
        ("relay-composed-response", "if crate::fork::matrix::ack::receive(self, conn_prefix, &resp) { return; }"),
        ("relay-read-snapshot-tracked", "let track_read = crate::fork::read_state::tracked(self, &full_buffer_id);"),
        ("relay-read-snapshot-save", "let previous_read = crate::fork::read_state::save_snapshot_read(buffer, track_read);"),
        ("relay-read-snapshot-restore", "crate::fork::read_state::restore_snapshot_read(buffer, previous_read);"),
        ("relay-read-buffer-info", "crate::fork::read_state::from_buffer_info(self, &full_buffer_id, obj, Self::parse_id);"),
        ("relay-read-live-tracked", "let track_read = crate::fork::matrix::relay::track_live_line(self, &buffer_id, &line, is_self_msg);"),
        ("relay-read-live-echo", "let is_selected = is_selected && !track_read;"),
        ("relay-read-live-counter", "let (selected_chat, is_selected) = (is_selected, is_selected && !track_read);"),
        ("relay-read-live-notification", "let notifies = notifies && !selected_chat;"),
        ("relay-read-live-sync", "let is_selected = is_selected && !track_read;"),
        ("relay-hotlist-painted-tail", "if crate::fork::read_state::already_read_hotlist(self, &buffer_id) { continue; }"),
        ("session-buffer-opened", "crate::fork::session::buffers_changed(self, conn_prefix);"),
        ("session-buffers-loaded", "crate::fork::session::whole_list_changed(self, conn_prefix);"),
        ("session-relay-whole-list", "crate::fork::session::whole_list_applied(self, conn_prefix);"),
        ("session-backend-unhidden", "if !hidden { crate::fork::session::buffers_changed(self, conn_prefix); }"),
        ("session-relay-unhidden", "crate::fork::session::buffers_changed(self, conn_prefix);"),
        ("session-relay-buffers", "crate::fork::matrix::relay::after_apply_conn_buffers(self, conn_prefix);"),
        ("relay-history-accept-snapshot", "let Some((full_buffer_id, raw_buffer_id, request, body)) = crate::fork::matrix::relay::before_handle_buffer_lines(self, conn_prefix, full_buffer_id, raw_buffer_id, &resp, body, Self::parse_date) else { return };"),
        ("relay-history-hide-markers", "crate::fork::matrix::history::strip_control_rows(&mut self.fork.history, &self.fork.matrix, &full_buffer_id, &mut deque);"),
        ("relay-history-snapshot-applied", "crate::fork::matrix::relay::after_handle_buffer_lines(self, &full_buffer_id, request, &resp, Self::parse_id);"),
        ("relay-live-control", "if crate::fork::matrix::relay::before_live_line(self, &buffer_id, &line, obj) { return; }"),
        ("relay-accept-completion", "if !crate::fork::ui::command_picker::accepts_reply(self, conn_prefix, tag) { return; }"),
        ("relay-connected", "crate::fork::matrix::relay::reset_connection(self, conn_prefix);"),
        ("relay-disconnected", "crate::fork::matrix::relay::reset_connection(self, conn_prefix);"),
        ("relay-line-removed", "crate::fork::matrix::relay::remove_line(self, &format!(\"{}/{}\", conn_prefix, raw_id), &line_id, Self::parse_id);"),
        ("relay-buffer-cleared", "crate::fork::matrix::relay::clear_lines(self, &full_id);"),
        ("relay-buffer-type-changed", "crate::fork::matrix::relay::before_buffer_event(self, conn_prefix, &resp, event, Self::parse_id);"),
        ("relay-matrix-localvars", "if self.fork.matrix.needs_buffer_delta(&full_id, vars) { return false; }"),
        ("relay-buffer-list-accounts", "crate::fork::matrix::relay::buffer_list_accounts(self, conn_prefix, &body);"),
        ("relay-buffer-delta-account", "crate::fork::matrix::relay::buffer_event_account(self, conn_prefix, obj, Self::parse_id);"),
        ("relay-buffer-list-validate", "if !crate::fork::matrix::relay::accept_buffer_list(self, conn_prefix, &resp, Self::parse_id) { return; }"),
        ("relay-last-buffer-closed", "if conn_buffers.is_empty() { crate::fork::matrix::relay::remove_last_closed_buffer(self, &full_id); }"),
        ("relay-buffer-closed", "crate::fork::matrix::relay::close_buffer(self, &full_id);"),
        ("relay-buffer-object", "crate::fork::matrix::relay::parse_buffer_obj(self, conn_prefix, &full_id, obj, relay_last_read_id.as_deref());"),
        ("relay-nick-removing", "crate::fork::ui::profile_card::nick_removing(self, &full_id, name);"),
        ("relay-nick-roster", "crate::fork::ui::profile_card::roster_replaced(self, &full_buffer_id, &nicks);"),
        ("relay-buffer-list", "crate::fork::matrix::relay::before_apply_conn_buffers(self, conn_prefix, &new_conn_buffers, whole_list);"),
        ("relay-snapshot-highlight", "let highlight = self.fork.matrix.matrix_line_highlight(&full_buffer_id, obj).unwrap_or(highlight);"),
        ("relay-timeline-echo", "self.fork.timeline.reconcile(&mut self.fork.matrix, buffer, &line.id);"),
        ("relay-timeline-reprint", "self.fork.timeline.reprinted(&self.fork.matrix, buffer, pos, &line);"),
        ("relay-timeline-live", "self.fork.timeline.reposition(&self.fork.matrix, buffer, &line.id);"),
        ("relay-line-snapshot", "self.fork.matrix.replace_lines(&full_buffer_id, body, deque.len().saturating_sub(MAX_STORED_LINES), Self::parse_id);"),
        ("relay-buffer-info", "crate::fork::matrix::relay::refresh_existing_buffer(self, conn_prefix, &full_buffer_id, obj);"),
        ("upgrade-buffer-info", "crate::fork::matrix::upgrades::follow_selected(self);"),
        ("relay-live-highlight", "let is_highlight = self.fork.matrix.matrix_line_highlight(&buffer_id, obj).unwrap_or(is_highlight);"),
        ("matrix-io-session-observed", "BackendEvent::_WeeChatSocket(id) => crate::fork::relay_writes::observe_socket(self, conn_prefix, id),"),
        ("relay-line-added", "self.fork.matrix.add_line(&buffer_id, &line.id, obj);"),
        ("relay-repeat-highlight", "self.fork.matrix.update_reprinted_highlight(buffer, pos, &line);"),
        ("relay-live-eviction", "self.fork.matrix.evict_line(buffer);"),
        ("relay-line-change", "if crate::fork::matrix::relay::change_line(self, &buffer_id, &line_id, obj, displayed, Self::parse_id, Self::parse_date) { continue; }"),
    ]),
    ("src/ui/fonts.rs", &[
        ("matrix-chat-font-fallback", "let definitions = crate::fork::ui::text::with_matrix_chat_font(ctx, definitions);"),
    ]),
    ("src/ui/mod.rs", &[
        ("emoji-module-access", "pub(crate)\nmod emoji;"),
        ("input-module", "pub(crate)\nmod input;"),
    ]),
    ("src/ui/app.rs", &[
        ("buffers-restore-width", "self.buffers_width = preferred;"),
        ("nicklist-preferred-width", "let preferred = self.nicklist_width;"),
        ("chat-visit-next-index", "let index = row_indices.next().expect(\"retained row index\");"),
        ("sidebar-alias-buffer-index", "self.fork.matrix.invalidate_aliases();"),
        ("deferred-share-destination", "let tx = crate::fork::ui::deferred::CompletionSender::new(self, tx, &self.fork.deferred.share_results, &buf_id);"),
        ("deferred-share-track-id", "let share_id = buf_id.clone();"),
        ("deferred-share-task", "let task =\ntokio::spawn(async move {\nlet path = match path {\nSome(p) => p,\nNone => match rfd::AsyncFileDialog::new().pick_file().await {\nSome(h) => h.path().to_path_buf(),\n// User cancelled — signal \"done\" with no error.\nNone => { let _ = tx.send(Err(String::new())); return; }\n},\n};\nlet result = crate::ui::fileshare::upload(path, &service, &duration, &jirafeau, progress).await;\nlet _ = tx.send(result.map(|url| (buf_id, url)));\n});"),
        ("deferred-share-track", "crate::fork::ui::deferred::track_share(self, share_id, task);"),
        ("deferred-np-finish", "if !crate::fork::ui::deferred::np_ready(self) { continue; }"),
        ("deferred-sysinfo-finish", "if !crate::fork::ui::deferred::sysinfo_ready(self) { continue; }"),
        ("deferred-share-finish", "if !crate::fork::ui::deferred::share_ready(self) { continue; }"),
        ("chat-selection-activity", "let clear_on_select = crate::fork::read_state::clear_on_select(self, &id);"),
        ("chat-selection-clear", "if clear_on_select {\nif id != crate::ui::mentions::MENTIONS_ID {\nself.cleared_buffer_ids.insert(id.clone());\nself.mentions_seen_in(&id);\n}\n// fork-hook: chat-selection-clear-end\n}"),
        ("chat-selection-clear-end", "}"),
        ("chat-selection-save-activity", "let activity = crate::fork::read_state::save_selection_activity(buffer, clear_on_select);"),
        ("chat-selection-restore-activity", "crate::fork::read_state::restore_selection_activity(buffer, activity);"),
        ("chat-read-view", "crate::fork::read_state::begin_chat_view(self, ctx);"),
        ("chat-read-frame", "crate::fork::read_state::finish_frame(self, ctx);"),
        ("chat-connected-idle-repaint", "let any_connected = crate::fork::ui::connected_repaint_fallback(self, ctx, any_connected);"),
        ("message-graphemes-across-ansi", "let sections = crate::fork::ui::text::message_sections(msg_sections, matrix_emoji);"),
        ("message-grapheme-sections", "let msg_sections = sections.as_ref();"),
        ("matrix-chat-font-family", "let font_id = crate::fork::ui::text::matrix_chat_font(current_buf, font_id);"),
        ("message-emoji-spans", "for span in crate::fork::ui::text::render_spans(&s.text, matrix_emoji) {"),
        ("message-text-wrap", "let job = crate::fork::ui::text::body_wrap_job(ui, job);"),
        ("message-emoji-text-wrap", "let job = crate::fork::ui::text::body_wrap_job(ui, job);"),
        ("message-emoji-url", "let eurl = crate::fork::ui::text::render_emoji_url(&e, matrix_emoji, || eurl);"),
        ("credentials-defer-legacy-ssh", "if crate::fork::credentials::ssh_migration::deferred(self) { return; }"),
        ("credentials-start-legacy-ssh", "crate::fork::credentials::begin_ssh_migrations(&mut app, &cc.egui_ctx);"),
        ("credentials-start", "if app.fork.credentials.begin(&profile, &cc.egui_ctx) { continue; }"),
        ("credentials-cancel-connect", "self.fork.credentials.cancel(&prefix);"),
        ("credentials-fileshare-upload", "if !crate::fork::credentials::fileshare::ready_to_upload(self, &buf_id, &path) { return; }"),
        ("credentials-idle-status", "if crate::fork::credentials::show_idle_status(self, ui) { return; }"),
        ("credentials-poll", "crate::fork::ui::finish_frame(self, ctx);"),
        ("credentials-saved-ssh", "let ssh_secret = ssh_secret.filter(|secret| !secret.is_empty());"),
        ("credentials-fileshare-key", "pub(crate)\nfn jirafeau_keychain_key(kind: &str, base_url: &str) -> String {\nlet url = crate::ui::fileshare::normalize_base_url(base_url).unwrap_or_else(|_| base_url.trim().to_string());\nformat!(\"fileshare:jirafeau:{kind}:{url}\")\n}"),
        ("settings-schema", "pub fork: crate::fork::session::ForkSettings,"),
        ("settings-legacy-markers", "#[serde(default, skip_serializing, deserialize_with = \"crate::fork::session::deserialize_legacy_markers\")]\npub(crate) read_markers: HashMap<String, crate::fork::session::SavedReadMarker>,"),
        ("settings-recovery-state", "let mut settings_recovery = crate::fork::session::SettingsRecovery::default();"),
        ("settings-load", "crate::fork::session::read_settings(cc, storage, &mut settings_recovery)\n} else {\nAppSettings::default()\n};"),
        ("settings-save-guard", "if self.fork.settings_recovery.saving_disabled() { return; }"),
        ("settings-default", "fork: Default::default(),"),
        ("edit-menu-install", "crate::fork::ui::edit_menu::install(&cc.egui_ctx);"),
        ("composer-addressed-paste-finish", "let fork_enter = crate::fork::ui::composer::after_paste(self, ctx, input_id, addressed_paste);"),
        ("composer-edit-output", "let mut edit = None;"),
        ("composer-edit-menu", "let text_edit = crate::fork::ui::composer::capture_room_editor(text_edit, input_id, &mut edit);"),
        ("composer-edit-result", "let edit = edit.expect(\"the composer was shown\");"),
        ("search-edit-menu", ".with_edit_menu()\n.desired_width((ui.available_width() - buttons_w).max(80.0)));"),
        ("app-state", "pub(crate) fork: crate::fork::ForkState,"),
        ("app-init", "fork: crate::fork::ForkState::load(settings.fork, settings.read_markers, settings.last_chat_buffer_name, settings_recovery, cc.egui_ctx.clone()),"),
        ("attach-drop-rejection", "let dropped_files = crate::fork::ui::attach::unclaimed_drop(self, ctx, dropped_files);"),
        ("relay-event-dispatch", "let Some(prefix) = crate::fork::ui::event_queue::event_prefix(self, prefix, &event) else { continue };"),
        ("session-queued-composer-input", "crate::fork::session::cancel_restore_on_queued_input(self, ctx);"),
        ("event-queue-context", "{ let prefix = crate::fork::ui::event_queue::register(self, &prefix, client.relay_event_session().cloned(), ctx);\nspawn_event_forwarder(prefix.clone(), per_conn_rx, self.shared_event_tx.clone());\n// fork-hook: event-queue-context-end\n}"),
        ("event-queue-context-end", "}"),
        ("event-queue-forward-context", "let ctx = crate::fork::ui::event_queue::take_context();"),
        ("event-queue-test-forwarder-cfg", "#[cfg(test)]"),
        ("event-queue-test-forwarder", "pub(crate) fn spawn_event_forwarder_for_test(app: &mut WeeChatApp, prefix: &str, session: Option<crate::fork::matrix::upload::RelaySession>, rx: mpsc::UnboundedReceiver<BackendEvent>, ctx: &egui::Context) { spawn_event_forwarder(crate::fork::ui::event_queue::register(app, prefix, session, ctx), rx, app.shared_event_tx.clone()); }"),
        ("event-queue-forward", "crate::fork::ui::event_queue::wake_forwarder(ctx.as_ref());"),
        ("attach-files", "if crate::fork::ui::attach::start(self, &buf_id, path.as_slice()) == crate::fork::ui::composer::Intercept::Handled { return; }"),
        ("session-new-profile-connection", "self.fork.selection_restore.connected_by_profile(&prefix);"),
        ("buffer-selection-user", "let origin = crate::fork::ui::take_selection_origin(self);"),
        ("thread-mention-jump", "if crate::fork::ui::side_panel::show_line(self, &buffer_id, &line_id) { return; }"),
        ("buffer-selection-target", "let Some(id) = crate::fork::matrix::threads::main_buffer_target(self, id) else { return };"),
        ("buffer-selected", "crate::fork::ui::buffer_selected(self, &id, origin);"),
        ("settings-save", "fork: self.fork.session.saved(),"),
        ("frame-tick", "crate::fork::ui::after_event_drain(ctx, applied_events, self.ctx_menu_state.is_some(), self, |app| app.ctx_menu_state = None);"),
        ("sidebar-visible", "if !crate::fork::ui::sidebar::visible(self, buffer) { continue; }"),
        ("chat-panel-budget", "let panel_budget = crate::fork::ui::panels::budget(self, root_ui);"),
        ("buffers-panel-visible", "if panel_budget.buffers_visible(self.show_buffers, &self.fork.panel_visibility) {"),
        ("nicklist-panel-visible", "let current_buf_has_nicklist = panel_budget.nicklist_visible(current_buf_has_nicklist && self.show_nicklist && any_connected && current_buffer_id.is_some(), root_ui.available_width(), &self.fork.panel_visibility);"),
        ("buffers-panel-size", ".exact_size(crate::fork::ui::sidebar::panel(self, root_ui, &panel_budget, buffers_max_w)).resizable(false)"),
        ("buffers-auto-width", "let preferred = self.buffers_width;"),
        ("buffers-panel-resize", "self.buffers_width = crate::fork::ui::panels::Side::Buffers.resized(root_ui, buffers_resp.response.rect, preferred);"),
        ("nicklist-panel-size", ".exact_size(panel_budget.nicklist_width(root_ui.available_width(), self.nicklist_width, nicks_max_w)).resizable(false)"),
        ("nicklist-panel-resize", "self.nicklist_width = crate::fork::ui::panels::Side::Nicklist.resized(root_ui, nicks_resp.response.rect, preferred);"),
        ("sidebar-row-label", "let name = crate::fork::ui::sidebar::row_name(self, buffer, name);"),
        ("chat-topic-filter-reservation", "crate::fork::ui::panels::topic_row(ui, filtered_count, |ui| {"),
        ("chat-row-layout", "ui.with_layout(crate::fork::ui::panels::message_layout(egui::Layout::left_to_right(egui::Align::TOP), stacked), |ui| {"),
        ("chat-row-metadata", "crate::fork::ui::panels::row_metadata(ui, |ui| {"),
        ("chat-row-prefix-width", "let col_width = crate::fork::ui::panels::prefix_width(ui, col_width, stacked);"),
        ("chat-row-measured-author", "let measured_w = crate::fork::ui::panels::author_width(measured_w, col_width, stacked);"),
        ("sidebar-upgrade-activity", "match crate::fork::ui::sidebar::activity(self, buffer) {\nBufferActivity::Highlight => (Color32::from_rgb(150, 50, 50).linear_multiply(0.3), Color32::from_rgb(255, 100, 100)),\nBufferActivity::Message   => (Color32::TRANSPARENT, text_primary),\nBufferActivity::Metadata  => (Color32::TRANSPARENT, text_secondary),\nBufferActivity::None      => (Color32::TRANSPARENT, text_muted),\n}\n};"),
        ("sidebar-upgrade-unread", "let unread = crate::fork::ui::sidebar::badge_unread(self, buffer, is_muted || is_root, unread);"),
        ("sidebar-upgrade-badge-activity", "let buf_activity = crate::fork::ui::sidebar::badge_activity(self, buffer, buf_activity);"),
        ("upgrade-attachment-picker", "if !crate::fork::ui::attach::claim_picker(self, ctx) {\nself.start_upload(buf_id, None);\n// fork-hook: upgrade-attachment-picker-end\n}"),
        ("upgrade-attachment-picker-end", "}"),
        ("upgrade-composer-id", "let (input_id, addressed_paste) = crate::fork::ui::composer::before_paste(self, ctx, input_id);"),
        ("upgrade-banner", "crate::fork::matrix::upgrades::banner(self, ui);"),
        ("matrix-alias-title", "crate::fork::ui::sidebar::show_title(self, ui, current_buffer_id.as_deref(), self.show_titlebar && !is_fset_buffer && !is_script_panel);"),
        ("chat-archived-upgrade-history", "let mut previous_day = crate::fork::matrix::upgrades::show_archive(self, ui, current_buffer_id.as_deref(), chat_start, &font_id, stacked, accent_color);"),
        ("chat-archived-upgrade-start", "let chat_start = crate::fork::matrix::upgrades::chat_start(self, current_buffer_id.as_deref(), chat_start);"),
        ("sidebar-leading", "crate::fork::ui::sidebar::leading(self, ui, buffer);"),
        ("sidebar-reveal-selection", "crate::fork::ui::sidebar::reveal_selection(&mut self.fork.selection_restore, ui, is_selected, &resp);"),
        ("name-emoji-image-loader", "pub(crate)\nasync fn fetch_image(url: &str) -> Result<egui::ColorImage, String> {\nlet bytes = fetch_image_bytes(url).await?;\ntokio::task::spawn_blocking(move || decode_image(&bytes)).await.map_err(|e| e.to_string())?\n}"),
        ("chat-row-frame-extension", "use crate::fork::ui::row::WithAttentionMargin as _;"),
        ("nicklist-label", "let label_res = if let Some(label) = crate::fork::ui::nicklist::label(self, ui, current_buffer_id.as_deref(), nick, &mut job) { label } else {\nlet label_res = ui.add(Label::new(job).truncate().sense(egui::Sense::click()));\n// fork-hook: nicklist-label-fallback\nlabel_res\n// fork-hook: nicklist-label-end\n};"),
        ("nicklist-label-fallback", "label_res\n// fork-hook: nicklist-label-end\n};"),
        ("nicklist-label-end", "};"),
        ("nicklist-label-response", "crate::fork::ui::nicklist::label_response(self, ui, current_buffer_id.as_deref(), nick, &label_res);"),
        ("nicklist-menu", "if crate::fork::ui::nicklist::menu_items(self, ui, current_buffer_id.as_deref(), nick) { return; }"),
        ("composer-strip", "crate::fork::ui::composer::strip(self, ui, current_buffer_id.as_deref());"),
        ("composer-paste", "if crate::fork::ui::composer::paste_focused(self, ctx, input_id, ctx.memory(|m| m.has_focus(input_id))) {\nif ctx.memory(|m| m.has_focus(input_id)) && self.pending_paste.is_none() {\nif let (Some(text), Some(buffer_id)) = (crate::ui::paste::take_multiline_paste(ctx), self.selected_buffer_id.clone()) {\nself.ask_about_paste(buffer_id, text);\n}\n}\n// fork-hook: composer-paste-end\n}"),
        ("composer-paste-end", "}"),
        ("composer-enter-result", "let enter_pressed = fork_enter || (res.lost_focus() && ctx.input(|i| i.key_pressed(Key::Enter)));"),
        ("composer-edit-buffer", "let (reply, mut input_buffer) = crate::fork::ui::composer::text_buffer(&mut self.input_text, &mut self.fork, self.selected_buffer_id.as_deref(), ctx, input_id);"),
        ("composer-text-edit", "let mut text_edit = crate::fork::ui::composer::room_editor(&mut input_buffer, reply)\n.id(input_id)\n.hint_text(hint)\n.font(font_id.clone())\n.margin(Margin::symmetric(8, 4))\n.lock_focus(true)\n.desired_width(ui.available_width() - 80.0);"),
        ("composer-thread-picker-keys", "crate::fork::ui::composer::take_thread_picker_keys(self, ctx);"),
        ("composer-keep-pending", "if !crate::fork::ui::command_picker::has_pending(self) {\nself.remote_completion = None;\n// fork-hook: composer-keep-pending-end\n}"),
        ("composer-keep-pending-end", "}"),
        ("composer-input-keys", "let keys = crate::fork::ui::composer::EditKeys { tab: tab_pressed, history_up, history_down, enter: enter_pressed, escape: escape_pressed };"),
        ("composer-edit", "let claimed = crate::fork::ui::composer::after_editor(self, ui, current_buffer_id.as_deref(), &edit, keys);"),
        ("composer-unclaimed-navigation", "let (tab_pressed, history_up, history_down) = claimed.unclaimed_navigation(keys);"),
        ("composer-ignore-picker-navigation", "let any_other_key = any_other_key && !keys.navigation_pressed();"),
        ("chat-side-panel", "let stacked = crate::fork::ui::side_panel::before_chat(self, root_ui, &panel_budget);"),
        ("chat-load-older-status", "if crate::fork::ui::history::status(self, ui, buf_id) == crate::fork::ui::composer::Intercept::Pass {"),
        ("chat-load-older-status-end", "}"),
        ("chat-history-scroll-animation", ".animated(!crate::fork::matrix::history::restoring_viewport(self, current_buffer_id.as_deref()))"),
        ("chat-space-scroll-start", ".stick_to_bottom(crate::fork::ui::history::stick_to_bottom(self, current_buffer_id.as_deref(), true))"),
        ("chat-history-selection-start", "crate::fork::ui::history::keep_selection_start(self, &id);"),
        ("chat-history-skip-selection-fetch", "if !self.fork.history.retaining(&id) && !crate::fork::ui::history::fetch_space_lines(self, &id, client, &raw_id) {\nif !(is_panel && client.supports_completion()) {\nclient.fetch_lines(&raw_id, lines);\n}\n// fork-hook: chat-history-skip-selection-fetch-end\n}"),
        ("chat-history-skip-selection-fetch-end", "}"),
        ("chat-history-selection", "let lines = crate::fork::ui::history::selection_lines(self, &id, lines);"),
        ("chat-history-keep-revealed", "let at_bottom = crate::fork::ui::history::trim_at_bottom(self, current_buffer_id.as_deref(), at_bottom);"),
        ("chat-visit-boundary", "let visit_boundary = crate::fork::timeline::visit_boundary(self, current_buffer_id.as_deref());"),
        ("chat-visit-index", "let mut row_indices = chat_start..;"),
        ("chat-visit-position", "let past_visit_marker = crate::fork::timeline::past_visit_marker(visit_boundary, index, past_visit_marker);"),
        ("chat-day-separator", "crate::fork::ui::days::show_room(ui, row_scope.chat, &mut previous_day, line);"),
        ("chat-row-projection", "let (row_scope, reply_rows) = crate::fork::ui::row::before_rows(self, current_buffer_id.as_deref(), messages, chat_start, show_filtered_here, search_query.as_deref());"),
        ("message-span-scope", "let matrix_emoji = crate::fork::ui::text::buffer_emoji_enabled(self, current_buffer_id.as_deref());"),
        ("chat-row-skip-context", "if reply_rows.hides(line) { continue; }"),
        ("chat-row-jump-highlight", ".map(|(id, since, scrolled)| (reply_rows.anchor_for(id), since, scrolled))\n.filter(|(id, _, _)| *id == line.id)\n.map(|(_, since, _)| 1.0 - since.elapsed().as_secs_f32() / JUMP_MARK_SECS)\n.filter(|f| *f > 0.0);"),
        ("chat-row-jump-scroll", "crate::fork::ui::row::scroll_projected_jump(&reply_rows, id, line, &row_resp.response, scrolled);"),
        ("chat-row-reply-card", "crate::fork::ui::row::reply_before_body(self, ui, current_buffer_id.as_deref(), &reply_rows, line);"),
        ("chat-observe-scroll", "crate::fork::ui::row::after_scroll(self, ctx, current_buffer_id.as_deref(), &chat_scroll);"),
        ("chat-row-replace", "let replacement = crate::fork::ui::row::replace(self, ui, current_buffer_id.as_deref(), line, &reply_rows);"),
        ("chat-row-replace-slot", "let row_resp = if let Some(response) = replacement { response } else {"),
        ("chat-row-attention-begin", "let (row_bg, attention) = row_scope.attention(self, ui, line, accent_color, row_bg);"),
        ("chat-row-attention-margin", ".with_attention_margin(&attention)"),
        ("chat-row-attention-finish", "crate::fork::ui::row::after_render(self, ui, current_buffer_id.as_deref(), index, line, row_rect, attention);"),
        ("chat-row-replace-response", "row_resp\n// fork-hook: chat-row-replace-slot-end\n};"),
        ("chat-row-replace-slot-end", "};"),
        ("chat-row-group-authors", "let grouped = crate::fork::ui::row::group(self, row_scope.matrix_id(), prev_shown, line, grouped);"),
        ("chat-row-group-predecessor", "prev_shown = crate::fork::ui::row::grouping_predecessor(&reply_rows, prev_shown);"),
        ("chat-row-author-cap", "let (measured_w, cap_px) = crate::fork::ui::row::measure_author(self, ui, row_scope.matrix_id(), line, nick_mode.map(|mode| (mode, nick_mode_style(mode))), &font_id, &render_theme, measured_w, cap_px, stacked);"),
        ("chat-row-author", "crate::fork::ui::row::show_author(self, ui, &row_scope, line, prefix_job, stacked, measured_w, col_width, cap_px, |job| Label::new(job).extend());"),
        ("chat-row-after-body", "crate::fork::ui::row::after_body(self, ui, row_scope.matrix_id(), line);"),
        ("chat-row-menu-hit", "let row_rect = crate::fork::ui::row::menu_rect(ui, row_rect);"),
        ("chat-row-capture-menu", "crate::fork::ui::row::capture_menu(self, current_buffer_id.as_deref(), line);"),
        ("chat-row-art-layout", "let job = crate::fork::ui::row::art_layout(ui, row_scope.matrix_id().filter(|_| current_buffer_kind == \"private\"), job);"),
        ("parsed-link-layout", "let (link_resp, link_rows) = crate::fork::ui::link_click::layout(ui, egui::Label::new(job).sense(egui::Sense::hover()));"),
        ("parsed-link-click", "let click_at = click_at.filter(|point| crate::fork::ui::link_click::claim(&link_resp, Some(*point), &link_rows));"),
        ("row-menu-open-url", "if crate::fork::ui::link_click::claim_frame(ctx) {\nctx.open_url(egui::OpenUrl::new_tab(u.clone()));\n// fork-hook: row-menu-open-url-end\n}"),
        ("row-menu-open-url-end", "}"),
        ("chat-row-menu", "close_ctx_menu |= crate::fork::ui::row::menu_items(self, ui);"),
        ("chat-row-menu-tail", "close_ctx_menu |= crate::fork::ui::row::menu_tail(self, ui);"),
        ("chat-row-close-menu", "crate::fork::ui::row::close_menu(self);"),
    ]),
    ("src/ui/read_sync.rs", &[
        ("chat-selection-read-sync", "if crate::fork::read_state::tracked(self, buffer_id) { return false; }"),
        ("chat-read-sync-left", "if crate::fork::read_state::tracked(self, buffer_id) { return; }"),
        ("chat-follow-on-selection", "if crate::fork::read_state::tracked(self, buffer_id) { return; }"),
        ("relay-read-sync-tick", "crate::fork::read_state::sync_tick(self, ctx, Instant::now());"),
        ("relay-read-sync-earned", "if crate::fork::read_state::tracked(self, &id) { return; }"),
        ("relay-read-refresh-confirmed", "if self.sync_read_weechat && crate::fork::read_state::refresh_confirmed_read(self, buffer_id) { return; }"),
    ]),
    ("src/ui/topic_editor.rs", &[
        ("topic-destination", "destination: crate::fork::ui::deferred::Destination,"),
        ("topic-capture", "destination: crate::fork::ui::deferred::Destination::capture(self, buffer_id.to_owned()),"),
        ("topic-account-change", "if self.topic_editor.as_ref().is_some_and(|editor| editor.destination.matrix_account_changed(self)) {\nself.topic_editor = None;\n}"),
        ("topic-confirm-destination", "let issue = self.topic_editor.as_ref().and_then(|editor| editor.destination.issue(self));"),
        ("topic-destination-reason", "crate::fork::ui::deferred::show_issue(ui, issue);"),
        ("topic-confirm-current", "let save = save && issue.is_none();"),
        ("topic-edit-menu", ".with_edit_menu()\n.hint_text(\"No topic\"),\n);"),
    ]),
    ("src/ui/channel_list.rs", &[
        ("channel-list-program-selection", "crate::fork::ui::program_selection(self);"),
        ("channel-filter-edit-menu", "ui.add(egui::TextEdit::singleline(&mut list.query).hint_text(\"Search names and topics…\").desired_width(260.0).with_edit_menu());"),
    ]),
    ("src/ui/mentions.rs", &[
        ("mentions-filter-edit-menu", "ui.add(egui::TextEdit::singleline(&mut self.mentions.query).hint_text(\"Filter…\").desired_width(200.0).with_edit_menu());"),
    ]),
    ("src/ui/scripts.rs", &[
        ("script-action-destination", "confirm_destination: Option<crate::fork::ui::deferred::Destination>,"),
        ("script-action-issue", "confirm_issue: Option<&'static str>,"),
        ("script-download-check-destination", "check_download_destination: Option<crate::fork::ui::deferred::Destination>,"),
        ("script-download-prompt-destination", "download_prompt_destination: Option<crate::fork::ui::deferred::Destination>,"),
        ("script-download-capture", "self.script_state.check_download_destination = Some(crate::fork::ui::deferred::Destination::capture(self, buffer_id.to_owned()));"),
        ("script-download-expire", "self.script_state.check_download_destination = None;"),
        ("script-download-check-finish", "let destination = self.script_state.check_download_destination.take();"),
        ("script-download-own-prompt", "self.script_state.download_prompt_destination = destination;"),
        ("script-download-confirm-destination", "let issue = crate::fork::ui::deferred::captured_issue(self, self.script_state.download_prompt_destination.as_ref(), &buffer_id);"),
        ("script-download-destination-reason", "crate::fork::ui::deferred::show_issue(ui, issue);"),
        ("script-download-confirm-current", "let enable = enable && issue.is_none();"),
        ("script-download-enabled", "self.script_state.download_prompt_destination = None;"),
        ("script-download-dismissed", "self.script_state.download_prompt_destination = None;"),
        ("script-action-capture-open", "if self.script_state.confirm.is_none() { self.script_state.confirm_destination = Some(crate::fork::ui::deferred::Destination::capture(self, buffer_id.to_owned())); }"),
        ("script-action-confirm-destination", "self.script_state.confirm_issue = self.script_state.confirm_destination.as_ref().and_then(|destination| destination.issue_at(self, buffer_id));"),
        ("script-action-destination-reason", "crate::fork::ui::deferred::show_issue(ui, state.confirm_issue);"),
        ("script-action-confirm-current", "let yes = yes && state.confirm_issue.is_none();"),
        ("scripts-filter-edit-menu", ".with_edit_menu()\n.desired_width((ui.available_width() * 0.35).clamp(160.0, 360.0)));"),
    ]),
    ("src/ui/fset.rs", &[
        ("fset-filter-edit-menu", "let edit = edit.with_edit_menu();"),
        ("fset-value-edit-menu", "let res = ui.put(rect.shrink2(egui::vec2(0.0, 2.0)), TextEdit::singleline(&mut state.edit_value).font(font_id.clone()).with_edit_menu_id((\"fset-value\", &opt.name)));"),
        ("fset-detail-edit-menu", ".with_edit_menu_id((\"fset-detail\", &opt.name))\n.desired_width((ui.available_width() - 150.0).max(160.0)),\n);"),
    ]),
    ("src/ui/paste.rs", &[
        ("tracked-paste-join", "if crate::fork::ui::composer::join_paste(self, ctx, &paste.buffer_id, &paste.lines) { return; }"),
        ("paste-captured-destination", "pub(crate) destination: crate::fork::ui::deferred::Destination,"),
        ("paste-queue-captured-destination", "pub(crate) destination: crate::fork::ui::deferred::Destination,"),
        ("paste-capture", "let destination = crate::fork::ui::deferred::Destination::capture(self, buffer_id.clone());"),
        ("paste-resolve-action", "if !crate::fork::ui::deferred::paste_action(self, &paste.destination.clone(), send || join || upload || share, join) { return; }"),
        ("paste-queue-carry-destination", "destination: paste.destination,"),
        ("paste-share-check-destination", "if paste.destination.issue(self).is_some() { return; }"),
        ("paste-queue-check-destination", "let destination = queue.destination.clone();"),
        ("paste-queue-address", "if !crate::fork::ui::deferred::validate_paste_queue(self, &destination, &buffer_id) { return; }"),
        ("upgrade-paste-cursor", "crate::ui::input::set_cursor(ctx, crate::fork::ui::composer::input_id(self, crate::ui::input::input_id()), self.input_text.chars().count());"),
    ]),
    ("src/ui/input.rs", &[
        ("composer-wire-finish", "if crate::fork::ui::composer::finish_wire_input(self) { return; }"),
        ("deferred-sysinfo-capture", "let tx = crate::fork::ui::deferred::CompletionSender::new(self, tx, &self.fork.deferred.sysinfo_results, &buffer_id);"),
        ("deferred-np-capture", "let tx = crate::fork::ui::deferred::CompletionSender::new(self, tx, &self.fork.deferred.np_results, &buffer_id);"),
        ("composer-record-history", "pub(crate)\nfn record_history(&mut self, msg: String) {\nif chat_crypto::is_sensitive_command(&msg) {return;}\nif self.command_history.back().map(|s| s.as_str()) != Some(&msg) {\nself.command_history.push_back(msg);\nif self.command_history.len() > 100 {\nself.command_history.pop_front();\n}\n}\n}"),
        ("composer-request-completion", "} else if crate::fork::ui::command_picker::request(self, ctx, id, Self::request_remote_completion) {"),
        ("composer-complete-at-caret", "if !crate::fork::ui::command_picker::complete_at_caret(&mut self.fork, &*conn.client, raw_id, &self.input_text, &tag) {\nconn.client.complete(raw_id, &self.input_text, self.input_text.chars().count(), &tag);\n// fork-hook: composer-complete-at-caret-end\n}"),
        ("composer-complete-at-caret-end", "}"),
        ("composer-offer-matches", "if crate::fork::ui::command_picker::offer(self, &pending, &reply, &mut matches) { return; }"),
        ("composer-local-send", "crate::fork::ui::send_reveal::sent(self, &buffer_id, &msg);"),
        ("input-join-target", "crate::fork::ui::profile_card::track_switch(self, &msg);"),
        ("composer-save-switch", "let previous_switch = crate::fork::ui::composer::save_switch_for_send(self, &msg);"),
        ("composer-wire-refusal", "if crate::fork::ui::composer::wire_refused(self) { crate::fork::ui::composer::finish_refused_wire_input(self, previous_switch); return; }"),
        ("input-switch-target", "crate::fork::ui::profile_card::track_switch(self, &msg);"),
        ("direct-wire-query", "let wire = crate::fork::ui::profile_card::wire_query(self, &buffer_id, command);"),
        ("direct-wire-query-text", "let command = wire.as_ref();"),
        ("command-switch-target", "crate::fork::ui::profile_card::track_switch(self, command);"),
        ("composer-wire-message", "if !crate::fork::ui::composer::wire_input(self, &buffer_id, &msg) {\n// fork-hook: composer-wire-query\nlet msg = crate::fork::ui::profile_card::wire_query(self, &buffer_id, &msg);\nclient.send_message(&raw_id, &msg);\n// fork-hook: composer-wire-message-end\n}"),
        ("composer-wire-query", "let msg = crate::fork::ui::profile_card::wire_query(self, &buffer_id, &msg);"),
        ("composer-wire-message-end", "}"),
        ("composer-pre-send", "if crate::fork::ui::composer::pre_send(self, &msg) == crate::fork::ui::composer::Intercept::Handled { return; }"),
        ("cycle-buffer-visible", "let order = crate::fork::ui::sidebar::cycle_order(self, order);"),
        ("cycle-buffer-fallback", "let Some(new_id) = crate::fork::ui::sidebar::cycle_target(self, new_id) else { return };"),
        ("numbered-buffer-visible", ".filter(|b| crate::fork::ui::sidebar::visible(self, b))\n.map(|b| b.id.clone())\n.collect();"),
        ("unread-buffer-visible", "if !crate::fork::ui::sidebar::visible(self, buf) { continue; }"),
        ("unread-upgrade-jump", "if crate::fork::matrix::upgrades::jump_unread(self, &id) { return; }"),
        ("unread-upgrade-activity", "if crate::fork::ui::sidebar::has_unread(self, buf, false) { return crate::fork::ui::sidebar::select_unread(self, buf.id.clone()); }"),
    ]),
    ("src/ui/quick_switcher.rs", &[
        ("switcher-edit-menu", ".with_edit_menu()\n.desired_width(f32::INFINITY),\n);"),
        ("switcher-ime-focus", "if crate::fork::ui::edit_menu::switcher_needs_focus(&edit) {"),
        ("switcher-ime-focus-end", "}"),
        ("quick-switcher-visible", ".filter(|(_, b)| crate::fork::ui::sidebar::visible(self, b))\n.filter_map(|(idx, b)| {\nlet by_name = fuzzy_score(&query, &b.name.to_lowercase());\n// Full name (\"irc.libera.#rust\") also matches, at a discount.\nlet by_full = fuzzy_score(&query, &b.full_name.to_lowercase()).map(|s| s - 15);\nlet mut score = by_name.max(by_full)?;\nscore += match b.activity {\nBufferActivity::Highlight => 30,\nBufferActivity::Message => 10,\n_ => 0,\n};\nSome((score, idx))\n})\n.collect();"),
    ]),
    ("src/ui/settings.rs", &[
        ("settings-edit-menu-import", "use crate::fork::ui::edit_menu::WithEditMenu as _;"),
        ("settings-highlight-edit-menu", "let edit = edit.with_edit_menu();"),
        ("credentials-save-profile", "if !crate::fork::credentials::save::profile(self, old.as_ref(), &profile)? {"),
        ("credentials-save-profile-end", "}"),
        ("credentials-cancel-edit", "crate::fork::credentials::manual::cancel_edit(self);"),
        ("credentials-edit-wallet-note", "crate::fork::credentials::manual::edit_note(self, ui);"),
        ("credentials-session-escape", "if crate::fork::credentials::manual::connections_should_close(self, ui) {"),
        ("credentials-close-connections", "crate::fork::credentials::manual::close_connections(self);"),
        ("credentials-session-prompt", "crate::fork::credentials::manual::show_prompt(self, ui.ctx());"),
        ("credentials-cancel-button", "self.fork.credentials.show_cancel(ui, &prefix, &mut do_disconnect);"),
        ("credentials-profile-status", "self.fork.credentials.show_status(ui, profile, idx, self.conn_show_add, &mut do_manual_connect);"),
        ("credentials-cancel-disconnect", "self.fork.credentials.cancel(&prefix);"),
        ("credentials-manual-action", "let mut do_manual_connect = None;"),
        ("credentials-manual-connect", "if crate::fork::credentials::manual::record_connect(idx, &mut do_manual_connect) { return; }"),
        ("credentials-queue-actions", "let (do_edit, do_delete) = crate::fork::credentials::manual::queue(self, do_manual_connect, do_edit, do_delete, ui.ctx());"),
        ("credentials-block-add", "let toggle_add = toggle_add && !crate::fork::credentials::manual::blocks_add(self);"),
        ("credentials-fileshare-settings", "let passwords_ready = crate::fork::credentials::fileshare::show_status(self, ui, url_focused);"),
        ("credentials-fileshare-upstream-ready", "let url_focused = url_focused || !passwords_ready;"),
        ("credentials-fileshare-edit", "let resp = ui.add_enabled(passwords_ready, egui::TextEdit::singleline(value).password(true).hint_text(\"none\").desired_width(220.0));"),
        ("credentials-fileshare-save", "if passwords_ready {\nif resp.lost_focus() && ui.data(|d| d.get_temp::<bool>(dirty_id).unwrap_or(false)) {\nui.data_mut(|d| d.remove::<bool>(dirty_id));\nself.save_jirafeau_password(kind);\n}\n// fork-hook: credentials-fileshare-save-end\n}"),
        ("credentials-fileshare-save-end", "}"),
        ("credentials-ssh-edit-hint", ".hint_text(crate::fork::credentials::manual::SSH_INPUT_HINT));"),
        ("credentials-ssh-test-secret", "let secret = Some(self.editing_ssh_password.clone()).filter(|s| !s.is_empty());"),
        ("credentials-ssh-test-profile", "let profile = profile.clone();"),
        ("credentials-ssh-test", "let outcome = crate::fork::credentials::test_ssh(&profile, spec);"),
    ]),
    ("src/ui/secure_storage.rs", &[
        ("credentials-keyring-turn", "let turn = crate::fork::credentials::provider_turn()?;"),
        ("credentials-keyring-turn-lifetime", "let _turn = turn;"),
        ("credentials-local-save-turn", "let _turn = crate::fork::credentials::local_provider_turn()?;"),
        ("credentials-local-delete-turn", "let _turn = crate::fork::credentials::local_provider_turn()?;"),
        ("credentials-local-load-turn", "let _turn = crate::fork::credentials::local_provider_turn()?;"),
        ("credentials-kwallet-save", "if let Some(result) = crate::fork::credentials::save_for_desktop(key, password) { return result; }"),
        ("credentials-kwallet-delete", "if let Some(result) = crate::fork::credentials::delete_for_desktop(key) { return result; }"),
        ("credentials-kwallet-load", "if let Some(result) = crate::fork::credentials::load_for_desktop(key) { return result; }"),
    ]),
];

// Long hooks include a retained upstream block. Pin the lines from the marker
// through the closing token without copying upstream widgets into this table.
// The hash is SHA-256 of the left-trimmed lines joined by newline, with no final newline.
const LONG_HOOKS: &[(&str, usize, &str)] = &[
    ("buffers-panel-visible", 432, "6cd19c583122872e25f8aba359733d12fa7cf93766d18c1e06d56f6b5b872b76"),
    ("buffers-panel-size", 410, "cecb8dbeae78a7b927b365e8167aa0127ccbe781985586adf5978d86db54c04b"),
    ("nicklist-panel-size", 153, "ccb936c70893c84bc9186ae25bfce5ab3b2b446552517093340783c62c6c9d3a"),
    ("chat-topic-filter-reservation", 30, "d1553203528e2c155b4204da6cb3f8fedcb181edb18c576bb4a8198cd25a55df"),
    ("chat-history-scroll-animation", 565, "6d9be510fee9690c50840d340c74a80a40524ce50e8841a0ce70083986735086"),
    ("chat-load-older-status", 25, "0f803cd1e15240d113497fba2b5197c6a1e98c695880ccc149879eb93c731933"),
    ("chat-row-replace-slot", 321, "c5585d1f52c5b829c01bb97a5498af5b2232e269390811d8dc44df0beab9988c"),
    ("chat-row-attention-margin", 311, "c99abaddb7ea92f48ef0f108493a97857841eff54409d7d35a2f5bb2a3fe059c"),
    ("chat-row-layout", 307, "37d41cbde73c234ea6886f0bfacc964ed26d961087546d87f19fd4ad55ef8cef"),
    ("chat-row-metadata", 66, "fa7f88ce65be4a9a8d091683a23bf9033ab1a111989a5668a9bd737b12928fcf"),
    ("message-emoji-spans", 35, "074020fc4ed5f78cfdbe5de21bdd0075117b61db25db8ed928f4afbcf5ac3c95"),
    ("composer-request-completion", 50, "f178172c82a747b271e699ee9be559764659f82fd24da08ad4483e45ba7f981c"),
];

fn matches_hook<'a>(id: &str, expected: &str, source: impl Iterator<Item = &'a str>) -> bool {
    let mut source = source.map(str::trim_start);
    if let Some((_, count, digest)) = LONG_HOOKS.iter().find(|(marker, _, _)| *marker == id) {
        let statement = source.take(*count).collect::<Vec<_>>().join("\n");
        return format!("{:x}", Sha256::digest(statement.as_bytes())) == *digest;
    }
    expected.lines().all(|line| source.next() == Some(line))
}

fn scan(root: &Path, directory: &Path, seen: &mut HashSet<&'static str>) {
    for entry in fs::read_dir(root.join(directory)).unwrap() {
        let entry = entry.unwrap();
        let file_type = entry.file_type().unwrap();
        let path = directory.join(entry.file_name());
        if file_type.is_dir() {
            scan(root, &path, seen);
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let Ok(source) = String::from_utf8(fs::read(entry.path()).unwrap()) else {
            continue;
        };
        let expected = HOOKS.iter().find(|(file, _)| path == Path::new(file));
        let mut lines = source.lines().peekable();
        while let Some(line) = lines.next() {
            let Some(marker) = line.trim().strip_prefix("// fork-hook: ") else {
                continue;
            };
            let (id, call) = expected
                .and_then(|(_, hooks)| hooks.iter().find(|(id, _)| *id == marker))
                .unwrap_or_else(|| panic!("{} has unexpected hook {marker}", path.display()));
            assert!(seen.insert(id), "{} has a duplicate hook {id}", path.display());
            // Keep scanning inside this span so nested markers are verified too.
            assert!(
                matches_hook(id, call, lines.clone()),
                "{} hook {id} differs from its registered source starting with {}",
                path.display(),
                call.lines().next().unwrap()
            );
        }
    }
}

#[test]
fn fork_hook_markers_are_unique_and_documented_in_their_own_files() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut seen = HashSet::new();
    scan(root, Path::new("src"), &mut seen);
    let docs = fs::read_to_string(root.join("docs/fork.md")).unwrap();
    let mut heading = None;
    let mut documented = HashSet::new();
    for line in docs.lines() {
        if let Some(file) = line.strip_prefix("#### `").and_then(|file| file.strip_suffix('`')) {
            heading = Some(file);
        }
        if let Some((id, _)) = line.strip_prefix("| `").and_then(|row| row.split_once("` |")) {
            assert!(documented.insert((heading, id)), "duplicate hook row {id}");
        }
    }
    for (file, hooks) in HOOKS {
        for (id, _) in *hooks {
            assert!(seen.contains(id), "{file} is missing hook {id}");
            assert!(documented.remove(&(Some(*file), *id)), "docs/fork.md is missing {id} under {file}");
        }
    }
    assert!(documented.iter().all(|(file, _)| file.is_none()), "unexpected hook rows: {documented:?}");
}

#[test]
fn hook_inventory_rejects_appended_statement_and_changed_continuation() {
    let source = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui/app.rs"))
        .unwrap();
    let (_, hooks) = HOOKS.iter().find(|(file, _)| *file == "src/ui/app.rs").unwrap();
    let cases = [
        ("deferred-share-track-id", "let share_id = buf_id.clone();",
         "let share_id = buf_id.clone(); drop(share_id.clone());"),
        ("composer-text-edit", ".id(input_id)", ".id(input_id.with(\"wrong-editor\"))"),
    ];
    for (id, original, replacement) in cases {
        let (_, expected) = hooks.iter().find(|(marker, _)| *marker == id).unwrap();
        let marker = format!("// fork-hook: {id}\n");
        let (_, statement) = source.split_once(&marker).unwrap();
        assert!(matches_hook(id, expected, statement.lines()), "{id}");
        assert!(statement.lines().take(2).any(|line| line.trim_start() == original));
        let changed = statement.replacen(original, replacement, 1);
        assert!(!matches_hook(id, expected, changed.lines()), "{id} accepted an edit");
    }
}

mod footprint;
