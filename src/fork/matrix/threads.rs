use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Weak},
};

use crate::relay::{
    backend::BackendClient,
    models::{Buffer, Line},
};
use crate::ui::app::{WeeChatApp, INITIAL_LINES};

use super::{
    keys::ThreadKey,
    meta::LineMeta,
    send::{self, Body},
};

#[derive(Default)]
pub struct Transcript {
    pub lines: Arc<VecDeque<Line>>,
    metadata: HashMap<String, LineMeta>,
    pub revision: Option<u64>,
}

impl Transcript {
    pub fn line_meta(&self, line: &Line) -> Option<&LineMeta> {
        self.metadata.get(&line.id)
    }
}

pub struct SavedDraft {
    text: String,
    pending: Option<send::Pending>,
    error: Option<String>,
}

pub struct OpenThread {
    key: ThreadKey,
    pub room_name: String,
    pub draft: String,
    pub composer_id: Option<egui::Id>,
    pub transcript: Transcript,
    requested: Option<String>,
    pub jump: Option<String>,
    pub error: Option<String>,
    pending: Option<send::Pending>,
}

impl OpenThread {
    pub fn new(key: ThreadKey, room_name: String) -> Self {
        Self {
            key,
            room_name,
            draft: String::new(),
            composer_id: None,
            transcript: Transcript::default(),
            requested: None,
            jump: None,
            error: None,
            pending: None,
        }
    }

    pub fn key(&self) -> &ThreadKey {
        &self.key
    }

    pub fn reset_request(&mut self) {
        self.requested = None;
    }

    pub fn forget_request(&mut self, id: &str) {
        if self.requested.as_deref() == Some(id) {
            self.requested = None;
        }
    }

    pub fn refresh(&mut self, app: &mut WeeChatApp) {
        let Some(buffer) = resolve(app, &self.key) else {
            self.requested = None;
            return;
        };
        let id = buffer.id.clone();
        let revision = app.fork.matrix.line_revision(&id);
        if (app.fork.matrix.has_snapshot(&id) || !buffer.messages.is_empty())
            && (!Arc::ptr_eq(&self.transcript.lines, &buffer.messages)
                || self.transcript.revision != revision)
        {
            self.transcript = Transcript {
                lines: buffer.messages.clone(),
                revision,
                metadata: buffer
                    .messages
                    .iter()
                    .filter_map(|line| {
                        let meta = app.fork.matrix.line(&id, &line.id)?;
                        Some((line.id.clone(), meta.clone()))
                    })
                    .collect(),
            };
        }

        let need_lines = self.requested.as_deref() != Some(id.as_str());
        if let Some((client, raw_id)) = connected_client(app, &id) {
            if need_lines {
                client.fetch_lines(&raw_id, INITIAL_LINES);
                self.requested = Some(id.clone());
            }
        } else {
            self.requested = None;
        }
    }

    pub fn beside_parent(&self, app: &WeeChatApp) -> bool {
        app.selected_buffer_id
            .as_deref()
            .is_some_and(|id| app.fork.matrix.room_buffer(&self.key.room_key()) == Some(id))
    }

    pub fn availability(&self, app: &WeeChatApp) -> Result<(), &'static str> {
        let id = &resolve(app, &self.key)
            .ok_or("Waiting for the thread to return")?
            .id;
        send::available(app, &self.key.room_key(), id)
    }

    #[cfg(test)]
    pub fn available(&self, app: &WeeChatApp) -> bool {
        self.availability(app).is_ok()
    }

    pub fn is_sending(&self) -> bool {
        self.pending.as_ref().is_some_and(send::Pending::is_waiting)
    }

    pub fn send(&mut self, app: &WeeChatApp) -> bool {
        if self.is_sending() {
            return false;
        }
        let result = resolve(app, &self.key)
            .ok_or_else(|| send::UNAVAILABLE.to_owned())
            .and_then(|buffer| {
                send::dispatch(
                    app,
                    &self.key.room_key(),
                    &buffer.id,
                    Body::Thread,
                    &self.draft,
                )
            });
        match result {
            Ok(pending) => {
                self.error = None;
                self.pending = Some(pending);
            }
            Err(reason) => self.error = Some(reason),
        }
        self.poll_send()
    }

    /// Report whether the socket acknowledged a local thread send.
    pub fn poll_send(&mut self) -> bool {
        let Some(result) = self.pending.as_mut().and_then(send::Pending::poll) else {
            return false;
        };
        match result {
            Ok(()) => {
                let pending = self.pending.take().unwrap();
                self.error = None;
                if self.draft == pending.text {
                    self.draft.clear();
                }
                true
            }
            Err(reason) => {
                if self.is_sending() {
                    self.pending = None;
                }
                self.error = Some(reason);
                false
            }
        }
    }

    pub fn restore_draft(&mut self, saved: SavedDraft) {
        self.draft = saved.text;
        self.pending = saved.pending;
        self.error = saved.error;
        self.poll_send();
    }

    pub fn save_draft(self, app: &mut WeeChatApp) {
        if !self.draft.is_empty() || self.pending.is_some() {
            app.fork.thread_drafts.insert(
                self.key,
                SavedDraft {
                    text: self.draft,
                    pending: self.pending,
                    error: self.error,
                },
            );
        }
    }

    pub fn live_read_buffer<'a>(&self, app: &'a WeeChatApp) -> Option<&'a str> {
        if !self.beside_parent(app) {
            return None;
        }
        let buffer = resolve(app, &self.key)?;
        Arc::ptr_eq(&self.transcript.lines, &buffer.messages).then_some(buffer.id.as_str())
    }
}

