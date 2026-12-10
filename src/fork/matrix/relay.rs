use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use std::time::{Duration, Instant};

use crate::relay::models::{Buffer, Line, WeeChatResponse};
use crate::ui::app::WeeChatApp;

use super::meta::MatrixStore;

impl MatrixStore {
    /// A repeated add can update the highlight even when its text is unchanged.
    pub fn update_reprinted_highlight(&self, buffer: &mut Buffer, pos: usize, line: &Line) {
        if self.buffer(&buffer.id).is_some() {
            let existing = &mut std::sync::Arc::make_mut(&mut buffer.messages)[pos];
            existing.highlight = line.highlight;
            existing.notify = line.notify;
        }
    }

    /// The Matrix plugin updates existing rows in place. Preserve omitted fields
    /// even when a new tag list or message was supplied by the relay.
    pub fn change_retained_line(
        &mut self,
        buffer_id: &str,
        line: &mut Line,
        obj: &Map<String, Value>,
        parse_date: impl Fn(Option<&Value>) -> DateTime<Utc>,
    ) -> bool {
        let Some(highlight) = self.change_line(buffer_id, &line.id, obj, Some(&line.message)) else {
            return false;
        };

        let prefix = obj
            .get("prefix")
            .and_then(Value::as_str)
            .unwrap_or(&line.prefix);
        let message = obj
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or(&line.message);
        let displayed = obj
            .get("displayed")
            .and_then(Value::as_bool)
            .unwrap_or(line.displayed);
        let timestamp = obj
            .get("date")
            .map_or(line.timestamp, |date| parse_date(Some(date)));
        if line.prefix != prefix || line.message != message {
            *line = Line::new(
                line.id.clone(),
                timestamp,
                prefix.to_owned(),
                message.to_owned(),
                displayed,
                highlight,
            );
        } else {
            line.timestamp = timestamp;
            line.displayed = displayed;
            line.highlight = highlight;
            line.notify = highlight;
        }
        true
    }

    /// Local-variable events carry a complete buffer. They can restore a value
    /// already changed by a single-buffer GET, which the IRC lag cache didn't see.
    pub fn needs_buffer_delta(&self, buffer_id: &str, vars: &Map<String, Value>) -> bool {
        self.buffer(buffer_id).is_some()
            || vars.get("plugin").and_then(Value::as_str) == Some("matrix")
    }
}

pub(crate) struct BufferListRetry {
    generation: u64,
    rejections: u8,
    due: Option<Instant>,
}

pub fn accept_buffer_list(
    app: &mut WeeChatApp,
    conn: &str,
    response: &WeeChatResponse,
    parse_id: impl Fn(&Value) -> Option<String>,
) -> bool {
    let generation = response.socket_generation;
    if generation.is_some() && generation != connected_generation(app, conn) {
        return false;
    }
    if valid_buffer_list(response, parse_id) {
        if app.fork.buffer_list_retries.remove(conn).is_some() {
            app.log_conn_for(conn, "GET /api/buffers accepted after rejection");
        }
        return true;
    }
    let reason = if response.code.is_some_and(|code| !(200..300).contains(&code)) {
        "unsuccessful response"
    } else {
        "malformed buffer list"
    };
    let Some(generation) = generation else {
        app.log_conn_for(conn, format!("GET /api/buffers rejected: {reason}"));
        return false;
    };
    let initial = || BufferListRetry { generation, rejections: 0, due: None };
    let retry = app.fork.buffer_list_retries.entry(conn.to_owned()).or_insert_with(initial);
    if retry.generation != generation {
        *retry = initial();
    }
    retry.rejections += 1;
    if retry.rejections == 3 {
        app.fork.buffer_list_retries.remove(conn);
        app.log_conn_for(conn, format!("GET /api/buffers third invalid response ({reason}); using upstream parser"));
        return true;
    }
    let delay = u64::from(retry.rejections);
    retry.due = Some(Instant::now() + Duration::from_secs(delay));
    app.log_conn_for(conn, format!("GET /api/buffers rejected: {reason}; retry in {delay} s"));
    false
}

fn connected_generation(app: &WeeChatApp, conn: &str) -> Option<u64> {
    app.connections.iter().find(|handle| handle.prefix == conn)?.client.matrix_input_session()
}

