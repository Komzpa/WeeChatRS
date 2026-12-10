use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use super::identity::{RetainedLabels, RosterIndex};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::keys::{ConnId, EventKey, RoomKey, ThreadKey};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BufferMeta {
    /// WeeChat's Matrix server name (the configured account name).
    pub server: Option<String>,
    pub room_id: Option<String>,
    pub thread_root: Option<String>,
    pub alias: Option<String>,
    pub predecessor_room_id: Option<String>,
    pub replacement_room_id: Option<String>,
    pub continuation_source_room_id: Option<String>,
    pub continuation_source_thread_root: Option<String>,
    pub avatar_mxc: Option<String>,
    pub upload_v1: bool,
    pub multiline_input: bool,
    pub(super) identity: Arc<RosterIndex>,
    pub members: Vec<MemberProfile>,
    pub mentions: Vec<MentionCandidate>,
    pub active_dm_members: Option<[String; 2]>,
    pub own_nick: Option<String>,
    pub(super) server_buffer: bool,
    pub(crate) account_mxid: Option<Arc<str>>,
    thread_root_present: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct MemberProfile {
    pub user_id: String,
    pub display_name: String,
    pub nick: String,
    pub membership: String,
    pub role: String,
    pub power_level: Option<i64>,
    pub avatar_mxc: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct MentionCandidate {
    pub user_id: String,
    pub display_name: String,
}

// The plugin supplies joined and invited members in matrix_members_v1.
// The list is capped at 512, and an invalid record cannot prove absence.
fn two_dm_members(encoded: &str, mentions: &[MentionCandidate]) -> Option<[String; 2]> {
    #[derive(Deserialize)]
    struct Member {
        user_id: String,
        membership: String,
    }

    let records: Vec<Member> = serde_json::from_str(encoded).ok()?;
    if records.len() >= 512 {
        return None;
    }
    let mut active = BTreeSet::new();
    for member in records {
        if !valid_user_id(&member.user_id) {
            return None;
        }
        match member.membership.as_str() {
            "join" | "invite" => {
                active.insert(member.user_id);
            }
            "leave" | "ban" | "knock" => {}
            _ => return None,
        }
    }
    if active.len() != 2 || mentions.iter().any(|member| !active.contains(&member.user_id)) {
        return None;
    }
    let mut active = active.into_iter();
    Some([active.next()?, active.next()?])
}

impl BufferMeta {
    pub fn decode(obj: &Map<String, Value>) -> Option<Self> {
        let vars = obj.get("local_variables")?.as_object()?;
        let var = |name| {
            vars.get(name)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        };
        (var("plugin") == Some("matrix")).then_some(())?;
        let room = |name| var(name).filter(|s| valid_room_id(s)).map(str::to_owned);
        let event = |name| var(name).filter(|s| valid_event_id(s)).map(str::to_owned);
        let thread_root_present = var("thread_root").is_some();

        let mut members: Vec<MemberProfile> = decode_records(var("matrix_members_v1"));
        members.retain(|member| {
            valid_user_id(&member.user_id) && member.avatar_mxc.as_deref().is_none_or(valid_mxc)
        });
        let mut mentions: Vec<MentionCandidate> = decode_records(var("matrix_mentions"));
        mentions.retain(|candidate| valid_user_id(&candidate.user_id));

        Some(Self {
            server: var("server").map(str::to_owned),
            room_id: room("room_id"),
            thread_root: event("thread_root"),
            alias: var("alias")
                .filter(|s| s.len() <= 255 && valid_sigil(s, '#') && valid_delimited_id(s))
                .map(str::to_owned),
            predecessor_room_id: room("matrix_predecessor_room_id"),
            replacement_room_id: room("matrix_replacement_room_id"),
            continuation_source_room_id: room("matrix_continuation_source_room_id"),
            continuation_source_thread_root: event("matrix_continuation_source_thread_root"),
            avatar_mxc: var("matrix_avatar_mxc")
                .filter(|s| valid_mxc(s))
                .map(str::to_owned),
            upload_v1: var("matrix_upload_v1") == Some("1"),
            multiline_input: obj.get("input_multiline").and_then(Value::as_bool).unwrap_or(false),
            identity: Arc::default(),
            active_dm_members: var("matrix_members_v1")
                .filter(|_| var("type") == Some("private"))
                .and_then(|encoded| two_dm_members(encoded, &mentions)),
            members,
            mentions,
            own_nick: var("nick").map(str::to_owned),
            account_mxid: None,
            server_buffer: var("type") == Some("server"),
            thread_root_present,
        })
    }

    fn identity_changed(&self, updated: &Self) -> bool {
        let changed =
            |previous: &Option<String>, current| previous.is_some() && previous != current;
        changed(&self.server, &updated.server)
            || changed(&self.room_id, &updated.room_id)
            || (self.room_id.is_some() && self.is_thread() != updated.is_thread())
            || changed(&self.thread_root, &updated.thread_root)
    }

    /// Also returns true when a thread root was advertised but failed validation.
    pub fn is_thread(&self) -> bool {
        self.thread_root_present
    }

    pub fn own_display_alias(&self, own_id: &str) -> Option<&str> {
        self.identity.aliases.get(own_id).map(String::as_str)
    }

    pub fn has_mention_member(&self, id: &str) -> bool {
        self.identity.mention_members.contains(id)
    }

    pub fn member(&self, id: &str) -> Option<&MemberProfile> {
        self.members.get(*self.identity.profiles.get(id)?)
    }

    pub fn room_key(&self, conn: &ConnId) -> Option<RoomKey> {
        Some(RoomKey {
            conn: conn.clone(),
            account: self.server.clone()?,
            own_mxid: self.account_mxid.clone(),
            room_id: self.room_id.clone()?,
        })
    }

    pub fn thread_key(&self, conn: &ConnId) -> Option<ThreadKey> {
        Some(ThreadKey {
            conn: conn.clone(),
            account: self.server.clone()?,
            own_mxid: self.account_mxid.clone(),
            room_id: self.room_id.clone()?,
            thread_root: self.thread_root.clone()?,
        })
    }
}

fn decode_records<T: serde::de::DeserializeOwned>(encoded: Option<&str>) -> Vec<T> {
    // A bad record need not invalidate the rest of the roster.
    encoded
        .and_then(|encoded| serde_json::from_str::<Vec<Value>>(encoded).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|record| serde_json::from_value(record).ok())
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineMeta {
    pub event_id: Option<String>,
    pub self_msg: bool,
    pub sender: Option<String>,
    pub nick: Option<String>,
    pub reply: Option<ReplyMeta>,
    pub media: Option<MediaMeta>,
    pub redacted: bool,
    pub history_page: Option<HistoryPage>,
    legacy_reply_tag: bool,
    history_tag: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyMeta {
    pub kind: ReplyKind,
    pub sender: Option<String>,
    pub event_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyKind {
    Header,
    Quote,
    Inline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaMeta {
    pub kind: MediaKind,
    pub name: String,
    /// Encrypted attachments can carry a kind and name without a relay MXC URI.
    pub mxc_uri: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Audio,
    File,
    Image,
    Video,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryPage {
    pub added: usize,
    pub exhausted: bool,
    pub state: HistoryState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryState {
    Page,
    Unavailable,
    Busy,
    Failed,
    Unknown(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct HighlightInputs {
    explicit: bool,
    notify_level: i64,
    suppressed: bool,
}

impl HighlightInputs {
    fn apply_change(&mut self, obj: &Map<String, Value>) {
        if let Some(explicit) = obj.get("highlight").and_then(Value::as_bool) {
            self.explicit = explicit;
        }
        if let Some(level) = obj.get("notify_level").and_then(Value::as_f64).filter(|level| level.fract() == 0.0) {
            self.notify_level = level as i64;
        }
        if let Some(raw) = obj.get("tags") {
            self.suppressed = tags(raw)
                .any(|tag| matches!(tag, "self_msg" | "no_highlight" | "notify_none"));
        }
    }

    fn effective(&self) -> bool {
        self.explicit || (self.notify_level == 3 && !self.suppressed)
    }
}

/// Accept both tag encodings produced by WeeChat. Array items are already
/// delimited, so keep their contents verbatim.
pub fn tags(raw: &Value) -> impl Iterator<Item = &str> {
    raw.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(
            raw.as_str()
                .into_iter()
                .flat_map(|s| s.split(',').map(str::trim)),
        )
}

impl LineMeta {
    pub fn is_history_control(&self) -> bool {
        self.history_tag
    }

    pub fn decode(obj: &Map<String, Value>) -> Self {
        let mut meta = Self::default();
        meta.apply_change(obj, None);
        meta
    }

    /// A change may omit tags, message, or both. Legacy replies and history
    /// markers use the effective message as well as the tag set.
    pub fn apply_change(&mut self, obj: &Map<String, Value>, previous_message: Option<&str>) {
        let message = obj.get("message").and_then(Value::as_str);
        if let Some(raw_tags) = obj.get("tags") {
            *self = Self::from_tags(raw_tags);
            self.apply_message(message.or(previous_message));
        } else if message.is_some() {
            self.apply_message(message);
        }
    }

    fn from_tags(raw: &Value) -> Self {
        let mut meta = Self::default();
        let mut reply_kind = None;
        let mut reply_sender = None;
        let mut reply_event = None;
        let mut media_tag = false;
        let mut media_kind = None;
        let mut media_name = None;
        let mut media_uri = None;
        for tag in tags(raw) {
            match tag {
                "self_msg" => meta.self_msg = true,
                "matrix_redacted" => meta.redacted = true,
                "matrix_reply" => meta.legacy_reply_tag = true,
                "matrix_reply_header" => reply_kind = Some(ReplyKind::Header),
                "matrix_reply_quote" if reply_kind.is_none() => reply_kind = Some(ReplyKind::Quote),
                "matrix_history_page" => meta.history_tag = true,
                "matrix_media" => media_tag = true,
                _ => {
                    if let Some(id) = tag
                        .strip_prefix("matrix_id_")
                        .filter(|id| valid_event_id(id))
                    {
                        meta.event_id.get_or_insert_with(|| id.to_owned());
                    } else if let Some(id) = tag
                        .strip_prefix("matrix_sender_")
                        .filter(|id| valid_user_id(id))
                    {
                        meta.sender.get_or_insert_with(|| id.to_owned());
                    } else if let Some(nick) = tag.strip_prefix("nick_").filter(|s| !s.is_empty()) {
                        meta.nick.get_or_insert_with(|| nick.to_owned());
                    } else if let Some(id) = tag
                        .strip_prefix("matrix_reply_id_")
                        .filter(|id| valid_event_id(id))
                    {
                        reply_event.get_or_insert_with(|| id.to_owned());
                    } else if let Some(encoded) = tag.strip_prefix("matrix_reply_sender_hex_") {
                        reply_sender = reply_sender.or_else(|| decode_hex(encoded));
                    } else if let Some(kind) = tag.strip_prefix("matrix_media_kind_") {
                        media_kind = media_kind.or(match kind {
                            "audio" => Some(MediaKind::Audio),
                            "file" => Some(MediaKind::File),
                            "image" => Some(MediaKind::Image),
                            "video" => Some(MediaKind::Video),
                            _ => None,
                        });
                    } else if let Some(encoded) = tag.strip_prefix("matrix_media_name_") {
                        media_name = media_name
                            .or_else(|| decode_base64(encoded).filter(|s| !s.trim().is_empty()));
                    } else if let Some(encoded) = tag.strip_prefix("matrix_media_uri_") {
                        media_uri =
                            media_uri.or_else(|| decode_base64(encoded).filter(|s| valid_mxc(s)));
                    }
                }
            }
        }

        if reply_kind.is_none() && (reply_event.is_some() || reply_sender.is_some()) {
            reply_kind = Some(ReplyKind::Inline);
        }
        if let Some(kind) = reply_kind {
            meta.reply = Some(ReplyMeta {
                kind,
                sender: reply_sender,
                event_id: reply_event,
            });
            meta.legacy_reply_tag = false;
        }
        let reply_context = matches!(reply_kind, Some(ReplyKind::Header | ReplyKind::Quote))
            || meta.legacy_reply_tag;
        if let (true, Some(kind), false) = (media_tag, media_kind, meta.redacted || reply_context) {
            meta.media = Some(MediaMeta {
                kind,
                name: media_name.unwrap_or_else(|| "attachment".to_owned()),
                mxc_uri: media_uri,
            });
        }
        meta
    }

    fn apply_message(&mut self, message: Option<&str>) {
        if self.legacy_reply_tag {
            self.reply = message.and_then(|message| {
                let id = message.trim().strip_prefix("Reply to ")?.trim();
                let id = id.strip_suffix(':').unwrap_or(id);
                valid_event_id(id).then(|| ReplyMeta {
                    kind: ReplyKind::Header,
                    sender: None,
                    event_id: Some(id.to_owned()),
                })
            });
        }
        if self.history_tag {
            self.history_page = message.and_then(HistoryPage::decode);
        }
    }
}

impl HistoryPage {
    fn decode(message: &str) -> Option<Self> {
        let mut fields = message.split_ascii_whitespace();
        (fields.next()? == "matrix_history_page").then_some(())?;
        let mut added = None;
        let mut exhausted = None;
        let mut state = HistoryState::Page;
        for field in fields {
            match field.split_once('=') {
                Some(("added", value)) => added = value.parse().ok(),
                Some(("exhausted", "0")) => exhausted = Some(false),
                Some(("exhausted", "1")) => exhausted = Some(true),
                Some(("state", "unavailable")) => state = HistoryState::Unavailable,
                Some(("state", "busy")) => state = HistoryState::Busy,
                Some(("state", "failed")) => state = HistoryState::Failed,
                Some(("state", value)) => state = HistoryState::Unknown(value.to_owned()),
                _ => {}
            }
        }
        Some(Self {
            added: added?,
            exhausted: exhausted?,
            state,
        })
    }
}

fn decode_hex(encoded: &str) -> Option<String> {
    if encoded.is_empty()
        || !encoded.bytes().all(|byte| byte.is_ascii_hexdigit())
        || encoded.len() % 2 != 0
    {
        return None;
    }
    let bytes = (0..encoded.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&encoded[i..i + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    String::from_utf8(bytes).ok()
}

fn decode_base64(encoded: &str) -> Option<String> {
    String::from_utf8(URL_SAFE_NO_PAD.decode(encoded).ok()?).ok()
}

fn valid_sigil(value: &str, sigil: char) -> bool {
    value.starts_with(sigil)
        && value.len() > 1
        && !value
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == ',')
}

fn valid_delimited_id(value: &str) -> bool {
    value
        .split_once(':')
        .is_some_and(|(local, server)| local.len() > 1 && valid_server_name(server))
}

pub(super) fn valid_event_id(value: &str) -> bool {
    valid_sigil(value, '$') && valid_room_or_event_suffix(value)
}

fn valid_room_id(value: &str) -> bool {
    valid_sigil(value, '!') && valid_room_or_event_suffix(value)
}

fn valid_room_or_event_suffix(value: &str) -> bool {
    if value.contains(':') {
        valid_delimited_id(value)
    } else {
        // Opaque IDs use the original or URL-safe unpadded base64 alphabet.
        value[1..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_'))
    }
}

pub(crate) fn valid_user_id(value: &str) -> bool {
    value.strip_prefix('@').and_then(|id| id.split_once(':')).is_some_and(|(localpart, server)| {
        value.len() <= 255 && !localpart.is_empty() && !localpart.contains('\0')
            && valid_server_name(server)
    })
}

fn valid_server_name(server: &str) -> bool {
    if let Some(ipv6) = server.strip_prefix('[') {
        let Some((host, suffix)) = ipv6.split_once(']') else {
            return false;
        };
        return host.parse::<std::net::Ipv6Addr>().is_ok()
            && (suffix.is_empty() || suffix.strip_prefix(':').is_some_and(valid_port));
    }
    let (host, port) = server
        .split_once(':')
        .map_or((server, None), |(host, port)| (host, Some(port)));
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        && port.is_none_or(valid_port)
}

fn valid_port(port: &str) -> bool {
    port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
}

fn valid_mxc(value: &str) -> bool {
    let Some((server, media_id)) = value
        .strip_prefix("mxc://")
        .and_then(|uri| uri.split_once('/'))
    else {
        return false;
    };
    valid_server_name(server)
        && !media_id.is_empty()
        && media_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[derive(Default)]
pub struct MatrixStore {
    buffers: HashMap<String, MatrixBuffer>,
    input_sessions: HashMap<String, u64>,
    owners: HashMap<ConnId, HashMap<String, Arc<str>>>,
    pub(super) retained_labels: HashMap<String, RetainedLabels>,
    #[cfg(test)]
    pub(crate) roster_builds: usize,
    #[cfg(test)]
    pub(crate) owner_lookups: std::cell::Cell<usize>,
    upgrade_graph: std::sync::OnceLock<super::upgrades::UpgradeGraph>,
    pub(super) aliases: super::upgrades::AliasCache,
}

struct MatrixBuffer {
    relay_target: std::sync::Arc<()>,
    chat_target: std::sync::Arc<()>,
    conn: ConnId,
    meta: BufferMeta,
    label_revision: u64,
    lines: HashMap<String, LineMeta>,
    highlights: HashMap<String, HighlightInputs>,
    event_lines: HashMap<String, HashSet<String>>,
    revision: u64,
    has_snapshot: bool,
}

impl MatrixStore {
    pub fn invalidate_aliases(&mut self) {
        self.aliases.invalidate();
    }

    pub(super) fn upgrades(&self) -> &super::upgrades::UpgradeGraph {
        self.upgrade_graph.get_or_init(|| {
            super::upgrades::UpgradeGraph::build(self.buffers.iter().filter_map(|(id, buffer)| {
                let meta = &buffer.meta;
                if meta.is_thread() || meta.server_buffer {
                    return None;
                }
                Some((meta.room_key(&buffer.conn)?, id.as_str(), meta))
            }))
        })
    }

    pub fn upgrade_target(&self, buffer_id: &str) -> Option<&str> {
        self.upgrades().current(buffer_id)
    }

    pub fn upgrade_predecessors(&self, buffer_id: &str) -> impl Iterator<Item = &str> {
        self.upgrades().archived(buffer_id)
    }

    pub fn room_identity(&self, buffer_id: &str) -> Option<RoomKey> {
        let buffer = self.buffers.get(buffer_id)?;
        if buffer.meta.is_thread() || buffer.meta.server_buffer {
            return None;
        }
        buffer.meta.room_key(&buffer.conn)
    }

    pub fn has_snapshot(&self, buffer_id: &str) -> bool {
        self.buffers.get(buffer_id).is_some_and(|buffer| buffer.has_snapshot)
    }

    pub fn line_revision(&self, buffer_id: &str) -> Option<u64> {
        self.buffers.get(buffer_id).map(|buffer| buffer.revision)
    }

    pub(super) fn label_revision(&self, buffer_id: &str) -> Option<u64> {
        Some(self.buffers.get(buffer_id)?.label_revision)
    }

    pub fn buffer(&self, buffer_id: &str) -> Option<&BufferMeta> {
        self.buffers.get(buffer_id).map(|buffer| &buffer.meta)
    }

    /// Socket generation that supplied the current connection's buffer map.
    pub fn input_session(&self, conn: &str) -> Option<u64> {
        self.input_sessions.get(conn).copied()
    }

    pub fn set_input_session(&mut self, conn: &str, id: u64) {
        self.input_sessions.insert(conn.to_owned(), id);
    }

    pub fn relay_target(&self, buffer_id: &str) -> Option<std::sync::Weak<()>> {
        Some(std::sync::Arc::downgrade(&self.buffers.get(buffer_id)?.relay_target))
    }

    pub fn chat_target(&self, buffer_id: &str) -> Option<std::sync::Weak<()>> {
        Some(std::sync::Arc::downgrade(&self.buffers.get(buffer_id)?.chat_target))
    }

    pub fn line(&self, buffer_id: &str, line_id: &str) -> Option<&LineMeta> {
        self.buffers.get(buffer_id)?.lines.get(line_id)
    }

    /// Exact account and room lookup. An ambiguous relay ID is never a send target.
    pub fn room_buffer(&self, key: &RoomKey) -> Option<&str> {
        self.unique_buffer(&key.conn, |meta| {
            !meta.is_thread()
                && meta.server.as_ref() == Some(&key.account)
                && meta.account_mxid == key.own_mxid
                && meta.room_id.as_ref() == Some(&key.room_id)
        })
    }

    pub fn thread_buffer(&self, key: &ThreadKey) -> Option<&str> {
        self.unique_buffer(&key.conn, |meta| {
            meta.server.as_ref() == Some(&key.account)
                && meta.account_mxid == key.own_mxid
                && meta.room_id.as_ref() == Some(&key.room_id)
                && meta.thread_root.as_ref() == Some(&key.thread_root)
        })
    }

    /// Find a thread's parent and its metadata, including the current member roster.
    pub fn parent_room(&self, thread_id: &str) -> Option<(&str, &BufferMeta)> {
        let thread = self.buffers.get(thread_id)?;
        if !thread.meta.is_thread() {
            return None;
        }
        let id = self.room_buffer(&thread.meta.room_key(&thread.conn)?)?;
        Some((id, self.buffer(id)?))
    }

    /// The plugin exposes the configured username on the Matrix server buffer.
    /// Some configurations expose only a localpart; use it only if already an MXID.
    pub fn own_mxid(&self, conn: &ConnId, account: &str) -> Option<&str> {
        #[cfg(test)]
        self.owner_lookups.set(self.owner_lookups.get() + 1);
        self.owners.get(conn)?.get(account).map(AsRef::as_ref)
    }

    /// Replace account identities at the metadata boundary, before any of the
    /// new buffer list can reuse an old buffer's physical state.
    pub(super) fn set_owners(
        &mut self,
        conn: &str,
        owners: HashMap<String, Arc<str>>,
    ) -> Vec<(String, bool)> {
        let conn = ConnId::from(conn);
        if self.owners.get(&conn).is_some_and(|old| old == &owners)
            || (owners.is_empty() && !self.owners.contains_key(&conn))
        {
            return Vec::new();
        }
        let mut changed = Vec::new();
        for (id, buffer) in &mut self.buffers {
            if buffer.conn != conn || buffer.meta.server_buffer {
                continue;
            }
            let owner = buffer.meta.server.as_ref().and_then(|alias| owners.get(alias));
            if buffer.meta.account_mxid.as_ref() == owner {
                continue;
            }
            let had_owner = buffer.meta.account_mxid.is_some();
            buffer.meta.account_mxid = owner.cloned();
            buffer.relay_target = Default::default();
            buffer.chat_target = Default::default();
            if had_owner {
                buffer.clear_lines();
            }
            changed.push((id.clone(), had_owner));
        }
        self.upgrade_graph.take();
        self.invalidate_aliases();
        if owners.is_empty() {
            self.owners.remove(&conn);
        } else {
            self.owners.insert(conn, owners);
        }
        changed
    }

    pub(super) fn owners_for_delta(
        &self, conn: &str, id: &str, replacement: Option<(&str, &str)>,
    ) -> HashMap<String, Arc<str>> {
        let servers = self.buffers.iter().filter_map(|(current_id, buffer)| {
            let meta = &buffer.meta;
            if current_id == id || buffer.conn.0 != conn || !meta.server_buffer {
                return None;
            }
            Some((meta.server.as_deref()?, meta.own_nick.as_deref().unwrap_or("")))
        });
        Self::collect_owners(servers.chain(replacement))
    }

    pub(super) fn collect_owners<'a>(
        servers: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> HashMap<String, Arc<str>> {
        let mut owners = HashMap::new();
        let mut seen = HashSet::new();
        for (alias, nick) in servers {
            if !seen.insert(alias) {
                owners.remove(alias);
            } else if valid_user_id(nick) {
                owners.insert(alias.to_owned(), Arc::from(nick));
            }
        }
        owners
    }

    pub fn event_key(&self, buffer_id: &str, line_id: &str) -> Option<EventKey> {
        let buffer = self.buffers.get(buffer_id)?;
        Some(EventKey {
            conn: buffer.conn.clone(),
            account: buffer.meta.server.clone()?,
            own_mxid: buffer.meta.account_mxid.clone(),
            event_id: buffer.lines.get(line_id)?.event_id.clone()?,
        })
    }

    fn unique_buffer(&self, conn: &ConnId, matches: impl Fn(&BufferMeta) -> bool) -> Option<&str> {
        let mut ids = self
            .buffers
            .iter()
            .filter(|(_, buffer)| &buffer.conn == conn && matches(&buffer.meta));
        let (id, _) = ids.next()?;
        ids.next().is_none().then_some(id.as_str())
    }

    /// Multiple physical rows can refer to the same event, including in a
    /// thread and in the parent room. The caller chooses which to display.
    pub fn event_lines<'a>(
        &'a self,
        key: &'a EventKey,
    ) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.buffers
            .iter()
            .filter(move |(_, buffer)| {
                buffer.conn == key.conn && buffer.meta.server.as_ref() == Some(&key.account)
                    && buffer.meta.account_mxid == key.own_mxid
            })
            .flat_map(move |(id, buffer)| {
                buffer
                    .event_lines
                    .get(&key.event_id)
                    .into_iter()
                    .flatten()
                    .map(move |line| (id.as_str(), line.as_str()))
            })
    }

    pub fn update_buffer(&mut self, conn: &str, buffer_id: &str, obj: &Map<String, Value>) {
        // WeeChat supplies the full local_variables object on buffer deltas.
        // A response with no local_variables is not a replacement for it.
        if !obj.contains_key("local_variables") {
            return;
        }
        let Some(mut meta) = BufferMeta::decode(obj) else {
            self.remove_buffer(buffer_id);
            return;
        };
        meta.account_mxid = self.owners.get(&conn.into())
            .and_then(|owners| owners.get(meta.server.as_ref()?)).cloned();
        let unchanged = self.buffers.get(buffer_id).filter(|buffer| {
            buffer.meta.members == meta.members && buffer.meta.mentions == meta.mentions
        });
        if let Some(buffer) = unchanged {
            meta.identity = Arc::clone(&buffer.meta.identity);
        } else {
            meta.identity = Arc::new(RosterIndex::new(&meta));
            #[cfg(test)]
            {
                self.roster_builds += 1;
            }
        }
        let changed_replacement = self.buffers.get(buffer_id).is_some_and(|buffer| {
            !meta.is_thread() && buffer.meta.replacement_room_id != meta.replacement_room_id
        });
        let room = changed_replacement.then(|| meta.room_key(&conn.into())).flatten();
        if let Some(buffer) = self.buffers.get_mut(buffer_id) {
            if buffer.meta.room_id != meta.room_id
                || buffer.meta.server != meta.server
                || buffer.meta.is_thread() != meta.is_thread()
                || buffer.meta.server_buffer != meta.server_buffer
                || buffer.meta.predecessor_room_id != meta.predecessor_room_id
                || buffer.meta.replacement_room_id != meta.replacement_room_id
            {
                self.upgrade_graph.take();
                self.aliases.invalidate();
            } else if buffer.meta.alias != meta.alias {
                self.aliases.invalidate();
            }
            // A full buffer list can replace a room under the same relay ID
            // while WeeChatRS still holds the previous timeline for that ID.
            let identity_changed = buffer.meta.identity_changed(&meta);
            if identity_changed {
                buffer.clear_lines();
            }
            if identity_changed
                || buffer.meta.upload_v1 != meta.upload_v1
                || buffer.meta.own_nick != meta.own_nick
                || buffer.meta.continuation_source_room_id != meta.continuation_source_room_id
                || buffer.meta.continuation_source_thread_root != meta.continuation_source_thread_root
            {
                buffer.relay_target = Default::default();
                buffer.chat_target = Default::default();
            }
            buffer.meta = meta;
        } else {
            self.upgrade_graph.take();
            self.invalidate_aliases();
            self.buffers.insert(
                buffer_id.to_owned(),
                MatrixBuffer {
                    relay_target: Default::default(),
                    chat_target: Default::default(),
                    conn: conn.into(),
                    meta,
                    label_revision: 0,
                    lines: HashMap::new(),
                    highlights: HashMap::new(),
                    event_lines: HashMap::new(),
                    revision: 0,
                    has_snapshot: false,
                },
            );
        }
        if let Some(room) = room {
            for buffer in self.buffers.values_mut().filter(|buffer| {
                buffer.conn == room.conn
                    && buffer.meta.server.as_ref() == Some(&room.account)
                    && buffer.meta.room_id.as_ref() == Some(&room.room_id)
            }) {
                buffer.chat_target = Default::default();
            }
        }
    }

    pub fn remove_buffer(&mut self, buffer_id: &str) {
        if self.buffers.remove(buffer_id).is_some() {
            self.upgrade_graph.take();
            self.invalidate_aliases();
        }
    }

    pub fn retain_connection_buffers(
        &mut self,
        conn: &str,
        buffers: &[crate::relay::models::Buffer],
    ) {
        let count = self.buffers.len();
        self.buffers.retain(|id, buffer| {
            buffer.conn.0 != conn || buffers.iter().any(|listed| &listed.id == id)
        });
        if self.buffers.len() != count {
            self.upgrade_graph.take();
            self.invalidate_aliases();
        }
    }

    pub fn reset_connection(&mut self, conn: &str) {
        self.input_sessions.remove(conn);
        self.owners.remove(&conn.into());
        let count = self.buffers.len();
        self.buffers.retain(|_, buffer| buffer.conn.0 != conn);
        if self.buffers.len() != count {
            self.upgrade_graph.take();
            self.invalidate_aliases();
        }
    }

    pub fn clear_lines(&mut self, buffer_id: &str) {
        if let Some(buffer) = self.buffers.get_mut(buffer_id) {
            buffer.clear_lines();
        }
    }

    pub fn replace_lines<'a>(
        &mut self,
        buffer_id: &str,
        lines: impl IntoIterator<Item = &'a Value>,
        skip: usize,
        parse_id: impl Fn(&Value) -> Option<String>,
    ) {
        let Some(buffer) = self.buffers.get_mut(buffer_id) else {
            return;
        };
        buffer.clear_lines();
        buffer.has_snapshot = true;
        for obj in lines.into_iter().filter_map(Value::as_object).skip(skip) {
            if let Some(id) = obj.get("id").and_then(&parse_id) {
                buffer.add_line(&id, obj);
            }
        }
    }

    pub fn add_line(&mut self, buffer_id: &str, line_id: &str, obj: &Map<String, Value>) {
        if let Some(buffer) = self.buffers.get_mut(buffer_id) {
            buffer.add_line(line_id, obj);
        }
    }

    pub fn matrix_line_highlight(&self, buffer_id: &str, obj: &Map<String, Value>) -> Option<bool> {
        self.buffer(buffer_id)?;
        let mut highlight = HighlightInputs::default();
        highlight.apply_change(obj);
        Some(highlight.effective())
    }

    pub fn change_line(
        &mut self,
        buffer_id: &str,
        line_id: &str,
        obj: &Map<String, Value>,
        previous_message: Option<&str>,
    ) -> Option<bool> {
        let buffer = self.buffers.get_mut(buffer_id)?;
        let highlight = buffer.highlights.entry(line_id.to_owned()).or_default();
        highlight.apply_change(obj);
        let highlighted = highlight.effective();
        if obj.contains_key("tags") || obj.contains_key("message") {
            let mut meta = buffer.remove_line(line_id).unwrap_or_default();
            meta.apply_change(obj, previous_message);
            buffer.set_line(line_id, meta);
        }
        Some(highlighted)
    }

    pub fn remove_line(&mut self, buffer_id: &str, line_id: &str) {
        if let Some(buffer) = self.buffers.get_mut(buffer_id) {
            buffer.highlights.remove(line_id);
            buffer.remove_line(line_id);
        }
    }

    pub fn evict_line(&mut self, buffer: &crate::relay::models::Buffer) {
        if let Some(line) = buffer.messages.front() {
            self.remove_line(&buffer.id, &line.id);
        }
    }
}

impl MatrixBuffer {
    fn clear_lines(&mut self) {
        self.has_snapshot = false;
        self.revision = self.revision.wrapping_add(1);
        self.label_revision = self.label_revision.wrapping_add(1);
        self.lines.clear();
        self.highlights.clear();
        self.event_lines.clear();
    }

    fn add_line(&mut self, line_id: &str, obj: &Map<String, Value>) {
        let mut highlight = HighlightInputs::default();
        highlight.apply_change(obj);
        self.highlights.insert(line_id.to_owned(), highlight);
        self.set_line(line_id, LineMeta::decode(obj));
    }

    fn set_line(&mut self, line_id: &str, meta: LineMeta) {
        self.revision = self.revision.wrapping_add(1);
        self.remove_line(line_id);
        if meta == LineMeta::default() {
            return;
        }
        if let Some(event) = &meta.event_id {
            self.event_lines
                .entry(event.clone())
                .or_default()
                .insert(line_id.to_owned());
        }
        self.label_revision = self.label_revision.wrapping_add(1);
        self.lines.insert(line_id.to_owned(), meta);
    }

    fn remove_line(&mut self, line_id: &str) -> Option<LineMeta> {
        let meta = self.lines.remove(line_id)?;
        self.revision = self.revision.wrapping_add(1);
        self.label_revision = self.label_revision.wrapping_add(1);
        if let Some(event) = &meta.event_id {
            if let Some(lines) = self.event_lines.get_mut(event) {
                lines.remove(line_id);
                if lines.is_empty() {
                    self.event_lines.remove(event);
                }
            }
        }
        Some(meta)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn matrix_metadata_normalizes_tags_and_merges_changes() {
        let fields = json!({
            "message": "message",
            "tags": ["matrix_id_$event:example.org", "self_msg", "matrix_sender_@alice:example.org"]
        });
        let snapshot = LineMeta::decode(fields.as_object().unwrap());
        let live = json!({"tags": "matrix_id_$event:example.org, self_msg,matrix_sender_@alice:example.org"});
        assert_eq!(LineMeta::decode(live.as_object().unwrap()), snapshot);
        assert_eq!(snapshot.event_id.as_deref(), Some("$event:example.org"));

        let mut changed = LineMeta::default();
        changed.apply_change(fields.as_object().unwrap(), None);
        assert_eq!(changed, snapshot);
        changed.apply_change(
            json!({"message": "edited"}).as_object().unwrap(),
            Some("message"),
        );
        assert_eq!(changed, snapshot);
        changed.apply_change(json!({"tags": []}).as_object().unwrap(), Some("edited"));
        assert_eq!(changed, LineMeta::default());
    }

    #[test]
    fn connection_reset_drops_ids_and_event_lookups_only_for_that_connection() {
        let mut store = MatrixStore::default();
        let buffer =
            json!({"local_variables": {"plugin": "matrix", "server": "home", "room_id": "!room:example.org"}});
        let line = json!({"tags": ["matrix_id_$event"]});
        for (conn, buffer_id) in [("one", "one/7"), ("two", "two/7")] {
            store.update_buffer(conn, buffer_id, buffer.as_object().unwrap());
            store.add_line(buffer_id, "9", line.as_object().unwrap());
        }
        let key = EventKey {
            conn: "one".into(),
            account: "home".into(),
            own_mxid: None,
            event_id: "$event".into(),
        };
        assert_eq!(
            store.event_lines(&key).collect::<Vec<_>>(),
            [("one/7", "9")]
        );

        store.reset_connection("one");
        store.update_buffer("one", "one/7", buffer.as_object().unwrap());
        assert!(store.line("one/7", "9").is_none());
        assert!(store.event_lines(&key).next().is_none());
        assert!(store.line("two/7", "9").is_some());
    }
}
