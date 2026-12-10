use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Weak},
};

use crate::relay::models::Line;

use super::meta::{BufferMeta, MatrixStore};

/// Identity data is read from the originating buffer (or its exact parent).
pub fn roster<'a>(store: &'a MatrixStore, buffer_id: &str) -> Option<&'a BufferMeta> {
    let buffer = store.buffer(buffer_id)?;
    buffer.room_id.as_ref()?;
    if buffer.is_thread() {
        return store.parent_room(buffer_id).map(|(_, parent)| parent);
    }
    Some(buffer)
}

pub struct Identity<'a> {
    pub user_id: &'a str,
    pub name: &'a str,
    pub qualifier: Option<&'a str>,
    pub disambiguator: Option<String>,
}

impl Identity<'_> {
    fn compact_label(&self) -> String {
        self.qualifier
            .map_or_else(|| self.name.into(), |part| format!("{} ·{part}", self.name))
    }

    pub fn label(&self) -> String {
        let mut label = self.compact_label();
        if let Some(suffix) = &self.disambiguator {
            label.push_str(suffix);
        }
        label
    }

    fn suffix(&self) -> String {
        let (localpart, server) = self.user_id[1..].split_once(':').unwrap();
        let mut result = String::from(" [");
        for ch in localpart.chars() {
            if ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                result.push(ch);
            } else {
                result.extend(ch.escape_unicode());
            }
        }
        result.push('@');
        result.push_str(server);
        result.push(']');
        result
    }
}

fn decorated(nick: &str) -> Option<(&str, &str)> {
    let (name, id) = nick.strip_suffix(')')?.rsplit_once(" (")?;
    (id.starts_with('@') && id.contains(':')).then_some((name, id))
}

fn bridge(name: &str) -> Option<(&str, &str)> {
    let (network, nick) = name.strip_prefix("irc_")?.split_once(".chat_")?;
    (!network.is_empty() && !nick.is_empty() && !name.chars().any(char::is_whitespace))
        .then_some((nick, network))
}

fn parts<'a>(id: &'a str, name: &'a str) -> (&'a str, Option<&'a str>) {
    let localpart = id
        .strip_prefix('@')
        .and_then(|id| id.split_once(':'))
        .map(|pair| pair.0);
    let name = decorated(name)
        .filter(|(_, embedded)| *embedded == id)
        .map_or(name, |(name, _)| name);
    if let Some((nick, network)) = bridge(name).or_else(|| localpart.and_then(bridge)) {
        (nick, Some(network))
    } else if name.is_empty() {
        (id, None)
    } else {
        (name, None)
    }
}

fn server(id: &str) -> &str {
    id.split_once(':').map_or(id, |(_, server)| server)
}

fn short_server(id: &str) -> &str {
    let host = server(id);
    if host.starts_with('[') {
        return host;
    }
    let host = host.split(':').next().unwrap_or(host);
    host.rsplit('.').nth(1).unwrap_or(host)
}