pub(crate) fn retry_buffer_lists(app: &mut WeeChatApp, ctx: &egui::Context, now: Instant) {
    let mut sent = Vec::new();
    app.fork.buffer_list_retries.retain(|conn, retry| {
        let Some(handle) = app.connections.iter().find(|handle| handle.prefix == *conn) else {
            return false;
        };
        if handle.client.matrix_input_session() != Some(retry.generation) {
            return false;
        }
        if let Some(due) = retry.due {
            if due > now {
                ctx.request_repaint_after(due - now);
            } else {
                retry.due = None;
                let queued = handle.client.refetch_buffer_list(retry.generation);
                sent.push((conn.clone(), queued));
                return queued;
            }
        }
        true
    });
    for (conn, queued) in sent {
        app.log_conn_for(&conn, if queued {
            "GET /api/buffers retry queued"
        } else {
            "GET /api/buffers retry dropped: relay socket changed or closed"
        });
    }
}

/// A refresh is atomic. Validate every entry before buffer parsing updates MatrixStore.
fn valid_buffer_list(
    response: &WeeChatResponse,
    parse_id: impl Fn(&Value) -> Option<String>,
) -> bool {
    if response.code.is_some_and(|code| !(200..300).contains(&code)) {
        return false;
    }
    let entries = match &response.body {
        Some(Value::Array(entries)) => entries.as_slice(),
        Some(entry @ Value::Object(_)) => std::slice::from_ref(entry),
        _ => return false,
    };
    let mut seen = std::collections::HashSet::new();
    entries.iter().all(|entry| {
        (entry.get("name").or_else(|| entry.get("short_name")))
            .and_then(Value::as_str)
            .is_some()
            && entry.get("local_variables").is_none_or(Value::is_object)
            && entry.get("id").and_then(&parse_id).is_some_and(|id| seen.insert(id))
    })
}

fn server_login(obj: &Map<String, Value>) -> Option<(&str, &str)> {
    let vars = obj.get("local_variables")?.as_object()?;
    if vars.get("plugin")?.as_str()? != "matrix" || vars.get("type")?.as_str()? != "server" {
        return None;
    }
    Some((vars.get("server")?.as_str()?, vars.get("nick").and_then(Value::as_str).unwrap_or("")))
}

pub fn buffer_list_accounts(app: &mut WeeChatApp, conn: &str, body: &[&Value]) {
    if body.is_empty() {
        return;
    }
    let owners = MatrixStore::collect_owners(body.iter().filter_map(|value| server_login(value.as_object()?)));
    apply_owners(app, conn, owners);
}

fn apply_owners(
    app: &mut WeeChatApp,
    conn: &str,
    owners: std::collections::HashMap<String, std::sync::Arc<str>>,
) {
    let changed = app.fork.matrix.set_owners(conn, owners);
    for (id, had_owner) in changed {
        if app.selected_buffer_id.as_deref() == Some(&id) {
            crate::fork::ui::composer::rekey(app, &id);
        }
        crate::fork::ui::deferred::invalidate(app, |buffer| buffer == id);
        crate::fork::read_state::account_changed(app, &id);
        if had_owner {
            crate::fork::ui::profile_card::close(app, |buffer| buffer == id);
            app.fork.thread_counts.remove(&id);
            app.fork.history.close(&id);
            app.pending_weechat_lines.remove(&id);
            if let Some(buffer) = app.buffer_by_id_mut(&id) {
                buffer.messages = Default::default();
                buffer.nicks = Default::default();
                buffer.last_read_id = None;
                buffer.visit_start_marker_id = None;
                buffer.activity = crate::relay::models::BufferActivity::None;
                buffer.unread_count = 0;
            }
            if app.selected_buffer_id.as_deref() == Some(&id) {
                if let Some((client, raw)) = app.client_for_buffer(&id) {
                    client.fetch_lines(&raw, crate::ui::app::INITIAL_LINES);
                }
            }
        }
    }
}

pub fn buffer_delta_account(app: &mut WeeChatApp, conn: &str, id: &str, obj: &Map<String, Value>) {
    if !obj.contains_key("local_variables") {
        return;
    }
    let server = server_login(obj);
    if server.is_some() || app.fork.matrix.buffer(id).is_some_and(|meta| meta.server_buffer) {
        let owners = app.fork.matrix.owners_for_delta(conn, id, server);
        apply_owners(app, conn, owners);
    }
}

pub fn refresh_existing_buffer(
    app: &mut WeeChatApp,
    conn: &str,
    id: &str,
    obj: &Map<String, Value>,
) {
    if app.buffer_idx_of(id).is_some() {
        buffer_delta_account(app, conn, id, obj);
        update_buffer(app, conn, id, obj);
    }
}

