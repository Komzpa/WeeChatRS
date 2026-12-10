use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::{
    fork::{
        matrix::{meta::MatrixStore, upload::RelayBatch}, session::SavedReadMarker, timeline::plausible_date,
    },
    relay::models::{Buffer, BufferActivity, Line, WeeChatResponse},
    ui::app::WeeChatApp,
};

const SYNC_INTERVAL: Duration = Duration::from_secs(5);
const SYNC_SETTLE: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub struct ReadState {
    visit: Option<Visit>,
    relay: HashMap<String, RelayPosition>,
    painted_tails: HashMap<String, String>,
    painted_mentions: HashMap<String, Vec<String>>,
    unfocused_frame: Option<u64>,
    jump_anchor: Option<(u64, String, String)>,
    wire_tail: HashMap<String, WireTail>,
    sent_reads: HashMap<String, SentRead>,
    selected_mentions: HashMap<String, SelectedMentions>,
}

#[derive(Clone, PartialEq, Eq)]
enum RelayPosition {
    Reported(String),
    Resolved(SavedReadMarker),
}

struct WireTail {
    line: String,
    received: Arc<()>,
    seen: bool,
    needs_clear: bool,
    pending: Option<EarnedRead>,
}

struct SentRead {
    session: u64,
    slot: i64,
    at: Instant,
    matrix_target: Option<Weak<()>>,
}

struct EarnedRead {
    due: Instant,
    session: u64,
    frame: u64,
    target: Weak<()>,
    tail: SavedReadMarker,
    visit: Option<Weak<()>>,
}

struct SelectedMentions {
    target: Weak<()>,
    rows: HashSet<String>,
}

struct Visit {
    buffer_id: String,
    marker_key: String,
    marker: Option<SavedReadMarker>,
    token: Arc<()>,
    followed: bool,
    awaiting_initial_position: bool,
    archive_boundaries: HashMap<String, (String, Weak<()>, Option<SavedReadMarker>)>,
    archive_fetches: HashMap<String, Weak<()>>,
}

impl Visit {
    fn matches(&self, matrix: &MatrixStore, buffer: &Buffer) -> bool {
        self.buffer_id == buffer.id && self.marker_key == marker_key(matrix, buffer)
    }
}

impl ReadState {
    pub fn reset_connection(&mut self, conn: &str) {
        let owns = |id: &str| id.split_once('/').is_some_and(|(owner, _)| owner == conn);
        self.relay.retain(|id, _| !owns(id));
        self.wire_tail.retain(|id, _| !owns(id));
        self.sent_reads.retain(|id, _| !owns(id));
        self.painted_tails.retain(|id, _| !owns(id));
        self.painted_mentions.retain(|id, _| !owns(id));
        if self.visit.as_ref().is_some_and(|visit| owns(&visit.buffer_id)) {
            self.visit = None;
        }
    }

    pub fn close(&mut self, id: &str) {
        self.relay.remove(id);
        self.wire_tail.remove(id);
        self.sent_reads.remove(id);
        self.painted_tails.remove(id);
        self.painted_mentions.remove(id);
        if self.visit.as_ref().is_some_and(|visit| visit.buffer_id == id) {
            self.visit = None;
        }
    }

    fn set_wire_tail(&mut self, id: &str, line: &str) {
        let previous = self.wire_tail.get(id);
        if previous.is_some_and(|tail| tail.line == line) {
            return;
        }
        let needs_clear = previous.is_some_and(|tail| tail.needs_clear);
        self.wire_tail.insert(id.to_owned(), WireTail {
            line: line.to_owned(),
            received: Arc::new(()),
            seen: false,
            needs_clear,
            pending: None,
        });
    }

    pub fn changed(&mut self, id: &str, line: &str) {
        if let Some(tail) = self.wire_tail.get_mut(id) {
            let replaces_tail = tail.line == line || tail.pending.as_ref()
                .is_some_and(|pending| pending.tail.line_id == line);
            let newer_slot = line.parse::<i64>().ok().zip(tail.line.parse::<i64>().ok())
                .is_some_and(|(line, tail)| line > tail);
            if replaces_tail || newer_slot {
                tail.seen = false;
                tail.pending = None;
            }
        }
    }

    pub fn hide_slot(&mut self, id: &str, line: &str) {
        if let Some(tail) = self.wire_tail.get_mut(id) {
            if tail.line == line {
                self.wire_tail.remove(id);
            } else if tail.pending.as_ref().is_some_and(|pending| pending.tail.line_id == line) {
                tail.seen = false;
                tail.pending = None;
            }
        }
    }

    pub fn relay_position(&mut self, id: &str, position: Option<&str>) {
        match position {
            Some("-1") => {
                self.relay.remove(id);
            }
            Some(position) => {
                self.relay
                    .insert(id.to_owned(), RelayPosition::Reported(position.to_owned()));
            }
            None => {}
        }
    }
}

