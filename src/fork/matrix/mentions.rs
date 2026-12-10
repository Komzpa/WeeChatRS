use std::{
    any::TypeId,
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
    sync::{Arc, Weak},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use egui::{
    text::{CCursor, CCursorRange, CharIndex},
    util::undoer::Undoer,
    TextBuffer,
};

use super::{
    identity::RosterIndex,
    keys::{ConnId, RoomKey},
    meta::{BufferMeta, MatrixStore},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub name: String,
    pub user_id: Option<String>,
    pub label: String,
}

impl Candidate {
    pub fn key(&self) -> &str {
        self.user_id.as_deref().unwrap_or(&self.name)
    }

    pub fn irc(nick: &str) -> Self {
        Self {
            name: nick.into(),
            user_id: None,
            label: format!("@{nick}"),
        }
    }
}

#[cfg(test)]
thread_local! {
    static PICKER_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(test)]
pub(crate) fn take_picker_work() -> (usize, usize) {
    PICKER_WORK.take()
}

pub fn candidates(room: &BufferMeta) -> Vec<Candidate> {
    #[cfg(test)]
    PICKER_WORK.update(|(rosters, matches)| (rosters + 1, matches));
    let mut names = BTreeMap::new();
    for member in &room.members {
        if member.membership == "join" {
            names.insert(member.user_id.as_str(), member.display_name.as_str());
        }
    }
    for candidate in &room.mentions {
        let suffix = format!(" ({})", candidate.user_id);
        let nick = candidate
            .display_name
            .strip_suffix(&suffix)
            .unwrap_or(&candidate.display_name);
        names.entry(&candidate.user_id).or_insert(nick);
    }
    let mut counts = HashMap::new();
    for &name in names.values() {
        *counts.entry(name.to_lowercase()).or_insert(0) += 1;
    }
    names
        .into_iter()
        .map(|(id, name)| {
            let name = if name.is_empty() || name.chars().any(char::is_control) {
                id
            } else {
                name
            };
            let label = if name == id {
                id.into()
            } else if counts.get(&name.to_lowercase()).copied().unwrap_or(0) > 1 {
                format!("@{name} ({id})")
            } else {
                format!("@{name}")
            };
            Candidate {
                name: name.into(),
                user_id: Some(id.into()),
                label,
            }
        })
        .collect()
}

/// One Matrix roster and one query result per editor. The roster allocation
/// changes whenever the members or mention local variables change.
#[derive(Default)]
pub(crate) struct PickerMatches {
    roster: Weak<RosterIndex>,
    candidates: Vec<Candidate>,
    result: Option<(String, Arc<[Candidate]>)>,
}

impl PickerMatches {
    pub(crate) fn get(&mut self, room: &BufferMeta, query: &str) -> Arc<[Candidate]> {
        let roster = Arc::downgrade(&room.identity);
        if !self.roster.ptr_eq(&roster) {
            self.roster = roster;
            self.candidates = candidates(room);
            self.result = None;
        }
        if let Some((saved, matches)) = &self.result {
            if saved == query {
                return Arc::clone(matches);
            }
        }
        let matches: Arc<[Candidate]> = matching_mentions(&self.candidates, query).into();
        self.result = Some((query.into(), Arc::clone(&matches)));
        matches
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query<'a> {
    pub before_cursor: Range<usize>,
    pub value: &'a str,
}

pub fn mention_query(text: &str, cursor_char: usize) -> Option<Query<'_>> {
    if text.starts_with('/') {
        return None;
    }
    let cursor = byte_index(text, cursor_char);
    let before = &text[..cursor];
    let start = before.char_indices().rev().find_map(|(offset, ch)| {
        (ch == '@'
            && before[..offset]
                .chars()
                .next_back()
                .is_none_or(|ch| ch.is_whitespace() || matches!(ch, '(' | '[' | '{' | '"' | '\'')))
        .then_some(offset)
    })?;
    let value = &before[start + 1..];
    if value.starts_with(char::is_whitespace)
        || value.contains('@')
        || value.chars().any(char::is_control)
        || value.chars().count() > 80
    {
        return None;
    }
    Some(Query {
        before_cursor: start..cursor,
        value,
    })
}

pub fn matching_mentions(candidates: &[Candidate], query: &str) -> Vec<Candidate> {
    #[cfg(test)]
    PICKER_WORK.update(|(rosters, matches)| (rosters, matches + 1));
    const MAX: usize = 8;
    let query = query.to_lowercase();
    let mut matches: Vec<_> = candidates
        .iter()
        .filter_map(|candidate| {
            let name = candidate.name.to_lowercase();
            let id = candidate
                .user_id
                .as_deref()
                .unwrap_or_default()
                .to_lowercase();
            (name.contains(&query)
                || id.contains(&query)
                || candidate.label.to_lowercase().contains(&query))
            .then(|| {
                (
                    (
                        !name.starts_with(&query),
                        !id.trim_start_matches('@').starts_with(&query),
                        name,
                        id,
                    ),
                    candidate,
                )
            })
        })
        .collect();
    matches.sort_by(|a, b| a.0.cmp(&b.0));

    if query.is_empty()
        && matches
            .iter()
            .any(|(_, candidate)| candidate.user_id.is_some())
    {
        // Pick one per homeserver in each pass through the alphabetized list.
        let mut counts = HashMap::new();
        let mut diverse: Vec<_> = matches
            .into_iter()
            .map(|(_, candidate)| {
                let server = candidate
                    .user_id
                    .as_deref()
                    .and_then(|id| id.split_once(':'))
                    .map(|(_, server)| server);
                let round = counts.entry(server).or_insert(0);
                *round += 1;
                (*round, candidate)
            })
            .collect();
        diverse.sort_by_key(|(round, _)| *round);
        return diverse
            .into_iter()
            .take(MAX)
            .map(|(_, candidate)| candidate.clone())
            .collect();
    }
    matches
        .into_iter()
        .take(MAX)
        .map(|(_, candidate)| candidate.clone())
        .collect()
}

#[derive(Clone, PartialEq, Eq)]
pub struct Scope {
    buffer_id: String,
    room: RoomKey,
}

pub fn scope(store: &MatrixStore, buffer_id: Option<&str>) -> Option<Scope> {
    let buffer_id = buffer_id?;
    let meta = store.buffer(buffer_id)?;
    if meta.is_thread() {
        return None;
    }
    let (conn, _) = buffer_id.split_once('/')?;
    Some(Scope {
        buffer_id: buffer_id.into(),
        room: meta.room_key(&ConnId::from(conn))?,
    })
}

#[derive(Default)]
pub struct Draft {
    scope: Option<Scope>,
    text: String,
    accepted: Vec<Accepted>,
    undo: Undoer<Snapshot>,
}

#[derive(Clone)]
struct Snapshot {
    text: String,
    accepted: Vec<Accepted>,
    cursor: CCursorRange,
}

impl PartialEq for Snapshot {
    fn eq(&self, other: &Self) -> bool {
        // Moving the cursor (including to reopen the context menu) is not a draft edit.
        self.text == other.text && self.accepted == other.accepted
    }
}

#[derive(Clone, PartialEq)]
struct Accepted {
    range: Range<usize>,
    label: String,
    user_id: String,
}

impl Draft {
    pub fn check_source(&mut self, text: &str, scope: Option<Scope>) {
        if self.scope.as_ref().map(|scope| &scope.room) != scope.as_ref().map(|scope| &scope.room)
            || (scope.is_some() && self.text != text)
        {
            self.reset();
            if scope.is_some() {
                text.clone_into(&mut self.text);
            }
        }
        self.scope = scope;
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn close(&mut self, matches: impl Fn(&str) -> bool) {
        if self
            .scope
            .as_ref()
            .is_some_and(|scope| matches(&scope.buffer_id))
        {
            self.reset();
        }
    }

    fn snapshot(&self, text: &str, cursor: CCursorRange) -> Snapshot {
        Snapshot {
            text: text.into(),
            accepted: self.accepted.clone(),
            cursor,
        }
    }

    pub fn feed_undo(&mut self, time: f64, text: &str, cursor: CCursorRange) {
        if self.scope.is_some() {
            self.undo.feed_state(time, &self.snapshot(text, cursor));
        }
    }

    pub fn restore(
        &mut self,
        text: &mut String,
        cursor: CCursorRange,
        redo: bool,
    ) -> Option<CCursorRange> {
        let current = self.snapshot(text, cursor);
        let saved = if redo {
            self.undo.redo(&current)
        } else {
            self.undo.undo(&current)
        }?;
        text.clone_from(&saved.text);
        self.accepted.clone_from(&saved.accepted);
        self.text.clone_from(text);
        Some(saved.cursor)
    }

    fn replace(&mut self, range: Range<usize>, added: usize) {
        self.accepted.retain_mut(|mention| {
            if mention.range.end <= range.start {
                true
            } else if mention.range.start >= range.end {
                let removed = range.end - range.start;
                mention.range.start = mention.range.start - removed + added;
                mention.range.end = mention.range.end - removed + added;
                true
            } else {
                false
            }
        });
    }

    fn save_text(&mut self, text: &str) {
        if self.scope.is_none() {
            self.text.clear();
        } else {
            text.clone_into(&mut self.text);
        }
    }

    pub fn accept(
        &mut self,
        text: &mut String,
        scope: Option<Scope>,
        range: Range<usize>,
        candidate: &Candidate,
    ) -> usize {
        self.check_source(text, scope);
        let label = candidate
            .user_id
            .as_deref()
            .filter(|id| {
                self.accepted
                    .iter()
                    .any(|mention| mention.label == candidate.label && mention.user_id != *id)
            })
            .unwrap_or(&candidate.label);
        let trailing_space = text[range.end..].is_empty();
        let replacement = if trailing_space {
            format!("{label} ")
        } else {
            label.to_owned()
        };
        if self.scope.is_some() {
            let cursor = CCursorRange::one(CCursor::new(text[..range.end].chars().count()));
            self.undo.add_undo(&self.snapshot(text, cursor));
        }
        self.replace(range.clone(), replacement.len());
        let end = range.start + label.len();
        text.replace_range(range.clone(), &replacement);
        if let Some(id) = candidate.user_id.as_ref().filter(|_| self.scope.is_some()) {
            self.accepted.push(Accepted {
                range: range.start..end,
                label: label.into(),
                user_id: id.clone(),
            });
        }
        self.save_text(text);
        let cursor = text[..end + usize::from(trailing_space)].chars().count();
        if self.scope.is_some() {
            let selection = CCursorRange::one(CCursor::new(cursor));
            self.undo.add_undo(&self.snapshot(text, selection));
        }
        cursor
    }

    /// The reply path can bypass this encoder entirely. Validation leaves the draft intact.
    pub fn command(&self, text: &str, scope: Scope, roster: &BufferMeta) -> Option<String> {
        if self.scope.as_ref() != Some(&scope) || self.text != text {
            return None;
        }
        self.payload(text, roster)
            .map(|value| format!("/matrix-send {}", URL_SAFE_NO_PAD.encode(value.to_string())))
    }

    fn payload(&self, body: &str, roster: &BufferMeta) -> Option<serde_json::Value> {
        let mut labels = HashSet::new();
        let mut ids = HashSet::new();
        let mut mentions = Vec::new();
        let mut user_ids = Vec::new();
        for mention in &self.accepted {
            if !roster.has_mention_member(&mention.user_id)
                || !complete(body, &mention.range)
                || !labels.insert(&mention.label)
            {
                continue;
            }
            // The relay command matches labels across the entire body. A pasted
            // or manually typed copy must not turn into an accepted mention.
            if !body.match_indices(&mention.label).all(|(start, label)| {
                let range = start..start + label.len();
                !complete(body, &range)
                    || self
                        .accepted
                        .iter()
                        .any(|other| other.range == range && other.user_id == mention.user_id)
            }) {
                continue;
            }
            mentions
                .push(serde_json::json!({ "label": mention.label, "user_id": mention.user_id }));
            if ids.insert(&mention.user_id) {
                user_ids.push(&mention.user_id);
            }
        }
        (!mentions.is_empty()).then(
            || serde_json::json!({ "body": body, "mentions": mentions, "user_ids": user_ids }),
        )
    }
}

fn complete(body: &str, range: &Range<usize>) -> bool {
    let continues = |ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '-' | ':' | '.');
    body[..range.start]
        .chars()
        .next_back()
        .is_none_or(|ch| ch != '@' && !continues(ch))
        && body[range.end..]
            .chars()
            .next()
            .is_none_or(|ch| !continues(ch))
}

pub fn byte_index(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map_or(text.len(), |(offset, _)| offset)
}

/// Observe the exact edit ranges emitted by TextEdit, including selection
/// replacement, IME and paste. Unobserved programmatic changes clear the draft.
pub struct DraftText<'a> {
    text: &'a mut String,
    draft: &'a mut Draft,
}

impl<'a> DraftText<'a> {
    pub fn new(text: &'a mut String, draft: &'a mut Draft, scope: Option<Scope>) -> Self {
        draft.check_source(text, scope);
        Self { text, draft }
    }
}

impl TextBuffer for DraftText<'_> {
    fn is_mutable(&self) -> bool {
        true
    }
    fn as_str(&self) -> &str {
        self.text.as_str()
    }
    fn insert_text(&mut self, text: &str, at: CharIndex) -> usize {
        if !text.is_empty() && !self.draft.accepted.is_empty() {
            let offset = byte_index(self.text, at.0);
            self.draft.replace(offset..offset, text.len());
        }
        let count = self.text.insert_text(text, at);
        self.draft.save_text(self.text);
        count
    }
    fn delete_char_range(&mut self, range: Range<CharIndex>) {
        if !range.is_empty() && !self.draft.accepted.is_empty() {
            self.draft.replace(
                byte_index(self.text, range.start.0)..byte_index(self.text, range.end.0),
                0,
            );
        }
        self.text.delete_char_range(range);
        self.draft.save_text(self.text);
    }
    fn type_id(&self) -> TypeId {
        TypeId::of::<DraftText<'static>>()
    }
}