pub fn buffer_event_account(
    app: &mut WeeChatApp,
    conn: &str,
    obj: &Map<String, Value>,
    parse_id: impl Fn(&Value) -> Option<String>,
) {
    if let Some(id) = obj.get("id").and_then(parse_id) {
        buffer_delta_account(app, conn, &format!("{conn}/{id}"), obj);
    }
}

/// A relay ID can be reassigned in a buffer list or a local-variable update.
/// The prior thread's retained rows and the pane's keyed cache are separate.
fn update_buffer(app: &mut WeeChatApp, conn: &str, id: &str, obj: &Map<String, Value>) {
    let conn_key = conn.into();
    let identity = |store: &MatrixStore| {
        store.buffer(id)
            .filter(|meta| meta.is_thread())
            .map(|meta| meta.thread_key(&conn_key))
    };
    let previous = identity(&app.fork.matrix);
    let previous_room = app.fork.matrix.room_identity(id);
    app.fork.matrix.update_buffer(conn, id, obj);
    let room_changed = previous_room != app.fork.matrix.room_identity(id);
    if room_changed && app.selected_buffer_id.as_deref() == Some(id) {
        crate::fork::ui::composer::rekey(app, id);
    }
    let room_replaced = previous_room.is_some() && room_changed;
    if room_replaced {
        app.fork.history.close(id);
        app.fork.read_state.close(id);
    }
    if room_replaced || previous != identity(&app.fork.matrix) {
        crate::fork::ui::deferred::invalidate(app, |buffer| buffer == id);
        app.fork.thread_counts.remove(id);
        if let Some(thread) = &mut app.fork.thread {
            thread.forget_request(id);
        }
        if let Some(buffer) = app.buffer_by_id_mut(id) {
            buffer.messages = Default::default();
            buffer.last_read_id = None;
            buffer.visit_start_marker_id = None;
            buffer.activity = crate::relay::models::BufferActivity::None;
            buffer.unread_count = 0;
            app.pending_weechat_lines.remove(id);
        }
    }
}

/// Update room identity first, then use the new identity for timeline and read tracking.
pub fn parse_buffer_obj(
    app: &mut WeeChatApp,
    conn: &str,
    id: &str,
    obj: &Map<String, Value>,
    last_read_id: Option<&str>,
) {
    update_buffer(app, conn, id, obj);
    app.fork.timeline.update_buffer(id, obj);
    app.fork.read_state.relay_position(id, last_read_id);
}

/// WeeChat frees the preceding timeline before emitting this event.
pub fn before_buffer_event(
    app: &mut WeeChatApp,
    conn: &str,
    response: &WeeChatResponse,
    event: &str,
    parse_id: impl Fn(&Value) -> Option<String>,
) {
    if event != "buffer_type_changed" {
        return;
    }
    let Some(obj) = response.body.as_ref().and_then(Value::as_object) else {
        return;
    };
    let Some(raw_id) = response.buffer_id.map(|id| id.to_string())
        .or_else(|| obj.get("id").and_then(parse_id)) else {
        return;
    };
    let id = format!("{conn}/{raw_id}");
    if app.fork.matrix.buffer(&id).is_none()
        && obj.get("local_variables").and_then(|vars| vars.get("plugin")).and_then(Value::as_str)
            != Some("matrix")
    {
        return;
    }
    clear_lines(app, &id);
    if let Some(buffer) = app.buffer_by_id_mut(&id) {
        std::sync::Arc::make_mut(&mut buffer.messages).clear();
        buffer.last_read_id = None;
        buffer.visit_start_marker_id = None;
    }
}

/// Drop both retained metadata and unreplayed rows for this timeline.
pub fn clear_lines(app: &mut WeeChatApp, buffer_id: &str) {
    app.pending_weechat_lines.remove(buffer_id);
    app.fork.matrix.clear_lines(buffer_id);
    super::history::buffer_cleared(app, buffer_id);
    app.fork.read_state.close(buffer_id);
    if let Some(thread) = &mut app.fork.thread {
        if app.fork.matrix.thread_buffer(thread.key()) == Some(buffer_id) {
            thread.transcript = Default::default();
        }
    }
}

pub fn reset_connection(app: &mut WeeChatApp, conn: &str) {
    // Invalidate deferred UI first, then discard the room identities and dependent state.
    crate::fork::ui::deferred::invalidate(app, |id| id.split_once('/').is_some_and(|(prefix, _)| prefix == conn));
    crate::fork::ui::profile_card::close(app, |id| id.split_once('/').is_some_and(|(prefix, _)| prefix == conn));
    app.fork.reset_connection(conn);
    app.fork.timeline.retain_connection(conn, &[]);
    app.fork.history.reset_connection(conn);
    app.fork.read_state.reset_connection(conn);
}

