use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use serde_json::{Map, Value};

use crate::{
    fork::matrix::meta::{tags, HistoryState, MatrixStore},
    relay::{
        backend::BackendClient,
        models::{Buffer, Line, WeeChatResponse},
    },
    ui::app::{WeeChatApp, MAX_STORED_LINES},
};

const WAIT: Duration = Duration::from_secs(20);
const NO_PROGRESS: &str = "Timed out waiting for older messages.";
const WEECHAT_DEFAULT_LIMIT: usize = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Retaining {
        request: u64,
        pending: Pending,
    },
    Gap,
    Retry(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pending {
    generation: u64,
    deadline: Instant,
}

impl Pending {
    fn new(generation: u64) -> Self {
        Self { generation, deadline: Instant::now() + WAIT }
    }
}

#[derive(Default)]
struct RoomHistory {
    initial_snapshot: bool,
    revealed: bool,
    reload: bool,
    phase: Phase,
    controls: HashSet<String>,
    command: Option<Pending>,
    before_page: Option<HashMap<RetainedRow, usize>>,
    oldest_before_page: Option<chrono::DateTime<chrono::Utc>>,
    retained: usize,
    viewport: Option<Anchor>,
    restore: Option<Restore>,
    painted: Option<(usize, f32)>,
}

impl RoomHistory {
    fn expire_command(&mut self, now: Instant) {
        if self.command.is_some_and(|pending| now >= pending.deadline) {
            self.command = None;
            if self.phase != Phase::Gap {
                self.phase = Phase::Retry(NO_PROGRESS);
                self.reload = true;
            }
        }
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum RetainedRow {
    Event(String),
    Text(chrono::DateTime<chrono::Utc>, String, String),
}

fn identity(matrix: &MatrixStore, id: &str, row: &Line) -> RetainedRow {
    matrix
        .line(id, &row.id)
        .and_then(|meta| meta.event_id.clone())
        .map(RetainedRow::Event)
        .unwrap_or_else(|| {
            RetainedRow::Text(row.timestamp, row.prefix.clone(), row.message.clone())
        })
}

fn retained_rows(app: &WeeChatApp, id: &str) -> HashMap<RetainedRow, usize> {
    let mut rows = HashMap::new();
    if let Some(buffer) = app.buffer_by_id(id) {
        for row in buffer.messages.iter() {
            *rows.entry(identity(&app.fork.matrix, id, row)).or_default() += 1;
        }
    }
    rows
}

struct Anchor {
    lines: std::sync::Weak<std::collections::VecDeque<Line>>,
    keys: Vec<(RetainedRow, usize)>,
    index: usize,
    from_top: f32,
}

impl Anchor {
    fn nearest(&self, after: &HashMap<RetainedRow, usize>) -> Option<&(RetainedRow, usize)> {
        (0..self.keys.len())
            .flat_map(|distance| {
                [
                    self.index.checked_sub(distance),
                    self.index.checked_add(distance),
                ]
            })
            .flatten()
            .filter_map(|index| self.keys.get(index))
            .find(|(key, occurrence)| after.get(key).is_some_and(|count| *count > *occurrence))
    }
}

struct Restore {
    id: String,
    from_top: f32,
}

#[derive(Default)]
pub struct History {
    rooms: HashMap<String, RoomHistory>,
    next_request: u64,
    limits: HashMap<String, usize>,
    visible_room: Option<String>,
}

impl History {
    pub fn close(&mut self, id: &str) {
        self.rooms.remove(id);
    }

    pub fn retain_connection(&mut self, conn: &str, buffers: &[Buffer]) {
        self.rooms.retain(|id, _| {
            id.split_once('/').is_none_or(|(owner, _)| owner != conn)
                || buffers.iter().any(|buffer| &buffer.id == id)
        });
    }

    pub fn selected(&mut self, id: &str) {
        if self.visible_room.as_deref() == Some(id) {
            return;
        }
        if let Some(room) = self
            .visible_room
            .take()
            .and_then(|old| self.rooms.get_mut(&old))
        {
            room.viewport = None;
            room.restore = None;
        }
    }

    pub fn reset_connection(&mut self, conn: &str) {
        self.retain_connection(conn, &[]);
        self.limits.remove(conn);
    }

    fn limit(&self, id: &str) -> usize {
        id.split_once('/')
            .and_then(|(conn, _)| self.limits.get(conn).copied())
            .unwrap_or(WEECHAT_DEFAULT_LIMIT)
    }

    pub fn retaining(&self, id: &str) -> bool {
        self.rooms
            .get(id)
            .is_some_and(|room| matches!(room.phase, Phase::Retaining { .. }))
    }

    pub fn revealed(&self, id: &str) -> bool {
        self.rooms.get(id).is_some_and(|history| history.revealed)
    }
}

fn is_room(app: &WeeChatApp, id: &str) -> bool {
    app.fork
        .matrix
        .buffer(id)
        .is_some_and(|meta| meta.room_id.is_some() && !meta.is_thread())
}

fn mapped_generation(matrix: &MatrixStore, conn: &str, client: &dyn BackendClient) -> Option<u64> {
    let generation = matrix.input_session(conn)?;
    (client.is_connected() && client.matrix_input_session() == Some(generation))
        .then_some(generation)
}

fn paging_client<'a>(
    app: &'a WeeChatApp,
    id: &str,
) -> Option<(&'a dyn BackendClient, String, u64)> {
    let (conn, _) = id.split_once('/')?;
    let (client, raw_id) = app.client_for_buffer(id)?;
    let generation = mapped_generation(&app.fork.matrix, conn, client)?;
    Some((client, raw_id, generation))
}

fn full(app: &WeeChatApp, id: &str) -> bool {
    let limit = app.fork.history.limit(id);
    app.fork
        .history
        .rooms
        .get(id)
        .is_some_and(|room| room.retained >= limit)
        || app
            .buffer_by_id(id)
            .is_some_and(|buffer| buffer.messages.len() >= limit)
}

pub fn blocked_at_limit(app: &WeeChatApp, id: &str) -> bool {
    !app.fork.history.retaining(id)
        && app.fork.history.rooms.get(id).is_none_or(|room| {
            room.command.is_none() && !(room.reload && matches!(room.phase, Phase::Retry(_)))
        })
        && (full(app, id) || app.fork.history.rooms.get(id).is_some_and(|room| room.phase == Phase::Gap))
}

pub fn request_older(app: &mut WeeChatApp, id: &str) {
    let Some(history) = app.fork.history.rooms.get(id) else {
        return;
    };
    if !history.initial_snapshot
        || history.command.is_some()
        || !matches!(history.phase, Phase::Idle | Phase::Retry(_))
    {
        return;
    }
    if history.reload || !history.revealed {
        request_snapshot(app, id);
        return;
    }
    if full(app, id) {
        return;
    }
    let before_page = retained_rows(app, id);
    let oldest = oldest_row(app, id);
    let command = paging_client(app, id).map(|(client, raw_id, generation)| {
        client.send_message(&raw_id, "/matrix history");
        Pending::new(generation)
    });
    let history = app.fork.history.rooms.get_mut(id).unwrap();
    history.phase = if command.is_some() {
        Phase::Idle
    } else {
        Phase::Retry("The relay connection changed. Try again.")
    };
    if let Some(command) = command {
        history.command = Some(command);
        history.before_page = Some(before_page);
        history.oldest_before_page = oldest;
    }
}

pub fn buffer_cleared(app: &mut WeeChatApp, id: &str) {
    if is_room(app, id) {
        let history = app.fork.history.rooms.entry(id.to_owned()).or_default();
        *history = RoomHistory {
            initial_snapshot: true,
            revealed: true,
            ..Default::default()
        };
    }
}

fn request_snapshot(app: &mut WeeChatApp, id: &str) {
    app.fork.history.next_request += 1;
    let request = app.fork.history.next_request;
    let phase = if let Some((client, raw_id, generation)) = paging_client(app, id) {
        client.fetch_tagged_lines(
            &raw_id,
            MAX_STORED_LINES,
            &format!("_buffer_lines:{raw_id}:{request}"),
        );
        Phase::Retaining {
            request,
            pending: Pending::new(generation),
        }
    } else {
        Phase::Retry("The relay connection changed. Try again.")
    };
    let history = app.fork.history.rooms.get_mut(id).unwrap();
    history.reload = true;
    history.phase = phase;
}

fn oldest_row(app: &WeeChatApp, id: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    app.buffer_by_id(id)?.messages.front().map(|row| row.timestamp)
}

fn valid_snapshot(response: &WeeChatResponse) -> bool {
    if !response.code.is_some_and(|code| (200..300).contains(&code)) {
        return false;
    }
    let is_line = |value: &Value| value.get("message").is_some_and(Value::is_string);
    match response.body.as_ref() {
        Some(Value::Array(rows)) => rows.iter().all(is_line),
        Some(row @ Value::Object(_)) => is_line(row),
        _ => false,
    }
}

/// Only a valid line payload can replace the retained timeline. A paging GET
/// must also carry the current request number from the mapped socket.
pub fn accept_snapshot<'a>(
    app: &mut WeeChatApp,
    conn: &str,
    raw: &'a str,
    response: &WeeChatResponse,
) -> Option<&'a str> {
    let Some((raw_id, request)) = raw.split_once(':') else {
        let id = format!("{conn}/{raw}");
        if !valid_snapshot(response) {
            if app.loading_more_buffer_id.as_deref() == Some(&id) {
                app.loading_more_buffer_id = None;
            }
            return None;
        }
        return (!app.fork.history.retaining(&id)).then_some(raw);
    };
    let id = format!("{conn}/{raw_id}");
    let (_, _, generation) = paging_client(app, &id)?;
    let history = app.fork.history.rooms.get_mut(&id)?;
    let Phase::Retaining {
        request: active,
        pending,
    } = history.phase
    else {
        return None;
    };
    if generation != pending.generation || request.parse::<u64>().ok() != Some(active) {
        return None;
    }
    if !valid_snapshot(response) {
        history.phase = Phase::Retry("The relay could not load older messages.");
        return None;
    }
    Some(raw_id)
}