/// A relay slot can survive a login change. Its transient read evidence cannot.
pub(super) fn account_changed(app: &mut WeeChatApp, id: &str) {
    app.fork.read_state.close(id);
    app.weechat_hotlist.remove(id);
    app.cleared_buffer_ids.remove(id);
    app.mentions_seen_in(id);
    if let Some(mentions) = app.fork.read_state.selected_mentions.remove(id) {
        app.mentions.unseen = app.mentions.unseen.saturating_sub(mentions.rows.len());
    }
}

fn timestamp(line: &Line) -> i64 {
    line.timestamp.timestamp_nanos_opt().unwrap_or_default()
}

fn fingerprint(line: &Line) -> String {
    let mut hash = Sha256::new();
    hash.update((line.plain_prefix.len() as u64).to_le_bytes());
    hash.update(&line.plain_prefix);
    hash.update(&line.plain_message);
    format!("{:x}", hash.finalize())
}

fn event_id<'a>(matrix: &'a MatrixStore, buffer: &Buffer, line: &Line) -> Option<&'a str> {
    matrix.line(&buffer.id, &line.id)?.event_id.as_deref()
}

impl SavedReadMarker {
    fn from_line(matrix: &MatrixStore, buffer: &Buffer, index: usize) -> Self {
        let line = &buffer.messages[index];
        let event_id = event_id(matrix, buffer, line).map(str::to_owned);
        let fingerprint = event_id.is_none().then(|| fingerprint(line));
        let mut marker = Self {
            line_id: line.id.clone(),
            timestamp_nanos: timestamp(line),
            event_id,
            fingerprint,
            occurrence: None,
            seen_day: Some(crate::fork::session::today()),
        };
        marker.occurrence = Some(
            buffer
                .messages
                .iter()
                .take(index)
                .filter(|line| marker.matches(matrix, buffer, line))
                .count(),
        );
        marker
    }

    fn matches(&self, matrix: &MatrixStore, buffer: &Buffer, line: &Line) -> bool {
        if let Some(event) = &self.event_id {
            return event_id(matrix, buffer, line) == Some(event);
        }
        timestamp(line) == self.timestamp_nanos
            && self
                .fingerprint
                .as_ref()
                .is_none_or(|expected| fingerprint(line) == *expected)
    }

    fn exact_position(&self, matrix: &MatrixStore, buffer: &Buffer) -> Option<usize> {
        let candidates = buffer
            .messages
            .iter()
            .enumerate()
            .filter(|(_, line)| self.matches(matrix, buffer, line));
        if self.event_id.is_some() {
            // A message can occupy several rows. Never extend a saved position
            // to a fragment that was not part of the recorded occurrence.
            return candidates
                .into_iter()
                .nth(self.occurrence.unwrap_or(0))
                .map(|(index, _)| index);
        }
        if self.fingerprint.is_some() {
            // An apparently unique hash can be the duplicate that survived
            // trimming. Without stable event IDs, require the relay slot too.
            return candidates
                .into_iter()
                .nth(self.occurrence?)
                .filter(|(_, line)| line.id == self.line_id)
                .map(|(index, _)| index);
        }
        candidates
            .filter(|(_, line)| line.id == self.line_id)
            .map(|(index, _)| index)
            .next()
    }

    fn boundary(&self, matrix: &MatrixStore, buffer: &Buffer) -> usize {
        let date = chrono::DateTime::from_timestamp_nanos(self.timestamp_nanos);
        if !plausible_date(date) {
            return 0;
        }
        if let Some(index) = self.exact_position(matrix, buffer) {
            return index + 1;
        }
        // With no exact match, the timestamp alone proves only earlier rows.
        buffer
            .messages
            .iter()
            .position(|line| {
                plausible_date(line.timestamp) && timestamp(line) >= self.timestamp_nanos
            })
            .unwrap_or(buffer.messages.len())
    }
}

fn chat<'a>(app: &'a WeeChatApp, id: &str) -> Option<&'a Buffer> {
    app.buffer_by_id(id).filter(|buffer| {
        app.fork.timeline.is_chat(buffer, &app.fork.matrix)
            && (app.weechat_localvars.contains_key(id) || super::buffer_kind::matrix_buffer(&app.fork.matrix, id))
    })
}

pub fn tracked(app: &WeeChatApp, id: &str) -> bool {
    chat(app, id).is_some()
}

pub fn live_line(app: &mut WeeChatApp, id: &str, line: &Line, tracked: bool, own: bool) {
    if tracked && relay_row(line) {
        let state = &mut app.fork.read_state;
        state.changed(id, &line.id);
        state.set_wire_tail(id, &line.id);
    }
    if !app.show_mentions || own || !line.highlight || !line.displayed
        || app.selected_buffer_id.as_deref() != Some(id)
        || app.fork.matrix.room_identity(id).is_none()
        || chat(app, id).is_none_or(|buffer| {
            buffer.muted || buffer.name == "highmon"
                || crate::ui::app::is_highmon_buffer(&buffer.full_name)
                || buffer.messages.iter().any(|row| row.id == line.id)
        })
    {
        return;
    }
    let Some(target) = app.fork.matrix.relay_target(id) else { return };
    let mentions = app.fork.read_state.selected_mentions.entry(id.to_owned())
        .or_insert_with(|| SelectedMentions { target: target.clone(), rows: HashSet::new() });
    if !mentions.target.ptr_eq(&target) {
        app.mentions.unseen = app.mentions.unseen.saturating_sub(mentions.rows.len());
        *mentions = SelectedMentions { target, rows: HashSet::new() };
    }
    if mentions.rows.insert(line.id.clone()) {
        app.mentions.unseen += 1;
    }
}