fn replace_connection_buffers(app: &mut WeeChatApp, conn: &str, buffers: &[Buffer]) {
    crate::fork::ui::deferred::invalidate(app, |id| {
        id.split_once('/').is_some_and(|(prefix, _)| prefix == conn)
            && !buffers.iter().any(|buffer| buffer.id == id)
    });
    crate::fork::ui::profile_card::close(app, |id| {
        id.split_once('/').is_some_and(|(prefix, _)| prefix == conn)
            && !buffers.iter().any(|buffer| buffer.id == id)
    });
    app.fork.matrix.retain_connection_buffers(conn, buffers);
}

pub fn before_apply_conn_buffers(
    app: &mut WeeChatApp,
    conn: &str,
    buffers: &[Buffer],
    whole_list: bool,
) {
    // Only a whole list can prove absence. Prune room identity before its derived state.
    if whole_list {
        replace_connection_buffers(app, conn, buffers);
        app.fork.timeline.retain_connection(conn, buffers);
        app.fork.history.retain_connection(conn, buffers);
    }
}

pub fn after_apply_conn_buffers(app: &mut WeeChatApp, conn: &str) {
    // Resolve the remembered selection before applying the listed read positions.
    crate::fork::session::buffers_changed(app, conn);
    crate::fork::read_state::buffers_listed(app, conn);
}

/// A closing buffer cannot replay rows if its ID is listed again.
pub fn close_buffer(app: &mut WeeChatApp, buffer_id: &str) {
    if let Some((conn, _)) = buffer_id.split_once('/') {
        if app.fork.matrix.buffer(buffer_id).is_some_and(|meta| meta.server_buffer) {
            let owners = app.fork.matrix.owners_for_delta(conn, buffer_id, None);
            apply_owners(app, conn, owners);
        }
    }
    crate::fork::ui::deferred::invalidate(app, |id| id == buffer_id);
    crate::fork::ui::profile_card::close(app, |id| id == buffer_id);
    app.fork.thread_counts.remove(buffer_id);
    app.pending_weechat_lines.remove(buffer_id);
    app.fork.matrix.remove_buffer(buffer_id);
    app.fork.timeline.close(buffer_id);
    app.fork.read_state.close(buffer_id);
    app.fork.history.close(buffer_id);
    if let Some(thread) = &mut app.fork.thread {
        thread.forget_request(buffer_id);
    }
}

// A close event names an exact destination. An empty full list does not.
pub fn remove_last_closed_buffer(app: &mut WeeChatApp, id: &str) {
    app.buffers.retain(|buffer| buffer.id != id);
    app.rebuild_buffer_idx();
    if app.selected_buffer_id.as_deref() == Some(id) {
        app.selected_buffer_id = None;
    }
    if let Some((conn, _)) = id.split_once('/') {
        crate::fork::read_state::buffers_listed(app, conn);
    }
    if app.selected_buffer_id.is_none() {
        if let Some(first) = app.buffers.first() {
            app.select_buffer_automatically(first.id.clone());
        }
    }
}

pub fn remove_line(
    app: &mut WeeChatApp,
    buffer_id: &str,
    line_id: &str,
    parse_id: impl Fn(&Value) -> Option<String>,
) {
    if let Some(rows) = app.pending_weechat_lines.get_mut(buffer_id) {
        rows.retain(|row| row.get("id").and_then(&parse_id).as_deref() != Some(line_id));
    }
    app.fork.matrix.remove_line(buffer_id, line_id);
}