/// Control markers participate in metadata decoding but never in the chat
/// timeline, unread divider, or viewport anchors.
pub fn strip_control_rows(
    history: &mut History,
    matrix: &MatrixStore,
    id: &str,
    rows: &mut std::collections::VecDeque<Line>,
) {
    let Some(meta) = matrix.buffer(id) else {
        return;
    };
    let room = (meta.room_id.is_some() && !meta.is_thread())
        .then(|| history.rooms.entry(id.to_owned()).or_default());
    let mut room = room;
    rows.retain(|row| {
        if !matrix
            .line(id, &row.id)
            .is_some_and(|meta| meta.is_history_control())
        {
            return true;
        }
        if let Some(room) = room.as_deref_mut() {
            room.controls.insert(row.id.clone());
        }
        false
    });
}

pub fn snapshot_applied(app: &mut WeeChatApp, id: &str, raw: &str, response: &WeeChatResponse) {
    let count = match response.body.as_ref() {
        Some(Value::Array(rows)) => rows.len(),
        Some(Value::Object(_)) => 1,
        _ => return,
    };
    if let Some((conn, _)) = id.split_once('/') {
        let limit = app
            .fork
            .history
            .limits
            .entry(conn.to_owned())
            .or_insert(WEECHAT_DEFAULT_LIMIT);
        *limit = (*limit).max(count);
    }
    if !is_room(app, id) {
        return;
    }
    let after = raw.contains(':').then(|| retained_rows(app, id));
    let oldest = oldest_row(app, id);
    let buffer_index = app.buffer_idx_of(id);
    let history = app.fork.history.rooms.entry(id.to_owned()).or_default();
    history.retained = count;
    history.initial_snapshot = true;
    let (Some(after), Phase::Retaining { .. }) = (after, history.phase) else {
        return;
    };
    history.revealed = true;
    history.reload = false;
    let gap = history.before_page.as_ref().is_some_and(|before| {
        before.iter().any(|(row, count)| after.get(row).unwrap_or(&0) < count)
    });
    // A tagged refresh proves progress even when the plugin's marker cannot
    // identify the command that caused the change. An empty starting view
    // has no timestamp to compare, so the first row cannot prove progress.
    let saw_older = oldest
        .zip(history.oldest_before_page)
        .is_some_and(|(now, before)| now < before);
    if saw_older {
        history.command = None;
    }
    if history.command.is_none() {
        history.before_page = None;
        history.oldest_before_page = None;
    }
    history.phase = if gap { Phase::Gap } else { Phase::Idle };
    if app.selected_buffer_id.as_deref() == Some(id) {
        app.chat_view_start = None;
        history.restore = history.viewport.as_ref().and_then(|anchor| {
            let rows = &app.buffers[buffer_index?].messages;
            let (key, occurrence) = anchor.nearest(&after)?;
            rows.iter()
                .filter(|row| identity(&app.fork.matrix, id, row) == *key)
                .nth(*occurrence)
                .map(|row| Restore {
                    id: row.id.clone(),
                    from_top: anchor.from_top,
                })
        });
    }
}

pub fn consume_control(
    app: &mut WeeChatApp,
    id: &str,
    line_id: &str,
    obj: &Map<String, Value>,
    is_add: bool,
) -> bool {
    if app.fork.matrix.buffer(id).is_none() {
        return false;
    }
    let old = app
        .fork
        .matrix
        .line(id, line_id)
        .is_some_and(|meta| meta.is_history_control());
    let tagged = obj
        .get("tags")
        .is_some_and(|value| tags(value).any(|tag| tag == "matrix_history_page"));
    if !tagged && (!old || obj.contains_key("tags")) {
        return false;
    }
    // Socket events and responses share one ordered channel. A marker queued
    // by the old socket can still be drained after the transport reconnects.
    let Some((_, _, generation)) = paging_client(app, id) else {
        return true;
    };
    app.fork.matrix.change_line(id, line_id, obj, None);
    app.fork.read_state.hide_slot(id, line_id);
    // The plugin rewrites physical line slots during sorting. A change that
    // moves a historical marker onto a visible slot is not a fresh completion.
    if let Some(buffer) = app.buffer_by_id_mut(id) {
        if let Some(index) = buffer.messages.iter().position(|line| line.id == line_id) {
            std::sync::Arc::make_mut(&mut buffer.messages).remove(index);
        }
    }
    let Some(page) = app
        .fork
        .matrix
        .line(id, line_id)
        .and_then(|meta| meta.history_page.clone())
    else {
        return true;
    };
    let Some(history) = app.fork.history.rooms.get_mut(id) else {
        return true;
    };
    if !history.controls.insert(line_id.to_owned()) {
        return true;
    }
    if history.command.is_some_and(|pending| pending.generation != generation) {
        return true;
    }
    history.expire_command(Instant::now());
    if history.phase == Phase::Gap {
        return true;
    }
    // Every client sees the same marker, including for other clients' commands.
    // Use it to trigger a refresh, never to consume a command or assert exhaustion.
    if page.state != HistoryState::Busy
        && (is_add || !matches!(history.phase, Phase::Retaining { .. }))
    {
        request_snapshot(app, id);
    }
    true
}