fn acknowledge_mentions(app: &mut WeeChatApp, id: &str, rows: impl IntoIterator<Item = String>) -> bool {
    let Some(mentions) = app.fork.read_state.selected_mentions.get_mut(id) else { return false };
    let before = mentions.rows.len();
    if mentions.target.strong_count() != 0 {
        for row in rows {
            mentions.rows.remove(&row);
        }
    } else {
        mentions.rows.clear();
    }
    let seen = before - mentions.rows.len();
    if mentions.rows.is_empty() {
        app.fork.read_state.selected_mentions.remove(id);
    }
    app.mentions.unseen = app.mentions.unseen.saturating_sub(seen);
    seen != 0
}

fn prune_mentions(app: &mut WeeChatApp) -> bool {
    let mut removed = 0;
    app.fork.read_state.selected_mentions.retain(|_, mentions| {
        let keep = app.show_mentions && mentions.target.strong_count() != 0;
        if !keep {
            removed += mentions.rows.len();
        }
        keep
    });
    let previous = app.mentions.unseen;
    app.mentions.unseen = previous.saturating_sub(removed);
    app.mentions.unseen != previous
}

fn relay_read(app: &WeeChatApp, buffer: &Buffer) -> Option<(Option<usize>, bool)> {
    if !app.sync_read_weechat {
        return None;
    }
    let (index, slot) = match app.fork.read_state.relay.get(&buffer.id)? {
        RelayPosition::Reported(id) => (
            buffer.messages.iter().position(|line| &line.id == id),
            id.parse::<i64>().ok(),
        ),
        RelayPosition::Resolved(marker) => {
            let index = marker.exact_position(&app.fork.matrix, buffer)?;
            let line = &buffer.messages[index];
            (Some(index), (line.id == marker.line_id).then(|| line.id.parse::<i64>().ok()).flatten())
        }
    };
    // A relay pointer is physical, while Matrix sorts by event timestamp.
    let covers_wire = app.fork.read_state.wire_tail.get(&buffer.id).is_some_and(|wire| {
        slot.is_some_and(|slot| wire.line.parse::<i64>().is_ok_and(|tail| slot >= tail))
            || index.is_some_and(|index| buffer.messages[index].id == wire.line)
    });
    let position = if covers_wire && slot.is_some_and(|slot| {
        buffer.messages.iter().all(|line| line.id.parse::<i64>().is_ok_and(|id| id <= slot) || !relay_row(line))
    }) {
        tail_index(buffer, true)
    } else {
        index.filter(|index| relay_row(&buffer.messages[*index]))
    };
    Some((position, covers_wire))
}

fn confirmed_position(app: &WeeChatApp, buffer: &Buffer) -> Option<usize> {
    relay_read(app, buffer)?.0
}

/// Keep the old name for IRC and unverified legacy Matrix buffers. A verified
/// login may only use positions saved under that exact MXID.
pub(crate) fn marker_key<'a>(matrix: &MatrixStore, buffer: &'a Buffer) -> std::borrow::Cow<'a, str> {
    let owner = matrix.buffer(&buffer.id).and_then(|meta| meta.account_mxid.as_deref());
    match owner {
        Some(owner) => std::borrow::Cow::Owned(format!("{}\0{owner}", buffer.full_name)),
        None => std::borrow::Cow::Borrowed(&buffer.full_name),
    }
}

pub fn selected(app: &mut WeeChatApp, id: &str) {
    let buffer = chat(app, id);
    if app.fork.read_state.visit.as_ref().zip(buffer).is_some_and(|(visit, buffer)| {
        visit.matches(&app.fork.matrix, buffer)
            && (!visit.awaiting_initial_position || buffer.messages.is_empty())
    }) {
        return;
    }
    app.fork.read_state.visit = buffer.map(|buffer| {
        let key = marker_key(&app.fork.matrix, buffer);
        let saved = app.fork.session.read_markers.get(key.as_ref());
        let marker = confirmed_position(app, buffer)
            .filter(|index| saved.is_none_or(|saved| *index >= saved.boundary(&app.fork.matrix, buffer)))
            .map(|index| SavedReadMarker::from_line(&app.fork.matrix, buffer, index))
            .or_else(|| saved.cloned());
        Visit {
            buffer_id: id.to_owned(),
            marker_key: key.into_owned(),
            marker,
            token: Arc::new(()),
            followed: false,
            awaiting_initial_position: buffer.messages.is_empty(),
            archive_boundaries: HashMap::new(),
            archive_fetches: HashMap::new(),
        }
    });
}

/// The read inputs that can change a boundary without changing its transcript.
pub(crate) struct BoundaryKey {
    saved: Option<SavedReadMarker>,
    relay: Option<RelayPosition>,
    wire: Option<String>,
}

