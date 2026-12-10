use std::collections::{HashMap, HashSet};

use crate::{
    relay::models::{Buffer, BufferActivity},
    ui::app::WeeChatApp,
};

use super::{keys::RoomKey, meta::BufferMeta};

mod aliases;
pub use aliases::alias_label;
pub(super) use aliases::AliasCache;
#[cfg(test)]
pub(crate) use aliases::take_alias_rows_checked;

mod archive;
mod unread;
#[cfg(test)]
pub(crate) use unread::take_unread_rows_checked;
pub use unread::inherited_unread;
pub use archive::{
    chat_start, finish_frame, is_displayed_source, jump_unread, observe_successor,
    show_archive, show_line, Archive,
};
pub(crate) use archive::predecessors;

pub fn has_activity(buffer: &Buffer) -> bool {
    buffer.activity != BufferActivity::None || buffer.unread_count > 0
}

#[derive(Default)]
pub(super) struct UpgradeGraph {
    current: HashMap<String, String>,
    archived: HashMap<String, Vec<String>>,
    unread: unread::Cache,
}

impl UpgradeGraph {
    pub(super) fn build<'a>(
        rooms: impl Iterator<Item = (RoomKey, &'a str, &'a BufferMeta)>,
    ) -> Self {
        let mut listed = HashMap::new();
        for (key, id, meta) in rooms {
            // Duplicate room identities cannot tell us which physical buffer to use.
            listed
                .entry(key)
                .and_modify(|entry| *entry = None)
                .or_insert(Some((id, meta)));
        }
        let lookup = |key: &RoomKey, room_id: &str| {
            listed
                .get(&RoomKey {
                    room_id: room_id.into(),
                    ..key.clone()
                })
                .copied()
                .flatten()
        };
        let mut inferred = HashMap::new();
        for (key, room) in &listed {
            let Some((id, meta)) = room else { continue };
            let Some(old_room) = meta.predecessor_room_id.as_deref() else {
                continue;
            };
            if let Some((old, _)) = lookup(key, old_room).filter(|(old, _)| old != id) {
                inferred
                    .entry(old)
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(*id));
            }
        }
        let mut edges = HashMap::new();
        for (key, room) in &listed {
            let Some((id, meta)) = room else { continue };
            let next = match meta
                .replacement_room_id
                .as_deref()
                .filter(|room| *room != key.room_id)
            {
                Some(room) => lookup(key, room).map(|(next, _)| next),
                None => inferred.get(id).copied().flatten(),
            };
            if let Some(next) = next {
                edges.insert(*id, next);
            }
        }

        let mut resolved: HashMap<&str, Option<(&str, usize)>> = HashMap::new();
        for &start in edges.keys() {
            if resolved.contains_key(start) {
                continue;
            }
            let mut seen = HashSet::new();
            let mut path = Vec::new();
            let mut id = start;
            let mut current = loop {
                if let Some(&known) = resolved.get(id) {
                    break known;
                }
                let Some(&next) = edges.get(id) else {
                    break Some((id, 0));
                };
                if !seen.insert(id) {
                    // Leave every room in an inconsistent chain reachable.
                    break None;
                }
                path.push(id);
                id = next;
            };
            for old in path.into_iter().rev() {
                current = current.map(|(id, distance)| (id, distance + 1));
                resolved.insert(old, current);
            }
        }

        let mut graph = Self::default();
        let mut archived: HashMap<&str, Vec<(usize, &str)>> = HashMap::new();
        for (old, current) in resolved {
            if let Some((current, distance)) = current {
                graph.current.insert(old.into(), current.into());
                archived.entry(current).or_default().push((distance, old));
            }
        }
        for (current, mut predecessors) in archived {
            predecessors.sort_unstable();
            graph.archived.insert(
                current.into(),
                predecessors.into_iter().map(|(_, id)| id.into()).collect(),
            );
        }
        graph
    }

    pub(super) fn current(&self, id: &str) -> Option<&str> {
        self.current.get(id).map(String::as_str)
    }

    pub(super) fn archived(&self, id: &str) -> impl Iterator<Item = &str> {
        self.archived
            .get(id)
            .into_iter()
            .flatten()
            .map(String::as_str)
    }
}

pub fn usable_target<'a>(app: &'a WeeChatApp, id: &str) -> Option<&'a str> {
    let target = app.fork.matrix.upgrade_target(id)?;
    app.buffer_by_id(target)
        .filter(|buffer| !buffer.hidden || app.show_hidden_buffers)
        .map(|buffer| buffer.id.as_str())
}

fn thread_draft(app: &WeeChatApp, room: &RoomKey) -> bool {
    app.fork.thread.as_ref().is_some_and(|thread| {
        thread.key().room_key() == *room && (!thread.draft.is_empty() || thread.is_sending())
    }) || app
        .fork
        .thread_drafts
        .keys()
        .any(|key| key.room_key() == *room)
}