// Hide control rows before changing read state. Attachment echoes see the raw
// payload before a Matrix slot is rewritten. Ordinary rows use upstream's handler.
pub fn change_line(
    app: &mut WeeChatApp,
    buffer_id: &str,
    line_id: &str,
    obj: &Map<String, Value>,
    displayed: bool,
    parse_id: impl Fn(&Value) -> Option<String>,
    parse_date: impl Fn(Option<&Value>) -> DateTime<Utc>,
) -> bool {
    if super::history::consume_control(app, buffer_id, line_id, obj, false)
        || crate::fork::ui::previews::handle_status_change(app, buffer_id, line_id, obj)
    {
        return true;
    }
    app.fork.read_state.changed(buffer_id, line_id);
    let message = obj.get("message").and_then(Value::as_str);
    crate::fork::ui::attach::observe(app, buffer_id, line_id, message, obj);

    let Some(index) = app.buffer_idx_of(buffer_id) else {
        merge_pending_line(app, buffer_id, line_id, obj, parse_id);
        return true;
    };
    if app.fork.matrix.buffer(buffer_id).is_none() {
        return false;
    }
    let buffer = &mut app.buffers[index];
    let fork = &mut app.fork;
    if let Some(line) = std::sync::Arc::make_mut(&mut buffer.messages)
        .iter_mut()
        .find(|line| line.id == line_id)
    {
        if fork.matrix.change_retained_line(buffer_id, line, obj, parse_date) {
            fork.timeline.reposition(&fork.matrix, buffer, line_id);
            return true;
        }
        return false;
    }
    if displayed {
        fork.matrix.add_line(buffer_id, line_id, obj);
        let highlight = fork.matrix.matrix_line_highlight(buffer_id, obj).unwrap_or(false);
        let prefix = obj.get("prefix").and_then(Value::as_str).unwrap_or_default();
        let line = Line::new(
            line_id.to_owned(),
            parse_date(obj.get("date")),
            prefix.to_owned(),
            message.unwrap_or_default().to_owned(),
            displayed,
            highlight,
        );
        fork.timeline.push(&fork.matrix, buffer, line);
        if buffer.messages.len() > crate::ui::app::MAX_STORED_LINES {
            fork.matrix.evict_line(buffer);
            std::sync::Arc::make_mut(&mut buffer.messages).pop_front();
        }
    }
    true
}

/// Patch a queued add in place, preserving fields the change omits.
pub fn merge_pending_line(
    app: &mut WeeChatApp,
    buffer_id: &str,
    line_id: &str,
    patch: &Map<String, Value>,
    parse_id: impl Fn(&Value) -> Option<String>,
) {
    if let Some(rows) = app.pending_weechat_lines.get_mut(buffer_id) {
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            if row.get("id").and_then(&parse_id).as_deref() == Some(line_id) {
                row.extend(patch.clone());
            }
        }
    }
}


pub fn before_live_line(app: &mut WeeChatApp, id: &str, line: &Line, obj: &Map<String, Value>) -> bool {
    // Keep control rows out of the chat and out of upload echo matching.
    if super::history::consume_control(app, id, &line.id, obj, true)
        || crate::fork::ui::previews::handle_status(app, id, line, obj)
    {
        return true;
    }
    crate::fork::ui::attach::observe(app, id, &line.id, Some(&line.plain_message), obj);
    false
}

pub fn track_live_line(app: &mut WeeChatApp, id: &str, line: &Line, own: bool) -> bool {
    // Establish the wire tail before the upstream echo and activity handling.
    let tracked = crate::fork::read_state::tracked(app, id);
    crate::fork::read_state::live_line(app, id, line, tracked, own);
    tracked
}

pub fn before_handle_buffer_lines<'request, 'response>(
    app: &mut WeeChatApp,
    conn: &str,
    original_id: String,
    request: &'request str,
    response: &'response WeeChatResponse,
    body: Vec<&'response Value>,
    parse_date: impl Fn(Option<&Value>) -> DateTime<Utc>,
) -> Option<(String, &'request str, &'request str, Vec<&'response Value>)> {
    // Verify paging and thread identity before media filtering and timeline normalization.
    let raw_id = super::history::accept_snapshot(app, conn, request, response)?;
    let id = if raw_id == request { original_id } else { format!("{conn}/{raw_id}") };
    if !accepts_line_snapshot(app, &id, response) {
        return None;
    }
    let mut body = crate::fork::ui::previews::filter_snapshot(app, &id, body);
    crate::fork::timeline::normalize_snapshot(app, &id, &mut body, parse_date);
    Some((id, raw_id, request, body))
}

pub fn after_handle_buffer_lines(
    app: &mut WeeChatApp,
    id: &str,
    request: &str,
    response: &WeeChatResponse,
    parse_id: impl Fn(&Value) -> Option<String>,
) {
    // Commit paging state before recording read positions for the installed snapshot.
    super::history::snapshot_applied(app, id, request, response);
    crate::fork::read_state::snapshot_applied(app, id, response, parse_id);
}

fn accepts_line_snapshot(app: &WeeChatApp, id: &str, response: &WeeChatResponse) -> bool {
    if !app.fork.matrix.buffer(id).is_some_and(|meta| meta.is_thread()) {
        return true;
    }
    response.code.is_some_and(|code| (200..300).contains(&code))
        && response.body.as_ref().is_some_and(Value::is_array)
}