impl BoundaryKey {
    pub(crate) fn new(app: &WeeChatApp, buffer: &Buffer) -> Self {
        let (saved, relay, wire) = Self::inputs(app, buffer);
        Self { saved: saved.cloned(), relay: relay.cloned(), wire: wire.map(str::to_owned) }
    }

    pub(crate) fn matches(&self, app: &WeeChatApp, buffer: &Buffer) -> bool {
        let (saved, relay, wire) = Self::inputs(app, buffer);
        self.saved.as_ref() == saved && self.relay.as_ref() == relay && self.wire.as_deref() == wire
    }

    fn inputs<'a>(
        app: &'a WeeChatApp,
        buffer: &Buffer,
    ) -> (Option<&'a SavedReadMarker>, Option<&'a RelayPosition>, Option<&'a str>) {
        let key = marker_key(&app.fork.matrix, buffer);
        let saved = app.fork.session.read_markers.get(key.as_ref());
        if !app.sync_read_weechat {
            return (saved, None, None);
        }
        let relay = app.fork.read_state.relay.get(&buffer.id);
        let wire = app.fork.read_state.wire_tail.get(&buffer.id).map(|tail| tail.line.as_str());
        (saved, relay, wire)
    }
}

/// Resolve the newest verified read position for a physical relay buffer.
pub fn current_boundary(app: &WeeChatApp, buffer: &Buffer) -> usize {
    let local = app.fork.session.read_markers.get(marker_key(&app.fork.matrix, buffer).as_ref())
        .map_or(0, |marker| marker.boundary(&app.fork.matrix, buffer));
    local.max(confirmed_position(app, buffer).map_or(0, |index| index + 1))
}

/// The visit keeps the divider from moving as this window paints messages.
pub fn visit_boundary(app: &WeeChatApp, buffer: &Buffer) -> Option<usize> {
    let visit = app
        .fork
        .read_state
        .visit
        .as_ref()
        .filter(|visit| visit.matches(&app.fork.matrix, buffer))?;
    Some(visit.marker.as_ref().map_or(0, |marker| marker.boundary(&app.fork.matrix, buffer)))
}

pub(super) fn visit_token(app: &WeeChatApp, id: &str) -> Weak<()> {
    let visit = app.fork.read_state.visit.as_ref().zip(chat(app, id))
        .filter(|(visit, buffer)| visit.matches(&app.fork.matrix, buffer));
    visit.map_or_else(Weak::new, |(visit, _)| Arc::downgrade(&visit.token))
}

fn archive_marker<'a>(app: &'a WeeChatApp, buffer: &Buffer) -> Option<&'a Option<SavedReadMarker>> {
    let selected = chat(app, app.selected_buffer_id.as_deref()?)?;
    let visit = app.fork.read_state.visit.as_ref()?;
    if !visit.matches(&app.fork.matrix, selected) {
        return None;
    }
    let (key, target, marker) = visit.archive_boundaries.get(&buffer.id)?;
    if key != marker_key(&app.fork.matrix, buffer).as_ref()
        || !app.fork.matrix.relay_target(&buffer.id)?.ptr_eq(target)
    {
        return None;
    }
    Some(marker)
}

pub(super) fn has_archive_boundary(app: &WeeChatApp, buffer: &Buffer) -> bool {
    archive_marker(app, buffer).is_some()
}

pub(super) fn archive_visit_boundary(app: &WeeChatApp, buffer: &Buffer) -> Option<usize> {
    let marker = archive_marker(app, buffer)?;
    Some(marker.as_ref().map_or(0, |marker| marker.boundary(&app.fork.matrix, buffer)))
}

fn remember_archive_boundary(app: &mut WeeChatApp, id: &str) {
    let Some(buffer) = chat(app, id) else { return };
    if app.fork.read_state.visit.is_none() || archive_visit_boundary(app, buffer).is_some()
        || !crate::fork::matrix::upgrades::has_activity(buffer)
    {
        return;
    }
    let Some(target) = app.fork.matrix.relay_target(id) else { return };
    let marker = current_boundary(app, buffer).checked_sub(1)
        .map(|index| SavedReadMarker::from_line(&app.fork.matrix, buffer, index));
    let key = marker_key(&app.fork.matrix, buffer).into_owned();
    app.fork.read_state.visit.as_mut().unwrap().archive_boundaries
        .insert(id.to_owned(), (key, target, marker));
}

fn advance(app: &mut WeeChatApp, id: &str, index: usize) -> bool {
    let Some(buffer) = chat(app, id) else {
        return false;
    };
    let Some(line) = buffer.messages.get(index) else {
        return false;
    };
    if !relay_row(line) {
        return false;
    }
    let previous = app.fork.session.read_markers.get(marker_key(&app.fork.matrix, buffer).as_ref());
    if previous.is_some_and(|saved| index < saved.boundary(&app.fork.matrix, buffer)) {
        return false;
    }
    let marker = SavedReadMarker::from_line(&app.fork.matrix, buffer, index);
    let key = marker_key(&app.fork.matrix, buffer).into_owned();
    if app.fork.selection_restore.may_persist(id) {
        app.fork.session.read_markers.insert(key, marker);
        if app.fork.session.read_markers.len() > crate::fork::session::MAX_READ_MARKERS {
            app.fork.session.prune_markers();
        }
    } else {
        return false;
    }
    true
}