fn connected_client<'a>(
    app: &'a WeeChatApp,
    buffer_id: &str,
) -> Option<(&'a dyn BackendClient, String)> {
    app.client_for_buffer(buffer_id)
        .filter(|(client, _)| client.is_connected())
}

pub fn resolve<'a>(app: &'a WeeChatApp, key: &ThreadKey) -> Option<&'a Buffer> {
    app.buffer_by_id(app.fork.matrix.thread_buffer(key)?)
}

pub fn visible(app: &WeeChatApp, buffer: &Buffer) -> bool {
    !app.fork
        .matrix
        .buffer(&buffer.id)
        .is_some_and(|meta| meta.is_thread())
}

/// The main composer belongs to an ordinary buffer. Relay fallback can
/// nominate a thread before a room or while the room is being recreated.
pub fn main_buffer_target(app: &WeeChatApp, id: String) -> Option<String> {
    let Some(buffer) = app.buffer_by_id(&id) else {
        return Some(id);
    };
    if visible(app, buffer) {
        return super::upgrades::navigation_target(app, &id).map(str::to_owned).or(Some(id));
    }
    app.fork
        .matrix
        .parent_room(&id)
        .map(|(id, _)| super::upgrades::navigation_target(app, id).unwrap_or(id).to_owned())
        .or_else(|| {
            app.buffers
                .iter()
                .find(|b| crate::fork::ui::sidebar::visible(app, b))
                .map(|b| b.id.clone())
        })
}

pub fn root_key(app: &WeeChatApp, buffer_id: &str, line_id: &str) -> Option<ThreadKey> {
    let store = &app.fork.matrix;
    let meta = store.buffer(buffer_id)?;
    if meta.is_thread() {
        return None;
    }
    let event = store.event_key(buffer_id, line_id)?;
    let room = meta.room_key(&event.conn)?;
    Some(ThreadKey {
        conn: room.conn,
        account: room.account,
        own_mxid: room.own_mxid,
        room_id: room.room_id,
        thread_root: event.event_id,
    })
}

#[derive(Default)]
pub struct ReplyCounts(HashMap<String, ReplyCount>);

struct ReplyCount {
    messages: Weak<VecDeque<Line>>,
    revision: Option<u64>,
    count: usize,
}

impl ReplyCounts {
    pub fn remove(&mut self, id: &str) {
        self.0.remove(id);
    }

    pub fn reset_connection(&mut self, conn: &str) {
        self.0
            .retain(|id, _| id.split_once('/').is_none_or(|(prefix, _)| prefix != conn));
    }
}

pub fn reply_count(app: &mut WeeChatApp, key: &ThreadKey, id: &str) -> Option<usize> {
    let buffer = app.buffer_by_id(id)?;
    let revision = app.fork.matrix.line_revision(id);
    let messages = Arc::downgrade(&buffer.messages);
    if let Some(entry) = app
        .fork
        .thread_counts
        .0
        .get(id)
        .filter(|entry| entry.revision == revision && entry.messages.ptr_eq(&messages))
    {
        return Some(entry.count);
    }
    let count = buffer
        .messages
        .iter()
        .filter(|line| line.displayed)
        .filter_map(|line| app.fork.matrix.line(id, &line.id)?.event_id.as_deref())
        .filter(|id| *id != key.thread_root)
        .collect::<std::collections::HashSet<_>>()
        .len();
    app.fork.thread_counts.0.insert(
        id.to_owned(),
        ReplyCount {
            messages,
            revision,
            count,
        },
    );
    Some(count)
}

/// Consecutive rows of a Matrix event share a sender heading. An untagged
/// row starts its own group even if its timestamp and prefix match.
pub fn group_lines<'a, 'm>(
    lines: impl IntoIterator<Item = &'a Line>,
    metadata: impl Fn(&Line) -> Option<&'m LineMeta>,
) -> Vec<Vec<&'a Line>> {
    let mut groups = Vec::<Vec<&Line>>::new();
    let mut previous_event = None;
    for line in lines {
        let event = metadata(line).and_then(|meta| meta.event_id.as_deref());
        match groups.last_mut() {
            Some(group) if event.is_some() && event == previous_event => group.push(line),
            _ => groups.push(vec![line]),
        }
        previous_event = event;
    }
    groups
}