/// Keep names intact for display (including emoji joiners), but disregard
/// invisible formatting and bidi controls when deciding whether labels clash.
fn comparison_label(label: &str) -> String {
    label
        .chars()
        .filter(|&ch| {
            !ch.is_control()
                && !matches!(ch, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fff8}'
                | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
        })
        .collect::<String>()
        .trim_start_matches(['~', '&', '@', '%', '+'])
        .into()
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Claims(HashMap<String, Option<String>>);

impl Claims {
    fn add(&mut self, name: String, id: &str) {
        self.0
            .entry(name)
            .and_modify(|owner| {
                if owner.as_deref() != Some(id) {
                    *owner = None;
                }
            })
            .or_insert_with(|| Some(id.into()));
    }

    fn conflicts(&self, key: &str, id: &str) -> bool {
        self.0
            .get(key)
            .is_some_and(|owner| owner.as_deref() != Some(id))
    }

    fn lookup(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.as_deref()
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
struct NameGroup {
    bare: Claims,
    qualifiers: Claims,
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Labels {
    compact: Claims,
    expanded: Claims,
}

impl Labels {
    fn add(&mut self, identity: &Identity<'_>) {
        let label = identity.compact_label();
        self.compact.add(comparison_label(&label), identity.user_id);
        self.expanded.add(
            comparison_label(&(label + &identity.suffix())),
            identity.user_id,
        );
    }

    fn conflicts(&self, key: &str, id: &str) -> bool {
        self.compact.conflicts(key, id) || self.expanded.conflicts(key, id)
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct RosterIndex {
    pub(super) profiles: HashMap<String, usize>,
    wire_nicks: HashMap<String, String>,
    exact_nicks: Claims,
    names: Claims,
    groups: HashMap<String, NameGroup>,
    pub(super) aliases: HashMap<String, String>,
    pub(super) mention_members: std::collections::HashSet<String>,
    labels: Labels,
}

fn records(room: &BufferMeta) -> impl Iterator<Item = (&str, &str, &str)> {
    room.members
        .iter()
        .map(|p| (p.user_id.as_str(), p.nick.as_str(), p.display_name.as_str()))
        .chain(room.mentions.iter().map(|p| {
            let nick = p.display_name.as_str();
            let name = decorated(nick)
                .filter(|pair| pair.1 == p.user_id)
                .map_or(nick, |pair| pair.0);
            (p.user_id.as_str(), nick, name)
        }))
}

impl RosterIndex {
    pub(super) fn new(room: &BufferMeta) -> Self {
        let mut index = Self::default();
        let mut aliases = Claims::default();
        index
            .mention_members
            .extend(room.mentions.iter().map(|member| member.user_id.clone()));
        index.mention_members.extend(
            room.members
                .iter()
                .filter(|member| member.membership == "join")
                .map(|member| member.user_id.clone()),
        );
        for (position, member) in room.members.iter().enumerate() {
            index
                .profiles
                .entry(member.user_id.clone())
                .or_insert(position);
        }
        for (id, nick, name) in records(room) {
            index
                .wire_nicks
                .entry(id.into())
                .or_insert_with(|| nick.into());
            index.exact_nicks.add(nick.into(), id);
            index.names.add(name.into(), id);
            aliases.add(name.to_lowercase(), id);
            let (base, network) = parts(id, nick);
            let group = index.groups.entry(base.into()).or_default();
            group.bare.add(String::new(), id);
            for part in [network.unwrap_or_else(|| short_server(id)), server(id), id] {
                group.qualifiers.add(part.into(), id);
            }
        }
        for member in &room.members {
            let display = member.display_name.to_lowercase();
            if !display.is_empty() && aliases.lookup(&display) == Some(&member.user_id) {
                index
                    .aliases
                    .insert(member.user_id.clone(), format!("@{display}"));
            }
        }
        let mut labels = Labels::default();
        for (id, nick, _) in records(room) {
            labels.add(&compact(Some(&index), id, nick));
        }
        index.labels = labels;
        index
    }

    fn resolve_nick(&self, nick: &str) -> Option<&str> {
        if self.exact_nicks.0.contains_key(nick) {
            return self.exact_nicks.lookup(nick);
        }
        if let Some((name, id)) = decorated(nick) {
            let canonical = self.wire_nicks.get_key_value(id)?.0.as_str();
            return (parts(canonical, self.wire_nicks.get(id)?).0 == name
                || self.names.lookup(name) == Some(canonical))
            .then_some(canonical);
        }
        self.names.lookup(nick)
    }
}

fn compact<'a>(index: Option<&RosterIndex>, id: &'a str, nick: &'a str) -> Identity<'a> {
    let (name, network) = parts(id, nick);
    let group = index.and_then(|index| index.groups.get(name));
    let needs_qualifier = network.is_some()
        || decorated(nick).is_some()
        || group.is_some_and(|group| group.bare.conflicts("", id));
    let qualifier = needs_qualifier.then(|| {
        let short = network.unwrap_or_else(|| short_server(id));
        [short, server(id)]
            .into_iter()
            .find(|part| group.is_none_or(|group| !group.qualifiers.conflicts(part, id)))
            .unwrap_or(id)
    });
    Identity {
        user_id: id,
        name,
        qualifier,
        disambiguator: None,
    }
}

fn disambiguate(identity: &mut Identity<'_>, room: Option<&BufferMeta>, retained: Option<&Labels>) {
    let key = comparison_label(&identity.compact_label());
    if room.is_some_and(|room| room.identity.labels.conflicts(&key, identity.user_id))
        || retained.is_some_and(|labels| labels.conflicts(&key, identity.user_id))
    {
        identity.disambiguator = Some(identity.suffix());
    }
}

pub fn nick<'a>(
    store: &'a MatrixStore,
    buffer_id: &str,
    wire_nick: &'a str,
) -> Option<Identity<'a>> {
    let room = roster(store, buffer_id)?;
    let mut identity = compact(
        Some(&room.identity),
        room.identity.resolve_nick(wire_nick)?,
        wire_nick,
    );
    disambiguate(
        &mut identity,
        Some(room),
        store.retained_labels.get(buffer_id).map(|entry| &entry.labels),
    );
    Some(identity)
}

pub fn sender_id<'a>(store: &'a MatrixStore, buffer_id: &str, line: &Line) -> Option<&'a str> {
    store.buffer(buffer_id)?.room_id.as_ref()?;
    store.line(buffer_id, &line.id)?.sender.as_deref()
}

fn compact_sender<'a>(
    store: &'a MatrixStore,
    room: Option<&'a BufferMeta>,
    buffer_id: &str,
    line: &'a Line,
) -> Option<Identity<'a>> {
    compact_author(room, line, store.line(buffer_id, &line.id)?)
}