pub fn confirmed_read(app: &mut WeeChatApp, id: &str) {
    let Some(buffer) = chat(app, id) else { return };
    let name = marker_key(&app.fork.matrix, buffer).into_owned();
    let index = confirmed_position(app, buffer);
    if let Some(marker) = app.fork.session.read_markers.get_mut(&name) {
        marker.seen_day = Some(crate::fork::session::today());
    }
    let Some(index) = index else { return };
    let buffer = chat(app, id).unwrap();
    if let Some(RelayPosition::Reported(slot)) = app.fork.read_state.relay.get(id) {
        if let Some(position) = buffer.messages.iter().position(|line| &line.id == slot && relay_row(line)) {
            // Keep the observed identity if a history refresh reuses this slot.
            let marker = SavedReadMarker::from_line(&app.fork.matrix, buffer, position);
            app.fork.read_state.relay.insert(id.to_owned(), RelayPosition::Resolved(marker));
        }
    }
    if app.fork.read_state.selected_mentions.contains_key(id) {
        let rows = chat(app, id).unwrap().messages.iter().take(index + 1)
            .map(|row| row.id.clone()).collect::<Vec<_>>();
        acknowledge_mentions(app, id, rows);
    }
    advance(app, id, index);
    update_local(app, id);
}

pub fn from_buffer_info(
    app: &mut WeeChatApp,
    id: &str,
    obj: &Map<String, Value>,
    parse_id: impl Fn(&Value) -> Option<String>,
) {
    let position = obj
        .get("last_read_line_id")
        .or_else(|| obj.get("last_read_line")?.get("id"))
        .and_then(parse_id);
    app.fork.read_state.relay_position(id, position.as_deref());
    confirmed_read(app, id);
}

pub fn refresh_confirmed_read(app: &WeeChatApp, id: &str) -> bool {
    if !tracked(app, id) {
        return false;
    }
    if let Some((client, raw_id)) = app.client_for_buffer(id) {
        client.refresh_buffer(&raw_id);
    }
    true
}

pub fn buffers_listed(app: &mut WeeChatApp, conn: &str) {
    let ids: Vec<_> = app
        .buffers
        .iter()
        .filter(|buffer| {
            buffer
                .id
                .split_once('/')
                .is_some_and(|(owner, _)| owner == conn)
        })
        .map(|buffer| buffer.id.clone())
        .collect();
    let active: HashSet<_> = ids.iter().map(String::as_str).collect();
    let still_listed = |id: &String| {
        id.split_once('/').is_none_or(|(owner, _)| owner != conn)
            || active.contains(id.as_str())
    };
    app.fork.read_state.wire_tail.retain(|id, _| still_listed(id));
    app.fork.read_state.sent_reads.retain(|id, _| still_listed(id));
    for id in ids {
        confirmed_read(app, &id);
    }
}

pub fn already_read_hotlist(app: &WeeChatApp, id: &str) -> bool {
    tracked(app, id) && app.fork.read_state.wire_tail.get(id).is_some_and(|wire| {
        wire.seen && (wire.needs_clear || app.fork.read_state.sent_reads.get(id).is_some_and(|sent| {
            wire.line.parse::<i64>().ok() == Some(sent.slot)
        })) && tail_is_read(app, id)
    })
}

pub fn snapshot_applied(
    app: &mut WeeChatApp,
    id: &str,
    response: &WeeChatResponse,
    parse_id: impl Fn(&Value) -> Option<String>,
) {
    if response
        .code
        .is_some_and(|code| !(200..300).contains(&code))
        || !matches!(response.body, Some(Value::Array(_) | Value::Object(_)))
    {
        return;
    }
    if tracked(app, id) {
        let is_chat_row = |row: &Value| {
            !row.get("tags").is_some_and(|tags| {
                crate::fork::matrix::meta::tags(tags).any(|tag| tag == "matrix_history_page")
            }) && !crate::fork::ui::previews::hides_snapshot_row(app, id, row)
        };
        let last = match response.body.as_ref() {
            Some(Value::Array(rows)) => rows.iter().rev().find(|row| is_chat_row(row)),
            row => row.filter(|row| is_chat_row(row)),
        };
        if let Some(last) = last.and_then(|row| row.get("id")).and_then(parse_id) {
            app.fork.read_state.set_wire_tail(id, &last);
        } else {
            app.fork.read_state.wire_tail.remove(id);
        }
    }
    confirmed_read(app, id);
    if app.selected_buffer_id.as_deref() == Some(id) {
        selected(app, id);
    }
    update_local(app, id);
}

fn relay_row(line: &Line) -> bool {
    // Relay slots are decimal IDs. Pending echoes and local notices are not slots.
    line.id.parse::<i64>().is_ok() && plausible_date(line.timestamp)
}

fn tail_index(buffer: &Buffer, show_filtered: bool) -> Option<usize> {
    buffer.messages.iter().rposition(|line| relay_row(line) && (show_filtered || line.displayed))
}