fn follow_blocked(app: &WeeChatApp, room: &RoomKey) -> bool {
    !app.input_text.is_empty()
        || app.fork.reply.is_some()
        || app.pending_paste.is_some()
        || app.paste_queue.is_some()
        || app.paste_share_upload.is_some()
        || app.file_share_uploading
        || app.fork.attachments.in_progress()
        || app.completion.is_some()
        || thread_draft(app, room)
}

pub fn navigation_target<'a>(app: &'a WeeChatApp, id: &str) -> Option<&'a str> {
    let target = usable_target(app, id)?;
    let room = app.fork.matrix.room_identity(id)?;
    let drafts = &app.fork.upgrade_drafts;
    if drafts.rooms.contains_key(&room)
        || thread_draft(app, &room)
        || (app.selected_buffer_id.as_deref() == Some(id)
            && (drafts.stay.as_ref() == Some(&room) || follow_blocked(app, &room)))
    {
        return None;
    }
    Some(target)
}

pub fn follow_selected(app: &mut WeeChatApp) {
    let Some(id) = app.selected_buffer_id.as_deref() else {
        return;
    };
    let Some(target) = usable_target(app, id).map(str::to_owned) else {
        return;
    };
    let Some(room) = app.fork.matrix.room_identity(id) else {
        return;
    };
    if follow_blocked(app, &room) {
        app.fork.upgrade_drafts.stay = Some(room);
    } else if app.fork.upgrade_drafts.stay.as_ref() != Some(&room) {
        app.select_buffer_automatically(target);
    }
}

pub fn is_replaced(app: &WeeChatApp, id: &str) -> bool {
    app.fork.matrix.upgrade_target(id).is_some()
        || app.fork.matrix.buffer(id).is_some_and(|meta| {
            !meta.is_thread()
                && meta
                    .replacement_room_id
                    .as_deref()
                    .is_some_and(|replacement| {
                        meta.room_id
                            .as_deref()
                            .is_some_and(|room| room != replacement)
                    })
        })
}

pub fn banner(app: &mut WeeChatApp, ui: &mut egui::Ui) {
    let Some(id) = app
        .selected_buffer_id
        .as_deref()
        .filter(|id| is_replaced(app, id))
    else {
        return;
    };
    let target = usable_target(app, id).map(str::to_owned);
    ui.horizontal_wrapped(|ui| {
        ui.label("This Matrix room was upgraded.");
        if let Some(target) = target {
            if ui.button("Open the new room").clicked() {
                app.select_buffer(target);
            }
        }
    });
}

#[derive(Default)]
pub struct RoomDrafts {
    owner: Option<RoomKey>,
    stay: Option<RoomKey>,
    rooms: HashMap<RoomKey, RoomDraft>,
    other_input: String,
}

#[derive(Default)]
struct RoomDraft {
    text: String,
    reply: Option<super::replies::ReplyTarget>,
    mentions: super::mentions::Draft,
    submission: Option<crate::fork::ui::composer::RoomSubmission>,
}

pub(crate) fn clear_sent_draft(app: &mut WeeChatApp, room: &RoomKey, text: &str) {
    let drafts = &mut app.fork.upgrade_drafts;
    if drafts.owner.as_ref() == Some(room) {
        if app.input_text == text {
            app.input_text.clear();
            app.fork.mention_draft.reset();
            app.completion = None;
            app.history_index = None;
        }
    } else if let Some(draft) = drafts.rooms.get_mut(room).filter(|draft| draft.text == text) {
        draft.text.clear();
        draft.mentions.reset();
        if draft.reply.is_none() {
            drafts.rooms.remove(room);
        }
    }
}

/// Upstream has one room editor. Keep its draft with the Matrix room while
/// retaining the existing shared editor behavior between non-Matrix buffers.
pub fn selected(app: &mut WeeChatApp, id: &str) {
    let room = app.fork.matrix.room_identity(id);
    let drafts = &mut app.fork.upgrade_drafts;
    if drafts.owner == room {
        return;
    }
    let text = std::mem::take(&mut app.input_text);
    let reply = app.fork.reply.take();
    let mentions = std::mem::take(&mut app.fork.mention_draft);
    if let Some(owner) = drafts.owner.take() {
        let submission = crate::fork::ui::composer::park_room_submission(app, &owner);
        if !text.is_empty() || reply.is_some() || submission.is_some() {
            app.fork.upgrade_drafts.rooms.insert(owner, RoomDraft { text, reply, mentions, submission });
        }
    } else {
        drafts.other_input = text;
    }
    let drafts = &mut app.fork.upgrade_drafts;
    let mut submission = None;
    if let Some(room) = &room {
        let draft = drafts.rooms.remove(room).unwrap_or_default();
        submission = draft.submission;
        app.input_text = draft.text;
        app.fork.reply = draft.reply;
        app.fork.mention_draft = draft.mentions;
        app.fork.mention_draft.check_source(
            &app.input_text,
            super::mentions::scope(&app.fork.matrix, Some(id)),
        );
    } else {
        app.input_text = std::mem::take(&mut drafts.other_input);
    }
    drafts.owner = room;
    drafts.stay = None;
    app.completion = None;
    app.history_index = None;
    if let Some(submission) = submission {
        crate::fork::ui::composer::restore_room_submission(app, submission);
    }
}