pub fn tick(app: &mut WeeChatApp, ctx: &egui::Context, now: Instant) {
    for (id, history) in &mut app.fork.history.rooms {
        if history.command.is_none() && !matches!(history.phase, Phase::Retaining { .. }) {
            continue;
        }
        let generation = id.split_once('/').and_then(|(conn, _)| {
            let client = app.connections.iter().find(|handle| handle.prefix == conn)?;
            mapped_generation(&app.fork.matrix, conn, client.client.as_ref())
        });
        // The connection event will replace the old buffer map. Until it
        // arrives, the previous socket cannot advance or rearm its request.
        if let Some(command) = history.command.filter(|command| Some(command.generation) == generation) {
            history.expire_command(now);
            if now < command.deadline {
                ctx.request_repaint_after(command.deadline - now);
            }
        }
        if let Phase::Retaining { pending, .. } = history.phase {
            if Some(pending.generation) == generation {
                if now >= pending.deadline {
                    history.phase = Phase::Retry("Loading older messages timed out. Try again.");
                } else {
                    ctx.request_repaint_after(pending.deadline - now);
                }
            }
        }
    }
}

/// Keep the previously visible row at the same pixel after prepending history.
pub fn observe_row(
    app: &mut WeeChatApp,
    id: Option<&str>,
    ui: &egui::Ui,
    index: usize,
    line: &Line,
    rect: egui::Rect,
) {
    if id.is_some_and(|id| super::upgrades::observe_successor(app, id, ui, line, rect)) {
        return;
    }
    let Some(history) = id.and_then(|id| app.fork.history.rooms.get_mut(id)) else {
        return;
    };
    let clip = ui.clip_rect();
    if let Some(anchor) = &history.restore {
        if anchor.id == line.id {
            let delta = anchor.from_top - (rect.top() - clip.top());
            ui.scroll_with_delta_animation(
                egui::vec2(0.0, delta),
                egui::style::ScrollAnimation::none(),
            );
            ui.ctx()
                .request_discard("Preserve the chat viewport after loading history");
            ui.ctx().request_repaint();
        }
    } else if ui.is_rect_visible(rect) && rect.height() > 0.0 {
        history.painted = Some((index, rect.top() - clip.top()));
    }
}

/// A local send resumes live follow even if a history refresh had queued
/// restoration of the previous scrollback position.
pub fn follow_after_send(app: &mut WeeChatApp, id: &str) {
    app.fork.archived_history.forget_viewport();
    if let Some(room) = app.fork.history.rooms.get_mut(id) {
        room.viewport = None;
        room.restore = None;
        room.painted = None;
    }
}

pub fn restoring_viewport(app: &WeeChatApp, id: Option<&str>) -> bool {
    id.and_then(|id| app.fork.history.rooms.get(id))
        .is_some_and(|history| history.restore.is_some())
}

pub fn finish_frame(app: &mut WeeChatApp, id: Option<&str>) {
    super::upgrades::finish_frame(app);
    let Some(id) = id else { return };
    app.fork.history.selected(id);
    let Some(history) = app.fork.history.rooms.get_mut(id) else {
        return;
    };
    if history.restore.take().is_some() {
        return;
    }
    let Some((index, from_top)) = history.painted.take() else {
        history.viewport = None;
        return;
    };
    let Some(buffer) = app.buffer_by_id(id) else {
        return;
    };
    let lines = buffer.messages.clone();
    app.fork.history.visible_room = Some(id.to_owned());
    let weak = std::sync::Arc::downgrade(&lines);
    let history = app.fork.history.rooms.get_mut(id).unwrap();
    if let Some(anchor) = history
        .viewport
        .as_mut()
        .filter(|anchor| std::sync::Weak::ptr_eq(&anchor.lines, &weak))
    {
        anchor.index = index;
        anchor.from_top = from_top;
        return;
    }
    let mut occurrences = HashMap::new();
    let keys = lines
        .iter()
        .map(|row| {
            let key = identity(&app.fork.matrix, id, row);
            let count = occurrences.entry(key.clone()).or_insert(0);
            let occurrence = *count;
            *count += 1;
            (key, occurrence)
        })
        .collect();
    history.viewport = Some(Anchor {
        lines: weak,
        keys,
        index,
        from_top,
    });
}

pub fn status(app: &mut WeeChatApp, ui: &mut egui::Ui, id: &str) -> bool {
    status_for(app, ui, id, false)
}

pub fn archived_status(app: &mut WeeChatApp, ui: &mut egui::Ui, id: &str) -> bool {
    status_for(app, ui, id, true)
}