fn visible_tail(buffer: &Buffer, show_filtered: bool) -> Option<&Line> {
    tail_index(buffer, show_filtered).map(|index| &buffer.messages[index])
}

fn shows_filtered(app: &WeeChatApp, id: &str) -> bool {
    !app.fork.matrix.buffer(id).is_some_and(|meta| meta.is_thread())
        && app.shows_filtered(app.selected_buffer_id.as_deref().unwrap_or(id))
}

pub fn begin_chat_view(app: &mut WeeChatApp, ctx: &egui::Context) {
    // Both painters can consume a jump before their scroll offset takes effect.
    let jump = app.fork.archived_history.pending_jump().or_else(|| {
        let (line, _, scrolled) = app.jump_to_line.as_ref()?;
        (!scrolled).then_some((app.selected_buffer_id.as_deref()?, line.as_str()))
    });
    if let Some((source, line)) = jump {
        app.fork.read_state.jump_anchor =
            Some((ctx.cumulative_frame_nr(), source.to_owned(), line.to_owned()));
    }
}

pub fn observe_row(
    app: &mut WeeChatApp,
    id: Option<&str>,
    ui: &egui::Ui,
    index: usize,
    line: &Line,
    rect: egui::Rect,
) {
    let Some(id) = id.filter(|_| ui.is_rect_visible(rect)) else { return };
    if app.fork.read_state.selected_mentions.get(id)
        .is_some_and(|mentions| mentions.rows.contains(&line.id))
    {
        app.fork.read_state.painted_mentions.entry(id.to_owned()).or_default().push(line.id.clone());
    }
    let Some(buffer) = chat(app, id) else { return };
    let in_thread = app.fork.matrix.buffer(id).is_some_and(|meta| meta.is_thread());
    let normal = in_thread || (app.search_text.is_empty()
        && app.fork.read_state.jump_anchor.as_ref().is_none_or(|(frame, source, target)| {
            *frame != ui.ctx().cumulative_frame_nr() || (source == id && target == &line.id)
        }));
    if normal && tail_index(buffer, shows_filtered(app, id)) == Some(index) {
        app.fork.read_state.painted_tails.insert(id.to_owned(), line.id.clone());
    }
}

fn frame_focused(ctx: &egui::Context) -> bool {
    ctx.input(|input| {
        input.focused && input.events.iter().rev().find_map(|event| match event {
            egui::Event::WindowFocused(focused) => Some(*focused),
            _ => None,
        }).unwrap_or(true)
    })
}

pub fn finish_frame(app: &mut WeeChatApp, ctx: &egui::Context) {
    let tails = std::mem::take(&mut app.fork.read_state.painted_tails);
    let mentions = std::mem::take(&mut app.fork.read_state.painted_mentions);
    let frame = ctx.cumulative_frame_nr();
    if !frame_focused(ctx) {
        // Layout can rerun in this frame after egui has consumed its input events.
        app.fork.read_state.unfocused_frame = Some(frame);
    }
    if ctx.will_discard() {
        return;
    }
    let mut badge_changed = prune_mentions(app);
    if app.fork.read_state.unfocused_frame != Some(frame) {
        for (id, rows) in mentions {
            badge_changed |= acknowledge_mentions(app, &id, rows);
        }
        for (id, painted) in tails {
            let selected = app.selected_buffer_id.as_deref() == Some(&id);
            let in_thread = app.fork.thread.as_ref()
                .and_then(|thread| thread.live_read_buffer(app)) == Some(id.as_str());
            if !selected && !in_thread
                && !crate::fork::matrix::upgrades::is_displayed_source(app, &id)
            {
                continue;
            }
            let Some(buffer) = chat(app, &id) else { continue };
            if visible_tail(buffer, shows_filtered(app, &id)).is_none_or(|line| line.id != painted) {
                continue;
            }
            let now = Instant::now();
            badge_changed |= read_tail(app, &id, now, frame);
            if selected {
                badge_changed |= read_predecessors(app, &id, now, frame);
            }
        }
    }
    if badge_changed {
        ctx.request_repaint();
    }
}

fn has_unread_evidence(app: &WeeChatApp, buffer: &Buffer) -> bool {
    crate::fork::matrix::upgrades::has_activity(buffer) || app.weechat_hotlist.contains(&buffer.id)
}

fn read_tail(app: &mut WeeChatApp, id: &str, now: Instant, frame: u64) -> bool {
    let Some(buffer) = chat(app, id) else { return false };
    let Some(last) = tail_index(buffer, true) else { return false };
    let needs_clear = has_unread_evidence(app, buffer);
    if needs_clear && crate::fork::matrix::upgrades::is_displayed_source(app, id) {
        remember_archive_boundary(app, id);
    }
    if let Some(wire) = app.fork.read_state.wire_tail.get_mut(id) {
        wire.seen = true;
        wire.needs_clear |= needs_clear;
    }
    advance(app, id, last);
    if tail_is_read(app, id) {
        schedule_sync(app, id, now, frame);
    }
    update_local(app, id)
}