fn compact_author<'a>(
    room: Option<&'a BufferMeta>,
    line: &'a Line,
    meta: &'a super::meta::LineMeta,
) -> Option<Identity<'a>> {
    let id = meta.sender.as_deref()?;
    let tagged_nick = meta.nick.as_deref();
    let roster_nick = room.and_then(|room| room.identity.wire_nicks.get(id).map(String::as_str));
    let prefix = &line.plain_prefix;
    let bare = prefix.trim_start_matches(['~', '&', '@', '%', '+']);
    let wire_nick = if let Some(nick) = roster_nick {
        nick
    } else if prefix.is_empty() || decorated(prefix).is_some_and(|(_, embedded)| embedded != id) {
        tagged_nick.unwrap_or(id)
    } else if tagged_nick == Some(bare) || bridge(bare).is_some() {
        bare
    } else {
        prefix
    };
    Some(compact(
        room.map(|room| room.identity.as_ref()),
        id,
        wire_nick,
    ))
}

pub fn sender<'a>(store: &'a MatrixStore, buffer_id: &str, line: &'a Line) -> Option<Identity<'a>> {
    store.buffer(buffer_id)?.room_id.as_ref()?;
    author_for_line(store, buffer_id, line, store.line(buffer_id, &line.id)?)
}

/// Resolve a live row or a retained thread row with the same room identity.
pub fn author_for_line<'a>(
    store: &'a MatrixStore,
    buffer_id: &str,
    line: &'a Line,
    meta: &'a super::meta::LineMeta,
) -> Option<Identity<'a>> {
    let room = roster(store, buffer_id);
    let mut identity = compact_author(room, line, meta)?;
    let room_buffer = store.parent_room(buffer_id).map_or(buffer_id, |(id, _)| id);
    disambiguate(
        &mut identity,
        room,
        store.retained_labels.get(room_buffer).map(|entry| &entry.labels),
    );
    Some(identity)
}

pub fn author_label(store: &MatrixStore, buffer_id: &str, line: &Line) -> String {
    sender(store, buffer_id, line)
        .map_or_else(|| line.plain_prefix.clone(), |author| author.label())
}

#[derive(Default)]
pub(super) struct RetainedLabels {
    lines: Weak<VecDeque<Line>>,
    roster: Weak<RosterIndex>,
    revision: u64,
    labels: Labels,
}

pub(crate) fn prepare(app: &mut crate::ui::app::WeeChatApp) {
    let mut shown = Vec::new();
    if let Some(id) = app.selected_buffer_id.as_deref() {
        shown.push(id.to_owned());
        shown.extend(
            app.fork.matrix.upgrade_predecessors(id)
                .filter(|source| super::upgrades::usable_target(app, source) == Some(id))
                .map(str::to_owned),
        );
    }
    app.fork.matrix.retained_labels.retain(|id, _| shown.contains(id));
    for id in shown {
        prepare_buffer(app, &id);
    }
}

fn prepare_buffer(app: &mut crate::ui::app::WeeChatApp, id: &str) {
    let Some(buffer) = app.buffer_by_id(id) else {
        return;
    };
    let lines = Arc::clone(&buffer.messages);
    let store = &mut app.fork.matrix;
    let Some(revision) = store.label_revision(id) else {
        return;
    };
    let room = roster(store, id);
    let index = room
        .map(|room| Arc::downgrade(&room.identity))
        .unwrap_or_default();
    if store.retained_labels.get(id).is_some_and(|cache| {
        cache.revision == revision
            && cache.roster.ptr_eq(&index)
            && cache.lines.as_ptr() == Arc::as_ptr(&lines)
    }) {
        return;
    }
    let mut labels = Labels::default();
    for line in lines.iter().filter(|line| line.displayed) {
        if let Some(identity) = compact_sender(store, room, id, line) {
            labels.add(&identity);
        }
    }
    store.retained_labels.insert(
        id.into(),
        RetainedLabels {
            lines: Arc::downgrade(&lines),
            roster: index,
            revision,
            labels,
        },
    );
}