fn status_for(app: &mut WeeChatApp, ui: &mut egui::Ui, id: &str, archived: bool) -> bool {
    if !is_room(app, id) {
        return false;
    }
    let Some((phase, command, initial_snapshot)) = app
        .fork
        .history
        .rooms
        .get(id)
        .filter(|history| archived || history.initial_snapshot)
        .map(|history| (history.phase, history.command, history.initial_snapshot))
        .or_else(|| archived.then_some((Phase::Idle, None, false)))
    else {
        return true;
    };
    let full = full(app, id);
    let limit = app.fork.history.limit(id);
    let archive_name = app.buffer_by_id(id).filter(|_| archived).map(|buffer| buffer.name.clone());
    let room_label = |label: &str| match archive_name.as_deref() {
        Some(name) => format!("{label} · {name}"),
        None => label.to_owned(),
    };
    ui.vertical_centered(|ui| match phase {
        _ if matches!(phase, Phase::Retaining { .. }) || (command.is_some() && phase != Phase::Gap) =>
        {
            ui.add(egui::Label::new(room_label("Loading older messages…")).truncate());
            // Keep the transcript still when this slot becomes a visible Retry button.
            ui.add_visible(false, egui::Button::new("Retry"));
        }
        Phase::Gap => {
            ui.label("WeeChat’s line limit dropped rows. Paging stopped to avoid another gap.");
        }
        _ if full && !matches!(phase, Phase::Retry(_)) && (archived || app.fork.history.revealed(id)) => {
            ui.label(format!(
                "WeeChat keeps only {limit} lines per buffer; older history cannot be loaded here"
            ));
        }
        Phase::Retaining { .. } => unreachable!(),
        Phase::Idle | Phase::Retry(_) => {
            if let Phase::Retry(message) = phase {
                let label = egui::Label::new(message);
                ui.add(if message == NO_PROGRESS { label.truncate() } else { label.wrap() });
            }
            let action = if matches!(phase, Phase::Retry(_)) { "Retry" } else { "Load older messages" };
            if ui.button(room_label(action)).clicked() {
                if !initial_snapshot {
                    app.fork.history.rooms.entry(id.to_owned()).or_default();
                    request_snapshot(app, id);
                } else {
                    request_older(app, id);
                }
                if let Some(editor) = app.fork.last_composer {
                    ui.memory_mut(|memory| memory.request_focus(editor));
                }
                ui.ctx().request_discard("Show the result of loading older messages");
                if !ui.ctx().will_discard() {
                    ui.ctx().request_repaint();
                }
            }
        }
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fork::matrix::meta::HistoryPage;
    use crate::fork::tests::{
        fixtures::*,
        ui::{capture_relay, capture_relay_details, Request},
    };
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    const ROOM: &str = "relay/7";

    fn installed() -> (WeeChatApp, Arc<Mutex<Vec<Request>>>) {
        let (mut app, requests) = capture_relay(app());
        let mut other = matrix_room(8);
        other["name"] = json!("matrix.home.#other:example.org");
        other["local_variables"]["room_id"] = json!("!other:example.org");
        buffers(
            &mut app,
            "relay",
            vec![matrix_room(7), other, irc_channel(9)],
        );
        app.select_buffer_automatically(ROOM.into());
        requests.lock().unwrap().clear();
        (app, requests)
    }

    fn rows(count: i64) -> Vec<Value> {
        (0..count)
            .map(|id| {
                let mut row = line(
                    id,
                    &format!("message {id}"),
                    json!([
                        "matrix_text",
                        format!("matrix_id_${id}:example.org"),
                        "matrix_sender_@alice:example.org",
                        "nick_alice",
                        "notify_none",
                        "no_highlight"
                    ]),
                );
                row["notify_level"] = json!(-1);
                row
            })
            .collect()
    }

    fn reply(app: &mut WeeChatApp, tag: &str, body: Vec<Value>) {
        dispatch(
            app,
            "relay",
            json!({"request_id": tag, "code": 200, "body": body}),
        );
    }

    fn requested_snapshot(requests: &Mutex<Vec<Request>>, raw: &str) -> String {
        let request = requests.lock().unwrap().pop().unwrap();
        let Request::Snapshot(id, count, tag) = request else {
            panic!("{request:?}")
        };
        assert_eq!(id, raw);
        assert_eq!(count, MAX_STORED_LINES);
        assert!(tag.starts_with(&format!("_buffer_lines:{raw}:")));
        tag
    }

    fn marker(app: &mut WeeChatApp, id: i64, text: &str) {
        room_marker(app, 7, id, text);
    }

    fn room_marker(app: &mut WeeChatApp, room: i64, id: i64, text: &str) {
        event(
            app,
            "relay",
            "buffer_line_added",
            room,
            line(
                id,
                text,
                json!(["matrix_history_page", "matrix_smart_filter"]),
            ),
        );
    }

    #[test]
    fn paging_completions_and_retry_deadlines_belong_to_their_relay_socket() {
        use crate::{fork::tests::ui::capture_relay_with_session, relay::backend::BackendEvent};
        use std::sync::atomic::Ordering;

        let (mut app, requests, socket) = capture_relay_with_session(app());
        let mut other = matrix_room(8);
        other["name"] = json!("matrix.home.#other:example.org");
        other["local_variables"]["room_id"] = json!("!other:example.org");
        buffers(&mut app, "relay", vec![matrix_room(7), other.clone()]);
        snapshot(&mut app, "relay", 7, rows(3));
        request_older(&mut app, ROOM);
        let old_tag = requested_snapshot(&requests, "7");
        let Phase::Retaining { pending: old, .. } = app.fork.history.rooms[ROOM].phase else {
            panic!("missing old retained request");
        };

        snapshot(&mut app, "relay", 8, rows(2));
        request_older(&mut app, "relay/8");
        let tag = requested_snapshot(&requests, "8");
        reply(&mut app, &tag, rows(2));
        request_older(&mut app, "relay/8");
        assert_eq!(
            requests.lock().unwrap().pop(),
            Some(Request::Send("8".into(), "/matrix history".into()))
        );
        let old_command = app.fork.history.rooms["relay/8"].command.unwrap();

        // The WebSocket task changed sockets, but the UI has yet to drain its
        // connection events. The previous socket's queued response stays inert.
        socket.store(2, Ordering::Relaxed);
        reply(&mut app, &old_tag, rows(10));
        room_marker(&mut app, 8, 91, "matrix_history_page added=2 exhausted=1");
        let ctx = egui::Context::default();
        tick(&mut app, &ctx, old_command.deadline);
        assert_eq!(app.buffer_by_id(ROOM).unwrap().messages.len(), 3);
        assert!(app.fork.history.retaining(ROOM));
        assert_eq!(app.fork.history.rooms["relay/8"].command, Some(old_command));
        assert!(requests.lock().unwrap().is_empty());

        app.handle_event("relay", BackendEvent::Connected);
        app.handle_event("relay", BackendEvent::_WeeChatSocket(2));
        buffers(&mut app, "relay", vec![matrix_room(7), other]);
        snapshot(&mut app, "relay", 7, rows(5));
        request_older(&mut app, ROOM);
        let tag = requested_snapshot(&requests, "7");
        assert_ne!(old_tag, tag);
        tick(&mut app, &ctx, old.deadline);
        reply(&mut app, &old_tag, rows(30));
        assert!(app.fork.history.retaining(ROOM));
        assert_eq!(app.buffer_by_id(ROOM).unwrap().messages.len(), 5);

        dispatch(
            &mut app,
            "relay",
            json!({"request_id": tag, "code": 503, "body": []}),
        );
        assert!(matches!(
            app.fork.history.rooms[ROOM].phase,
            Phase::Retry(_)
        ));
        assert_eq!(app.buffer_by_id(ROOM).unwrap().messages.len(), 5);
        socket.store(3, Ordering::Relaxed);
        request_older(&mut app, ROOM);
        assert!(requests.lock().unwrap().is_empty());
        assert_eq!(app.buffer_by_id(ROOM).unwrap().messages.len(), 5);
    }

    #[test]
    fn queued_paging_marker_cannot_complete_a_replacement_sockets_request() {
        use crate::{
            fork::ui::event_queue::{self, EventSource},
            relay::backend::BackendEvent,
        };

        let (mut app, requests) = installed();
        let socket = app.connections[0].client.relay_event_session().unwrap().clone();
        let old = socket.open();
        let new = socket.open();
        let source = EventSource::new("relay".into(), Some(socket));
        app.handle_event("relay", BackendEvent::Connected);
        event_queue::dispatch(&mut app, source.clone(), BackendEvent::_WeeChatSocket(new));
        buffers(&mut app, "relay", vec![matrix_room(7)]);
        snapshot(&mut app, "relay", 7, rows(3));
        request_older(&mut app, ROOM);
        let tag = requested_snapshot(&requests, "7");
        reply(&mut app, &tag, rows(3));
        request_older(&mut app, ROOM);
        assert_eq!(requests.lock().unwrap().pop(),
            Some(Request::Send("7".into(), "/matrix history".into())));

        let marker: WeeChatResponse = serde_json::from_value(json!({
            "event_name": "buffer_line_added", "buffer_id": 7.0,
            "body": line(91, "matrix_history_page added=2 exhausted=1",
                json!(["matrix_history_page", "matrix_smart_filter"]))
        })).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        event_queue::forward_response(&tx, marker.clone(), old);
        event_queue::dispatch(&mut app, source.clone(), rx.try_recv().unwrap());
        assert!(app.fork.history.rooms[ROOM].command.is_some());
        assert!(requests.lock().unwrap().is_empty());

        event_queue::forward_response(&tx, marker, new);
        event_queue::dispatch(&mut app, source, rx.try_recv().unwrap());
        assert!(app.fork.history.rooms[ROOM].command.is_some());
        let tag = requested_snapshot(&requests, "7");
        let mut backfill = rows(4);
        backfill[3]["date"] = json!("2026-12-09T07:01:00Z");
        reply(&mut app, &tag, backfill);
        assert!(app.fork.history.rooms[ROOM].command.is_none());
    }

    #[test]
    fn one_matrix_page_reveals_all_history_already_retained_by_weechat() {
        let (mut app, requests) = installed();
        snapshot(&mut app, "relay", 7, rows(3));
        app.chat_view_start = Some("2".into());
        let lines = app.buffer_by_id(ROOM).unwrap().messages.clone();
        let history = app.fork.history.rooms.get_mut(ROOM).unwrap();
        history.viewport = Some(Anchor {
            lines: Arc::downgrade(&lines),
            keys: vec![(RetainedRow::Event("$2:example.org".into()), 0)],
            index: 0,
            from_top: -3.0,
        });
        request_older(&mut app, ROOM);
        let tag = requested_snapshot(&requests, "7");
        assert!(requests.lock().unwrap().is_empty());
        snapshot(&mut app, "relay", 7, rows(3));
        assert!(!app.fork.history.revealed(ROOM));
        reply(&mut app, &tag, rows(600));
        assert_eq!(app.buffer_by_id(ROOM).unwrap().messages.len(), 600);
        assert!(app.chat_view_start.is_none());
        assert_eq!(
            app.fork.history.rooms[ROOM].restore.as_ref().unwrap().id,
            "2"
        );

        app.input_text = "draft".into();
        app.command_history.push_back("prior input".into());
        request_older(&mut app, ROOM);
        assert_eq!(app.input_text, "draft");
        assert_eq!(app.command_history, ["prior input"]);
        assert_eq!(
            *requests.lock().unwrap(),
            [Request::Send("7".into(), "/matrix history".into())]
        );
        requests.lock().unwrap().clear();
        marker(&mut app, 601, "matrix_history_page added=30 exhausted=1");
        let tag = requested_snapshot(&requests, "7");
        let mut backfill = rows(630);
        backfill[629]["date"] = json!("2026-12-09T07:01:00Z");
        reply(&mut app, &tag, backfill);
        assert_eq!(app.fork.history.rooms[ROOM].phase, Phase::Idle);
        assert!(app.fork.history.rooms[ROOM].command.is_none());
        request_older(&mut app, ROOM);
        assert_eq!(
            requests.lock().unwrap().pop(),
            Some(Request::Send("7".into(), "/matrix history".into()))
        );
        assert_eq!(app.buffer_by_id(ROOM).unwrap().messages.len(), 630);
    }

    #[test]
    fn matrix_commands_overlap_by_room_and_retry_uses_a_tagged_refresh() {
        let (mut app, requests) = installed();
        for (id, raw) in [(ROOM, "7"), ("relay/8", "8")] {
            snapshot(&mut app, "relay", raw.parse().unwrap(), rows(4));
            request_older(&mut app, id);
            let tag = requested_snapshot(&requests, raw);
            reply(&mut app, &tag, rows(4));
            request_older(&mut app, id);
            assert_eq!(
                requests.lock().unwrap().pop(),
                Some(Request::Send(raw.into(), "/matrix history".into()))
            );
        }

        room_marker(&mut app, 8, 91, "matrix_history_page added=2 exhausted=1");
        let second = requested_snapshot(&requests, "8");
        reply(&mut app, &second, rows(6));
        assert_eq!(app.fork.history.rooms["relay/8"].phase, Phase::Idle);
        assert!(app.fork.history.rooms[ROOM].command.is_some());

        tick(
            &mut app,
            &egui::Context::default(),
            Instant::now() + WAIT * 2,
        );
        assert_eq!(app.fork.history.rooms[ROOM].phase, Phase::Retry(NO_PROGRESS));
        assert!(app.fork.history.rooms[ROOM].command.is_none());

        request_older(&mut app, ROOM);
        let retry = requested_snapshot(&requests, "7");
        request_older(&mut app, ROOM);
        assert!(requests.lock().unwrap().is_empty());
        marker(&mut app, 90, "matrix_history_page added=2 exhausted=1");
        let after_marker = requested_snapshot(&requests, "7");
        assert_ne!(retry, after_marker);
        reply(&mut app, &retry, rows(99));
        assert_eq!(app.buffer_by_id(ROOM).unwrap().messages.len(), 4);
        reply(&mut app, &after_marker, rows(6));
        assert_eq!(app.fork.history.rooms[ROOM].phase, Phase::Idle);

        request_older(&mut app, ROOM);
        assert_eq!(
            requests.lock().unwrap().pop(),
            Some(Request::Send("7".into(), "/matrix history".into()))
        );
        marker(&mut app, 90, "matrix_history_page added=2 exhausted=1");
        assert!(requests.lock().unwrap().is_empty());
        marker(&mut app, 92, "matrix_history_page added=0 exhausted=1 state=unavailable");
        let refresh = requested_snapshot(&requests, "7");
        reply(&mut app, &refresh, rows(6));
        assert!(app.fork.history.rooms[ROOM].command.is_some());

        let mut backfill = rows(7);
        backfill[6]["date"] = json!("2026-12-09T07:01:00Z");
        marker(&mut app, 93, "matrix_history_page added=1 exhausted=0");
        let refresh = requested_snapshot(&requests, "7");
        reply(&mut app, &refresh, backfill);
        assert!(app.fork.history.rooms[ROOM].command.is_none());
        assert_eq!(app.fork.history.rooms[ROOM].phase, Phase::Idle);
        assert_eq!(app.buffer_by_id(ROOM).unwrap().messages.front().unwrap().id, "6");
    }

    #[test]
    fn failed_or_malformed_line_refresh_preserves_matrix_and_irc_rows() {
        let (mut app, requests) = installed();
        for raw in [7, 9] {
            let id = format!("relay/{raw}");
            let row = if raw == 7 {
                rows(1).remove(0)
            } else {
                line(0, "IRC relay", json!(["irc_privmsg", "notify_message", "nick_bob"]))
            };
            snapshot(&mut app, "relay", raw, vec![row]);
            let timeline = app.buffer_by_id(&id).unwrap().messages.clone();
            for response in [
                json!({"body": []}),
                json!({"code": 404}),
                json!({"code": 503, "body": []}),
                json!({"code": 200, "body": {"error": "invalid response"}}),
                json!({"code": 200, "body": [null]}),
            ] {
                let mut response = response;
                response["request_id"] = json!(format!("_buffer_lines:{raw}"));
                app.loading_more_buffer_id = Some(id.clone());
                dispatch(&mut app, "relay", response);
                assert!(Arc::ptr_eq(&timeline, &app.buffer_by_id(&id).unwrap().messages));
                assert!(app.loading_more_buffer_id.is_none());
            }
            if raw == 7 {
                request_older(&mut app, &id);
                let tag = requested_snapshot(&requests, "7");
                dispatch(&mut app, "relay", json!({"request_id": tag, "code": 404}));
                assert!(Arc::ptr_eq(&timeline, &app.buffer_by_id(&id).unwrap().messages));
                assert!(app.fork.matrix.line(&id, "0").unwrap().event_id.is_some());
            }
            snapshot(&mut app, "relay", raw, vec![]);
            assert!(app.buffer_by_id(&id).unwrap().messages.is_empty());
            assert!(app.fork.matrix.line(&id, "0").is_none());
        }
    }

    #[test]
    fn retention_limit_blocks_paging_and_a_lost_event_stops_an_inflight_page() {
        let (mut app, requests) = installed();
        snapshot(&mut app, "relay", 7, rows(20));
        request_older(&mut app, ROOM);
        let tag = requested_snapshot(&requests, "7");
        let mut retained = rows(WEECHAT_DEFAULT_LIMIT as i64);
        reply(&mut app, &tag, retained.clone());
        request_older(&mut app, ROOM);
        assert!(requests.lock().unwrap().is_empty());
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            status(&mut app, ui, ROOM);
        });
        out.textures_delta.clear();
        assert!(out.shapes.iter().any(|shape| text_y(
            &shape.shape,
            "WeeChat keeps only 4096 lines"
        )
        .is_some()));

        // An IRC buffer on this connection proves the relay keeps at least 4100.
        let irc = (0..4100)
            .map(|id| {
                line(
                    id,
                    "IRC line",
                    json!(["irc_privmsg", "notify_message", "nick_alice", "log1"]),
                )
            })
            .collect();
        snapshot(&mut app, "relay", 9, irc);
        request_older(&mut app, ROOM);
        assert_eq!(
            requests.lock().unwrap().pop(),
            Some(Request::Send("7".into(), "/matrix history".into()))
        );
        marker(&mut app, 5000, "matrix_history_page added=1 exhausted=0");
        let tag = requested_snapshot(&requests, "7");
        retained.remove(0);
        retained.push(line(
            7000,
            "backfill",
            json!(["matrix_text", "matrix_id_$backfill:example.org"]),
        ));
        reply(&mut app, &tag, retained);
        assert_eq!(app.fork.history.rooms[ROOM].phase, Phase::Gap);
        request_older(&mut app, ROOM);
        assert!(requests.lock().unwrap().is_empty());
    }

    #[test]
    fn rewritten_controls_disappear_and_clear_leaves_a_working_history_button() {
        let (mut app, requests) = installed();
        snapshot(&mut app, "relay", 7, rows(4));
        event(
            &mut app,
            "relay",
            "buffer_line_data_changed",
            7,
            line(
                1,
                "matrix_history_page added=0 exhausted=1",
                json!(["matrix_history_page", "matrix_smart_filter"]),
            ),
        );
        assert!(app
            .buffer_by_id(ROOM)
            .unwrap()
            .messages
            .iter()
            .all(|line| line.id != "1"));
        let tag = requested_snapshot(&requests, "7");
        reply(&mut app, &tag, rows(4));
        assert_eq!(app.fork.history.rooms[ROOM].phase, Phase::Idle);
        event(&mut app, "relay", "buffer_cleared", 7, matrix_room(7));
        assert!(app.buffer_by_id(ROOM).unwrap().messages.is_empty());
        request_older(&mut app, ROOM);
        assert_eq!(
            requests.lock().unwrap().pop(),
            Some(Request::Send("7".into(), "/matrix history".into()))
        );
    }

    #[test]
    fn reselect_does_not_fetch_a_short_snapshot_while_history_is_pending() {
        let (mut app, requests) = capture_relay_details(app());
        app.sync_read_weechat = false;
        buffers(&mut app, "relay", vec![matrix_room(7), irc_channel(8)]);
        snapshot(&mut app, "relay", 7, rows(3));
        requests.lock().unwrap().clear();
        request_older(&mut app, ROOM);
        let tag = requested_snapshot(&requests, "7");
        app.select_buffer("relay/8".into());
        app.select_buffer(ROOM.into());
        assert!(requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| !matches!(request, Request::Selection(id, _) if id == "7")));
        snapshot(&mut app, "relay", 7, rows(1));
        assert_eq!(app.buffer_by_id(ROOM).unwrap().messages.len(), 3);
        reply(&mut app, &tag, rows(600));
        assert_eq!(app.buffer_by_id(ROOM).unwrap().messages.len(), 600);
    }

    fn text_y(shape: &egui::Shape, text: &str) -> Option<f32> {
        match shape {
            egui::Shape::Text(shape) if shape.galley.text().trim().starts_with(text) => {
                Some(shape.pos.y)
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| text_y(shape, text)),
            _ => None,
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn real_chat_restores_the_current_viewport_after_the_anchor_is_edited() {
        let (mut app, requests) = installed();
        app.show_inline_images = false;
        app.show_link_previews = false;
        app.update_check = false;
        let ctx = egui::Context::default();
        crate::ui::fonts::apply(&ctx, "", 0);
        let mut frame = eframe::Frame::_new_kittest();
        let mut time = 0.0;
        let mut render = |app: &mut WeeChatApp| {
            time += 0.3;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1050.0, 520.0),
                    )),
                    time: Some(time),
                    ..Default::default()
                },
                |ui| eframe::App::ui(app, ui, &mut frame),
            );
            output.textures_delta.clear();
            output
        };
        snapshot(&mut app, "relay", 7, rows(100));
        app.show_line(ROOM.into(), "57".into());
        for _ in 0..5 {
            render(&mut app);
        }
        let event_at = |app: &WeeChatApp| {
            let anchor = app.fork.history.rooms[ROOM].viewport.as_ref().unwrap();
            let (RetainedRow::Event(event), _) = &anchor.keys[anchor.index] else {
                panic!("anchor without an event");
            };
            event
                .trim_start_matches('$')
                .split_once(':')
                .unwrap()
                .0
                .parse::<usize>()
                .unwrap()
        };
        let at_click = event_at(&app);
        request_older(&mut app, ROOM);
        let tag = requested_snapshot(&requests, "7");
        app.show_line(ROOM.into(), "33".into());
        for _ in 0..5 {
            render(&mut app);
        }
        let before_frame = render(&mut app);
        let latest = event_at(&app);
        assert_ne!(latest, at_click);
        let before_text = format!("message {latest}");
        let position = |output: &egui::FullOutput, text: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| text_y(&shape.shape, text))
                .unwrap_or_else(|| panic!("chat did not draw {text}"))
        };
        let before = position(&before_frame, &before_text);
        let mut reloaded = rows(100);
        for row in &mut reloaded {
            row["id"] = json!(row["id"].as_i64().unwrap() + 500);
        }
        reloaded[latest]["message"] = json!("edited anchor");
        let mut older = rows(10);
        for row in &mut older {
            row["date"] = json!("2026-12-10T07:00:00Z");
            row["tags"] = json!(["matrix_text", "notify_none", "no_highlight"]);
        }
        reloaded.extend(older);
        reply(&mut app, &tag, reloaded);
        render(&mut app);
        let after = position(&render(&mut app), "edited anchor");
        assert!(
            (before - after).abs() < 2.0,
            "before={before} after={after} event={latest}"
        );
    }

    #[test]
    fn parses_matrix_history_completion_marker() {
        use crate::fork::matrix::meta::LineMeta;
        let tags = json!(["matrix_history_page", "matrix_smart_filter"]);
        let row = line(3, "matrix_history_page added=200 exhausted=0", tags.clone());
        assert_eq!(
            LineMeta::decode(row.as_object().unwrap()).history_page,
            Some(HistoryPage {
                added: 200,
                exhausted: false,
                state: HistoryState::Page
            })
        );
        let row = line(
            4,
            "matrix_history_page added=0 exhausted=1 state=unavailable",
            tags,
        );
        assert_eq!(
            LineMeta::decode(row.as_object().unwrap()).history_page,
            Some(HistoryPage {
                added: 0,
                exhausted: true,
                state: HistoryState::Unavailable
            })
        );
        let row = line(
            5,
            "matrix_history_page added=2 exhausted=1",
            json!(["matrix_text"]),
        );
        assert!(LineMeta::decode(row.as_object().unwrap())
            .history_page
            .is_none());
    }

    #[test]
    fn empty_initial_page_does_not_auto_load_history() {
        let (mut app, requests) = installed();
        request_older(&mut app, ROOM);
        tick(&mut app, &egui::Context::default(), Instant::now() + WAIT);
        assert!(requests.lock().unwrap().is_empty());

        snapshot(&mut app, "relay", 7, vec![]);
        tick(&mut app, &egui::Context::default(), Instant::now() + WAIT);
        assert!(requests.lock().unwrap().is_empty());
        request_older(&mut app, ROOM);
        let tag = requested_snapshot(&requests, "7");
        reply(&mut app, &tag, vec![]);
        assert!(requests.lock().unwrap().is_empty());
        request_older(&mut app, ROOM);
        assert_eq!(
            *requests.lock().unwrap(),
            [Request::Send("7".into(), "/matrix history".into())]
        );
    }

    #[test]
    fn busy_and_failed_markers_cannot_consume_an_outstanding_command() {
        let (mut app, requests) = installed();
        snapshot(&mut app, "relay", 7, rows(1));
        request_older(&mut app, ROOM);
        let tag = requested_snapshot(&requests, "7");
        reply(&mut app, &tag, rows(1));

        request_older(&mut app, ROOM);
        assert_eq!(
            requests.lock().unwrap().pop(),
            Some(Request::Send("7".into(), "/matrix history".into()))
        );
        marker(
            &mut app,
            10,
            "matrix_history_page added=0 exhausted=0 state=busy",
        );
        request_older(&mut app, ROOM);
        assert!(requests.lock().unwrap().is_empty());
        marker(
            &mut app,
            11,
            "matrix_history_page added=0 exhausted=0 state=failed",
        );
        let tag = requested_snapshot(&requests, "7");
        reply(&mut app, &tag, rows(1));
        assert!(app.fork.history.rooms[ROOM].command.is_some());
        tick(&mut app, &egui::Context::default(), Instant::now() + WAIT);
        assert_eq!(app.fork.history.rooms[ROOM].phase, Phase::Retry(NO_PROGRESS));
        assert!(requests.lock().unwrap().is_empty());

        request_older(&mut app, ROOM);
        let tag = requested_snapshot(&requests, "7");
        reply(&mut app, &tag, rows(1));
        request_older(&mut app, ROOM);
        assert_eq!(
            requests.lock().unwrap().pop(),
            Some(Request::Send("7".into(), "/matrix history".into()))
        );
        marker(
            &mut app,
            11,
            "matrix_history_page added=0 exhausted=0 state=failed",
        );
        assert!(app.fork.history.rooms[ROOM].command.is_some());
        tick(
            &mut app,
            &egui::Context::default(),
            Instant::now() + WAIT * 2,
        );
        assert!(app.fork.history.rooms[ROOM].command.is_none());
        assert_eq!(app.fork.history.rooms[ROOM].phase, Phase::Retry(NO_PROGRESS));
    }

    #[test]
    fn rooms_page_independently_and_close_or_reconnect_drops_requests() {
        let (mut app, requests) = installed();
        snapshot(&mut app, "relay", 7, rows(1));
        snapshot(&mut app, "relay", 8, rows(1));
        snapshot(&mut app, "relay", 9, rows(1));
        assert!(!is_room(&app, "relay/9"));
        request_older(&mut app, "relay/9");
        assert!(requests.lock().unwrap().is_empty());
        request_older(&mut app, ROOM);
        let first = requested_snapshot(&requests, "7");
        request_older(&mut app, "relay/8");
        let second = requested_snapshot(&requests, "8");
        event(&mut app, "relay", "buffer_closed", 8, matrix_room(8));
        reply(&mut app, &second, rows(9));
        assert!(!app.fork.history.rooms.contains_key("relay/8"));
        assert!(matches!(
            app.fork.history.rooms[ROOM].phase,
            Phase::Retaining { .. }
        ));
        app.handle_event("relay", crate::relay::backend::BackendEvent::Connected);
        reply(&mut app, &first, rows(9));
        assert!(app.fork.history.rooms.is_empty());
    }


    #[cfg(target_os = "linux")]
    #[test]
    fn paging_click_keeps_focus_and_viewport_and_timeout_offers_a_safe_retry() {
        use egui::{
            Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, TouchPhase,
        };

        fn label<'a>(shape: &'a egui::Shape, name: &str) -> Option<&'a egui::epaint::TextShape> {
            match shape {
                egui::Shape::Text(text) if text.galley.text().trim() == name => Some(text),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| label(shape, name)),
                _ => None,
            }
        }
        fn position(output: &egui::FullOutput, text: &str) -> Option<Pos2> {
            output.shapes.iter().find_map(|shape| {
                let text = label(&shape.shape, text)?;
                let point = text.pos + text.galley.size() * 0.5;
                shape.clip_rect.contains(point).then_some(point)
            })
        }

        let (mut app, requests) = installed();
        app.show_inline_images = false;
        app.show_link_previews = false;
        app.update_check = false;
        app.sync_read_weechat = false;
        app.available_fonts.clear();
        let ctx = egui::Context::default();
        crate::ui::fonts::apply(&ctx, "", 0);
        let editor = crate::fork::ui::composer::input_id(&app, crate::ui::input::input_id());
        let mut frame = eframe::Frame::_new_kittest();
        let mut time = 0.0;
        let mut render = |app: &mut WeeChatApp, events| {
            time += 0.07;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Pos2::ZERO,
                        egui::vec2(1150.0, 580.0),
                    )),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| eframe::App::ui(app, ui, &mut frame),
            );
            output.textures_delta.clear();
            output
        };
        let wheel = || Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 20_000.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };

        snapshot(&mut app, "relay", 7, rows(90));
        app.focus_input = true;
        render(&mut app, vec![]);
        render(
            &mut app,
            vec![Event::PointerMoved(Pos2::new(670.0, 250.0)), wheel()],
        );
        for _ in 0..14 {
            render(&mut app, vec![]);
        }
        let top = render(&mut app, vec![]);
        assert_eq!(app.fork.send_reveal.viewport().unwrap().1, 0.0);
        assert!(
            requests.lock().unwrap().is_empty(),
            "scroll alone may not page the relay"
        );
        let load = position(&top, "Load older messages").unwrap();
        render(
            &mut app,
            vec![Event::PointerMoved(load), button(load, true)],
        );
        let loading = render(&mut app, vec![button(load, false)]);
        assert!(position(&loading, "Loading older messages…").is_some());
        assert!(ctx.memory(|memory| memory.has_focus(editor)));
        let first = requested_snapshot(&requests, "7");

        // The additional retained rows arrive above the visible transcript.
        let anchor = (0..90)
            .rev()
            .find_map(|index| {
                let name = format!("message {index}");
                position(&loading, &name).map(|pos| (name, pos.y))
            })
            .expect("a visible message beneath the loading label");
        let mut backfill = rows(90);
        let mut older = rows(8);
        for row in &mut older {
            row["id"] = json!(200 + row["id"].as_i64().unwrap());
            row["date"] = json!("2026-12-10T07:00:00Z");
            row["message"] = json!("older row");
            row["tags"] = json!(["matrix_text", "notify_none", "no_highlight"]);
        }
        backfill.extend(older);
        reply(&mut app, &first, backfill);
        render(&mut app, vec![]);
        let arrived = render(&mut app, vec![]);
        assert!(position(&arrived, "Loading older messages…").is_none());
        let (name, anchor_y) = anchor;
        let after_y = position(&arrived, &name)
            .unwrap_or_else(|| panic!("{name} left the viewport"))
            .y;
        assert!(
            (anchor_y - after_y).abs() <= 0.5,
            "anchor moved from {anchor_y} to {after_y}"
        );
        assert!(ctx.memory(|memory| memory.has_focus(editor)));

        render(
            &mut app,
            vec![Event::PointerMoved(Pos2::new(670.0, 250.0)), wheel()],
        );
        for _ in 0..14 {
            render(&mut app, vec![]);
        }
        let top = render(&mut app, vec![]);
        assert_eq!(app.fork.send_reveal.viewport().unwrap().1, 0.0);
        let load = position(&top, "Load older messages").unwrap();
        render(
            &mut app,
            vec![Event::PointerMoved(load), button(load, true)],
        );
        let pending = render(&mut app, vec![button(load, false)]);
        assert!(position(&pending, "Loading older messages…").is_some());
        assert_eq!(
            requests.lock().unwrap().drain(..).collect::<Vec<_>>(),
            [Request::Send("7".into(), "/matrix history".into())],
        );
        for _ in 0..3 {
            render(&mut app, vec![wheel()]);
        }
        assert!(requests.lock().unwrap().is_empty());

        assert!(position(&pending, "Retry").is_none());
        let loading_y = position(&pending, "message 0").unwrap().y;
        tick(&mut app, &ctx, Instant::now() + WAIT);
        let timed_out = render(&mut app, vec![]);
        assert!(position(
            &timed_out,
            NO_PROGRESS
        )
        .is_some());
        let retry_y = position(&timed_out, "message 0").unwrap().y;
        eprintln!("paging viewport anchor y={loading_y}→{retry_y}");
        assert!(
            (loading_y - retry_y).abs() <= 0.5,
            "paging timeout moved the viewport anchor: {loading_y} → {retry_y}"
        );
        let retry = position(&timed_out, "Retry").unwrap();
        render(
            &mut app,
            vec![Event::PointerMoved(retry), button(retry, true)],
        );
        let pending = render(&mut app, vec![button(retry, false)]);
        assert!(position(&pending, "Loading older messages…").is_some());
        assert!(ctx.memory(|memory| memory.has_focus(editor)));
        requested_snapshot(&requests, "7");
        assert!(
            requests.lock().unwrap().is_empty(),
            "retry only reads retained rows while the command can still finish"
        );
    }

    #[test]
    fn day_and_paging_labels_never_count_as_the_relay_read_or_viewport_tail() {
        use chrono::{Local, TimeZone, Utc};

        let (mut app, requests) = installed();
        app.update_check = false;
        app.sync_read_weechat = true;
        app.show_inline_images = false;
        app.show_link_previews = false;
        app.show_filtered_lines = false;
        let mut room = matrix_room(7);
        room["last_read_line_id"] = json!(1);
        buffers(&mut app, "relay", vec![room]);

        let local_date = |day| Local.with_ymd_and_hms(2026, 12, day, 12, 0, 0).unwrap();
        let mut history = rows(60);
        for (row, day) in history.iter_mut().zip([8, 8].into_iter().chain(std::iter::repeat(9))) {
            let date = local_date(day).with_timezone(&Utc).to_rfc3339();
            row["date"] = json!(date);
            row["date_printed"] = json!(date);
        }
        snapshot(&mut app, "relay", 7, history);
        dispatch(&mut app, "relay", json!({
            "request_id": "_hotlist_poll", "code": 200, "body": [
                {"buffer_id": 7.0, "priority": 1, "count": [0, 58, 0, 0]}
            ]
        }));
        request_older(&mut app, ROOM);
        let _pending = requested_snapshot(&requests, "7");

        let ctx = egui::Context::default();
        crate::ui::fonts::apply(&ctx, "", 0);
        let mut frame = eframe::Frame::_new_kittest();
        let mut time = 0.0;
        let mut render = |app: &mut WeeChatApp, focused| {
            time += 0.1;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1100.0, 700.0),
                    )),
                    focused,
                    time: Some(time),
                    ..Default::default()
                },
                |ui| eframe::App::ui(app, ui, &mut frame),
            );
            output.textures_delta.clear();
            output
        };
        app.show_line(ROOM.into(), "1".into());
        for _ in 0..4 {
            render(&mut app, true);
        }
        let output = render(&mut app, true);
        let y = |label: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| text_y(&shape.shape, label))
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let label = local_date(9).format("%A, %-d %B %Y").to_string();
        assert!(y("Loading older messages…") < y("message 0"));
        assert!(y("message 1") < y(&label));
        assert!(y(&label) < y("Unread messages"));
        assert!(y("Unread messages") < y("message 2"));
        assert_eq!(
            app.buffer_by_id(ROOM).unwrap().last_read_id.as_deref(),
            Some("1")
        );

        assert!(output.shapes.iter().all(|shape| {
            text_y(&shape.shape, "message 59").is_none_or(|y| y > shape.clip_rect.bottom())
        }));
        let dispatch_reads = |app: &mut WeeChatApp| {
            crate::fork::read_state::sync_tick(app, &ctx, Instant::now() + Duration::from_secs(3));
        };
        dispatch_reads(&mut app);
        assert!(requests.lock().unwrap().is_empty());
        app.show_line(ROOM.into(), "59".into());
        for _ in 0..4 {
            render(&mut app, true);
        }
        assert_eq!(
            app.buffer_by_id(ROOM).unwrap().last_read_id.as_deref(),
            Some("59")
        );
        dispatch_reads(&mut app);
        assert_eq!(*requests.lock().unwrap(), [
            Request::Send("7".into(), "/buffer set hotlist -1".into()),
        ]);
        let viewport = app.fork.history.rooms[ROOM].viewport.as_ref().unwrap();
        assert_eq!(
            viewport.keys[viewport.index].0,
            RetainedRow::Event("$59:example.org".into())
        );
    }
}