fn read_predecessors(app: &mut WeeChatApp, id: &str, now: Instant, frame: u64) -> bool {
    // The composed timeline is one chat, but each physical buffer owns its read
    // position, writer target and pending command.
    let sources = crate::fork::matrix::upgrades::predecessors(app, id)
        .filter(|source| chat(app, source).is_some_and(|buffer| has_unread_evidence(app, buffer)))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut changed = false;
    for source in sources {
        if app.fork.read_state.wire_tail.contains_key(&source) {
            changed |= read_tail(app, &source, now, frame);
        } else {
            fetch_archive_tail(app, &source);
        }
    }
    changed
}

fn fetch_archive_tail(app: &mut WeeChatApp, id: &str) {
    let Some(visit) = &app.fork.read_state.visit else { return };
    let Some(target) = app.fork.matrix.relay_target(id) else { return };
    if visit.archive_fetches.get(id).is_some_and(|requested| requested.ptr_eq(&target))
        || app.fork.history.retaining(id)
    {
        return;
    }
    let Some((conn, raw)) = id.split_once('/') else { return };
    let Some(session) = app.fork.matrix.input_session(conn) else { return };
    let Some((client, _)) = app.client_for_buffer(id) else { return };
    if client.is_connected() && client.matrix_input_session() == Some(session) {
        // Load the physical tail once per visit. The response can establish a
        // tail, and the next focused paint can earn its clear.
        client.fetch_lines(raw, crate::ui::app::INITIAL_LINES);
        app.fork.read_state.visit.as_mut().unwrap().archive_fetches.insert(id.to_owned(), target);
    }
}

fn update_local(app: &mut WeeChatApp, id: &str) -> bool {
    let Some(buffer) = chat(app, id) else { return false };
    let boundary = current_boundary(app, buffer);
    let last_read = boundary.checked_sub(1).map(|index| buffer.messages[index].id.clone());
    let tail_read = tail_is_read(app, id);
    let buffer = app.buffer_by_id_mut(id).unwrap();
    buffer.last_read_id = last_read;
    if !tail_read {
        return false;
    }
    let badge_changed = buffer.unread_count > 0 || buffer.activity != BufferActivity::None;
    buffer.activity = BufferActivity::None;
    buffer.unread_count = 0;
    let mentions = app.mentions.unseen;
    app.mentions_seen_in(id);
    if let Some(selected) = app.fork.read_state.selected_mentions.remove(id) {
        app.mentions.unseen = app.mentions.unseen.saturating_sub(selected.rows.len());
    }
    badge_changed || mentions != app.mentions.unseen
}


pub fn tail_is_read(app: &WeeChatApp, id: &str) -> bool {
    let Some(buffer) = chat(app, id) else { return true };
    let Some(last) = tail_index(buffer, true) else { return false };
    let (position, covers_wire) = relay_read(app, buffer).unwrap_or_default();
    let wire_read = app.fork.read_state.wire_tail.get(id)
        .is_none_or(|wire| wire.seen || covers_wire);
    wire_read && (position == Some(last)
        || app.fork.session.read_markers.get(marker_key(&app.fork.matrix, buffer).as_ref()).is_some_and(|marker| {
            marker.exact_position(&app.fork.matrix, buffer) == Some(last)
        }))
}

fn follow_visit<'a>(app: &'a WeeChatApp, id: &str) -> Option<&'a Visit> {
    app.fork.read_state.visit.as_ref().filter(|visit| {
        app.follow_weechat && !visit.followed
            && app.selected_buffer_id.as_deref() == Some(id)
            && chat(app, id).is_some_and(|buffer| visit.matches(&app.fork.matrix, buffer))
    })
}

fn sent_read<'a>(app: &'a WeeChatApp, id: &str, session: u64) -> Option<&'a SentRead> {
    let sent = app.fork.read_state.sent_reads.get(id)?;
    let target = app.fork.matrix.relay_target(id);
    (sent.session == session && match (&sent.matrix_target, target) {
        (Some(sent), Some(current)) => sent.ptr_eq(&current),
        (None, None) => true,
        _ => false,
    }).then_some(sent)
}

fn should_clear(app: &WeeChatApp, buffer: &Buffer, tail: &WireTail, session: u64, slot: i64) -> bool {
    app.sync_read_weechat && tail.needs_clear
        && sent_read(app, &buffer.id, session).is_none_or(|sent| slot > sent.slot)
        && !relay_read(app, buffer).is_some_and(|(_, covers_wire)| covers_wire)
}

fn schedule_sync(app: &mut WeeChatApp, id: &str, now: Instant, frame: u64) {
    let Some(buffer) = chat(app, id) else { return };
    let Some((conn, _)) = id.split_once('/') else { return };
    let Some(session) = app.fork.matrix.input_session(conn) else { return };
    let Some(wire) = app.fork.read_state.wire_tail.get(id) else { return };
    let Some(slot) = wire.line.parse::<i64>().ok() else { return };
    let visit = follow_visit(app, id).map(|visit| Arc::downgrade(&visit.token));
    let clear = should_clear(app, buffer, wire, session, slot);
    if !clear && visit.is_none() {
        return;
    }
    let Some(last) = tail_index(buffer, true) else { return };
    if wire.pending.as_ref().is_some_and(|pending| {
        pending.session == session && pending.tail.exact_position(&app.fork.matrix, buffer) == Some(last)
    }) {
        // A fresh visit can join the already earned read only after its own paint.
        if visit.is_some() {
            app.fork.read_state.wire_tail.get_mut(id).unwrap().pending.as_mut().unwrap().visit = visit;
        }
        return;
    }
    let due = if clear {
        sent_read(app, id, session).map_or(now, |sent| sent.at + SYNC_INTERVAL).max(now + SYNC_SETTLE)
    } else {
        now + SYNC_SETTLE
    };
    let target = app.fork.matrix.relay_target(id).unwrap_or_else(|| Arc::downgrade(&wire.received));
    let tail = SavedReadMarker::from_line(&app.fork.matrix, buffer, last);
    app.fork.read_state.wire_tail.get_mut(id).unwrap().pending = Some(EarnedRead {
        due, session, frame, target, tail, visit,
    });
}

pub fn sync_tick(app: &mut WeeChatApp, ctx: &egui::Context, now: Instant) {
    if ctx.will_discard() {
        return;
    }
    let mut due = Vec::new();
    for (id, tail) in &mut app.fork.read_state.wire_tail {
        if let Some(earned) = &tail.pending {
            if earned.due > now {
                ctx.request_repaint_after(earned.due - now);
            } else {
                due.push((id.clone(), tail.pending.take().unwrap()));
            }
        }
    }
    let frame = ctx.cumulative_frame_nr();
    let focused = frame_focused(ctx) && app.fork.read_state.unfocused_frame != Some(frame);
    for (id, earned) in due {
        if earned.frame == frame && !focused {
            continue;
        }
        let Some(buffer) = chat(app, &id) else { continue };
        let Some((conn, raw)) = id.split_once('/') else { continue };
        let Some(raw_id) = raw.parse().ok() else { continue };
        let Some(wire) = app.fork.read_state.wire_tail.get(&id) else { continue };
        let Some(slot) = wire.line.parse::<i64>().ok() else { continue };
        let Some((client, _)) = app.client_for_buffer(&id) else { continue };
        let matrix_target = app.fork.matrix.relay_target(&id);
        let target = matrix_target.clone().unwrap_or_else(|| Arc::downgrade(&wire.received));
        // Check the earned tail and session again before queuing either command.
        // Focus loss in a later frame leaves the earlier paint valid.
        if !target.ptr_eq(&earned.target)
            || app.fork.matrix.input_session(conn) != Some(earned.session)
            || client.matrix_input_session() != Some(earned.session)
            || !tail_is_read(app, &id)
            || earned.tail.exact_position(&app.fork.matrix, buffer) != tail_index(buffer, true)
        {
            continue;
        }
        let clear = should_clear(app, buffer, wire, earned.session, slot);
        let follow = follow_visit(app, &id).filter(|visit| {
            earned.visit.as_ref().is_some_and(|token| token.ptr_eq(&Arc::downgrade(&visit.token)))
        });
        let follow = follow.and_then(|_| buffer.full_name.split_once('/').map(|(_, name)| name))
            .filter(|name| !name.is_empty()).map(|name| format!("/buffer {name}"));
        let (mut batch, _) = match (clear, &follow) {
            (true, _) => RelayBatch::input(earned.session, raw_id, target, "/buffer set hotlist -1".into()),
            (false, Some(command)) => RelayBatch::input(earned.session, raw_id, target, command.clone()),
            (false, None) => continue,
        };
        if clear {
            batch.commands.extend(follow.iter().cloned());
        }
        if client.queue_matrix_input(batch) {
            if follow.is_some() {
                app.fork.read_state.visit.as_mut().unwrap().followed = true;
            }
            if clear {
                app.fork.read_state.wire_tail.get_mut(&id).unwrap().needs_clear = false;
                app.fork.read_state.sent_reads.insert(id, SentRead {
                    session: earned.session, slot, at: now, matrix_target,
                });
            }
        }
    }
}

pub fn save_snapshot_read(buffer: &Buffer, tracked: bool) -> Option<Option<String>> {
    tracked.then(|| buffer.last_read_id.clone())
}

pub fn restore_snapshot_read(buffer: &mut Buffer, previous: Option<Option<String>>) {
    if let Some(previous) = previous {
        buffer.last_read_id = previous;
    }
}

pub fn save_selection_activity(buffer: &Buffer, clear: bool) -> Option<(BufferActivity, u32)> {
    (!clear).then_some((buffer.activity, buffer.unread_count))
}

pub fn restore_selection_activity(buffer: &mut Buffer, activity: Option<(BufferActivity, u32)>) {
    if let Some((activity, unread)) = activity {
        buffer.activity = activity;
        buffer.unread_count = unread;
    }
}

pub fn clear_on_select(app: &mut WeeChatApp, id: &str) -> bool {
    if id == crate::ui::mentions::MENTIONS_ID {
        // The upstream panel reset clears its own aggregate on selection.
        // Matrix rows in the open chat still need paint or a reported position.
        app.mentions.unseen = app.fork.read_state.selected_mentions.values()
            .map(|mentions| mentions.rows.len()).sum();
    }
    !tracked(app, id)
}
