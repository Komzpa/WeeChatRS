use std::{
    borrow::Cow,
    collections::HashSet,
    time::{Duration, Instant},
};

use egui::{text::CharIndex, Color32, Context, Pos2, Response, RichText, TextBuffer, Ui};

use crate::fork::matrix::{
    identity,
    keys::{ConnId, RoomKey, ThreadKey},
    mentions::{self, Candidate},
    meta::valid_user_id,
};
use crate::{
    relay::models::{Buffer, Line, Nick},
    ui::{
        app::{is_chat_prefix, prefix_nick, BackendType, WeeChatApp},
        input::{input_id, set_cursor},
    },
};

#[derive(Clone, PartialEq, Eq)]
enum Source {
    Matrix(RoomKey, Option<ThreadKey>),
    Irc {
        connection: String,
        network: String,
        buffer_name: String,
    },
}

impl Source {
    fn from_buffer(app: &WeeChatApp, buffer: &Buffer) -> Option<Self> {
        let (conn, _) = buffer.id.split_once('/')?;
        if let Some(meta) = app.fork.matrix.buffer(&buffer.id) {
            let conn = ConnId::from(conn);
            let room = meta.room_key(&conn)?;
            let thread = if meta.is_thread() {
                Some(meta.thread_key(&conn)?)
            } else {
                None
            };
            return Some(Self::Matrix(room, thread));
        }
        if buffer.plugin == "irc"
            && !buffer.server.is_empty()
            && app
                .connections
                .iter()
                .any(|handle| handle.prefix == conn && handle.backend_type == BackendType::WeeChat)
        {
            return Some(Self::Irc {
                connection: conn.into(),
                network: buffer.server.clone(),
                buffer_name: buffer.full_name.clone(),
            });
        }
        None
    }
}

pub struct Card {
    buffer_id: String,
    source: Source,
    pub(crate) name: String,
    pub(crate) role: String,
    pub(crate) target: Option<String>,
    position: Pos2,
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Copy,
    Mention,
    Whois,
    Query,
}

impl Card {
    fn still_bound(&self, app: &WeeChatApp) -> bool {
        app.buffer_by_id(&self.buffer_id).is_some_and(|buffer| {
            Source::from_buffer(app, buffer).as_ref() == Some(&self.source)
                && (self.matrix()
                    || buffer.nicks.iter().any(|nick| {
                        self.target
                            .as_deref()
                            .is_some_and(|target| nick.name.eq_ignore_ascii_case(target))
                    }))
        })
    }

    fn profile_available(&self, app: &WeeChatApp) -> bool {
        self.target.as_deref().is_some_and(|id| {
            !self.matrix()
                || identity::roster(&app.fork.matrix, &self.buffer_id)
                    .and_then(|room| room.member(id))
                    .is_some_and(|member| matches!(member.membership.as_str(), "join" | "invite"))
        })
    }

    fn query_scope(&self) -> QueryScope {
        match &self.source {
            Source::Matrix(room, _) => QueryScope::Matrix(room.conn.clone(), room.account.clone()),
            Source::Irc {
                connection,
                network,
                ..
            } => QueryScope::Irc(connection.clone(), network.clone()),
        }
    }

    fn command_target(&self, target: &str) -> bool {
        if self.matrix() {
            matrix_query_target(target)
        } else {
            valid_irc_nick(target)
        }
    }

    fn can_mention(&self, app: &WeeChatApp) -> bool {
        crate::fork::matrix::upgrades::usable_target(app, &self.buffer_id).is_none()
    }

    fn matrix(&self) -> bool {
        matches!(self.source, Source::Matrix(..))
    }
}

fn matrix_card(
    app: &WeeChatApp,
    buffer: &Buffer,
    source: Source,
    fallback: &str,
    identity: Option<identity::Identity<'_>>,
    position: Pos2,
) -> Card {
    let role = identity
        .as_ref()
        .and_then(|identity| {
            identity::roster(&app.fork.matrix, &buffer.id)?
                .member(identity.user_id)
                .map(|member| member.role.clone())
        })
        .unwrap_or_default();
    Card {
        buffer_id: buffer.id.clone(),
        source,
        name: identity
            .as_ref()
            .map_or_else(|| fallback.into(), identity::Identity::label),
        role,
        target: identity.map(|identity| identity.user_id.into()),
        position,
    }
}

fn valid_irc_nick(nick: &str) -> bool {
    !nick.is_empty()
        && !nick.starts_with('-')
        && nick.chars().all(|ch| {
            ch.is_alphanumeric()
                || matches!(
                    ch,
                    '[' | ']' | '\\' | '`' | '_' | '^' | '{' | '}' | '|' | '-'
                )
        })
}

fn irc_card(buffer: &Buffer, source: Source, nick: &Nick, position: Pos2) -> Option<Card> {
    if !valid_irc_nick(&nick.name) {
        return None;
    }
    let role = match nick.prefix.trim().chars().next() {
        Some('~') => "Owner",
        Some('&') => "Admin",
        Some('@') => "Operator",
        Some('%') => "Half-op",
        Some('+') => "Voiced",
        _ => "Member",
    };
    Some(Card {
        buffer_id: buffer.id.clone(),
        source,
        name: nick.name.clone(),
        role: role.into(),
        target: Some(nick.name.clone()),
        position,
    })
}

pub(crate) fn from_nick(
    app: &WeeChatApp,
    id: Option<&str>,
    nick: &Nick,
    position: Pos2,
) -> Option<Card> {
    let buffer = app.buffer_by_id(id?)?;
    let source = Source::from_buffer(app, buffer)?;
    if matches!(source, Source::Matrix(..)) {
        let identity = identity::nick(&app.fork.matrix, &buffer.id, &nick.name);
        return Some(matrix_card(
            app, buffer, source, &nick.name, identity, position,
        ));
    }
    irc_card(buffer, source, nick, position)
}

pub(crate) fn from_line(
    app: &WeeChatApp,
    id: Option<&str>,
    line: &Line,
    position: Pos2,
) -> Option<Card> {
    let buffer = app.buffer_by_id(id?)?;
    let source = Source::from_buffer(app, buffer)?;
    if line.presence.is_some() || line.plain_prefix.is_empty() {
        return None;
    }
    if matches!(source, Source::Matrix(..)) {
        let identity = identity::sender(&app.fork.matrix, &buffer.id, line)?;
        return Some(matrix_card(
            app,
            buffer,
            source,
            &line.plain_prefix,
            Some(identity),
            position,
        ));
    }
    if !is_chat_prefix(&line.plain_prefix) {
        return None;
    }
    let (name, _) = prefix_nick(line)?;
    let nick = buffer
        .nicks
        .iter()
        .find(|nick| nick.name.eq_ignore_ascii_case(name))?;
    irc_card(buffer, source, nick, position)
}

pub(super) fn open_nick(app: &mut WeeChatApp, id: Option<&str>, nick: &Nick, response: &Response) {
    if response.clicked() {
        if let Some(card) = from_nick(app, id, nick, response.rect.right_bottom()) {
            app.fork.profile_card = Some(card);
        }
    }
}

pub(super) fn open_author(
    app: &mut WeeChatApp,
    id: Option<&str>,
    line: &Line,
    response: &Response,
) {
    if response.enabled() && (response.clicked() || super::link_click::primary_hit(response)) {
        if let Some(card) = from_line(app, id, line, response.rect.right_bottom()) {
            app.fork.profile_card = Some(card);
        }
    }
}

pub(super) fn nick_menu(app: &mut WeeChatApp, ui: &mut Ui, id: Option<&str>, nick: &Nick) -> bool {
    if !id.is_some_and(|id| app.fork.matrix.buffer(id).is_some()) {
        return false;
    }
    if let Some(card) = from_nick(app, id, nick, ui.next_widget_position()) {
        if ui.button("Member profile").clicked() {
            app.fork.profile_card = Some(card);
            ui.close();
        } else if let Some(action) = buttons(app, ui, &card) {
            act(app, ui.ctx(), &card, action);
            ui.close();
        }
    }
    true
}

pub(super) fn show(app: &mut WeeChatApp, ctx: &Context) {
    let Some(card) = app
        .fork
        .profile_card
        .take()
        .filter(|card| card.still_bound(app))
    else {
        return;
    };
    let mut open = true;
    let mut action = None;
    egui::Window::new("Member profile")
        .id(egui::Id::unique("fork-member-profile"))
        .current_pos(card.position)
        .movable(false)
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                let (avatar, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(36.0), egui::Sense::hover());
                if let Some(member) = super::avatars::member(
                    app, &card.buffer_id, &card.name, card.target.as_deref(),
                ) {
                    super::avatars::paint(app, ui, avatar, &card.buffer_id, member);
                } else {
                    ui.painter().circle_filled(
                        avatar.center(),
                        18.0,
                        ui.visuals().widgets.inactive.bg_fill,
                    );
                    ui.painter().text(
                        avatar.center(),
                        egui::Align2::CENTER_CENTER,
                        card.name.chars().next().unwrap_or('?'),
                        egui::FontId::proportional(18.0),
                        ui.visuals().text_color(),
                    );
                }
                ui.vertical(|ui| {
                    let mut font = egui::TextStyle::Heading.resolve(ui.style());
                    if card.matrix() {
                        font.family =
                            super::text::matrix_chat_family(app.buffer_by_id(&card.buffer_id));
                    }
                    let job = egui::text::LayoutJob::simple(
                        card.name.clone(),
                        font,
                        Color32::PLACEHOLDER,
                        f32::INFINITY,
                    );
                    if let Some(layout) = super::text::layout_name(
                        ui,
                        &job,
                        240.0,
                        card.matrix() && app.emoji_rendering,
                    ) {
                        layout.show(ui, app, &card.name);
                    } else {
                        ui.add(egui::Label::new(job).wrap());
                    }
                    if let Some(target) = &card.target {
                        ui.label(RichText::new(target).monospace());
                    }
                    if !card.role.is_empty() {
                        ui.label(&card.role);
                    }
                });
            });
            if card.matrix() && !card.profile_available(app) {
                ui.label("Profile unavailable in this room");
            }
            ui.horizontal_wrapped(|ui| {
                action = buttons(app, ui, &card);
            });
        });
    if let Some(action) = action {
        act(app, ctx, &card, action);
    } else if open {
        app.fork.profile_card = Some(card);
    }
}

fn command_target(target: &str) -> bool {
    !target
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || matches!(ch, '"' | '\\'))
}

fn matrix_query_target(target: &str) -> bool {
    valid_user_id(target) && command_target(target)
}

fn buttons(app: &WeeChatApp, ui: &mut Ui, card: &Card) -> Option<Action> {
    [
        ("Copy ID", Action::Copy),
        ("Mention", Action::Mention),
        ("Whois", Action::Whois),
        ("Open direct chat", Action::Query),
    ]
    .into_iter()
    .find_map(|(label, action)| {
        let enabled = card.target.as_deref().is_some_and(|target| match action {
            Action::Whois => card.command_target(target) && card.profile_available(app),
            Action::Query => card.command_target(target),
            Action::Mention => card.can_mention(app),
            Action::Copy => true,
        });
        ui.add_enabled(enabled, egui::Button::new(label))
            .clicked()
            .then_some(action)
    })
}

pub(crate) fn act(app: &mut WeeChatApp, ctx: &Context, card: &Card, action: Action) {
    let Some(target) = card.target.as_deref().filter(|_| card.still_bound(app)) else {
        return;
    };
    match action {
        Action::Copy => ctx.copy_text(target.to_owned()),
        Action::Whois if card.command_target(target) => {
            if card.profile_available(app) {
                let source = app
                    .fork
                    .matrix
                    .parent_room(&card.buffer_id)
                    .map_or_else(|| card.buffer_id.clone(), |(id, _)| id.into());
                app.send_command_to_buffer(&source, &format!("/whois {target}"));
            } else {
                app.local_info(&card.buffer_id, "Profile unavailable in this room");
            }
        }
        Action::Query if card.command_target(target) => {
            arm_query(app, &card.buffer_id, card.query_scope(), target);
            app.pending_buffer_switch = None;
            app.send_command_to_buffer(&card.buffer_id, &format!("/query {target}"));
        }
        Action::Mention if card.can_mention(app) => {
            let candidate = card.matrix().then(|| {
                identity::roster(&app.fork.matrix, &card.buffer_id)
                    .and_then(|room| {
                        mentions::candidates(room)
                            .into_iter()
                            .find(|candidate| candidate.user_id.as_deref() == Some(target))
                    })
                    .unwrap_or_else(|| Candidate {
                        name: target.into(),
                        user_id: Some(target.into()),
                        label: target.into(),
                    })
            });
            if let Source::Matrix(_, Some(key)) = &card.source {
                if let (Some(candidate), Some(thread)) = (
                    candidate,
                    app.fork
                        .thread
                        .as_mut()
                        .filter(|thread| thread.key() == key),
                ) {
                    if !thread.draft.is_empty() && !thread.draft.ends_with(char::is_whitespace) {
                        thread.draft.push(' ');
                    }
                    let end = thread.draft.len();
                    let cursor = mentions::Draft::default().accept(
                        &mut thread.draft,
                        None,
                        end..end,
                        &candidate,
                    );
                    if let Some(id) = thread.composer_id {
                        set_cursor(ctx, id, cursor);
                        ctx.memory_mut(|memory| memory.request_focus(id));
                    }
                    app.fork.thread_mention_picker.close(|_| true);
                    ctx.request_repaint();
                }
                return;
            }
            if app.selected_buffer_id.as_deref() != Some(&card.buffer_id) {
                app.select_buffer(card.buffer_id.clone());
            }
            let input_id = super::composer::input_id(app, input_id());
            let separator =
                !app.input_text.is_empty() && !app.input_text.ends_with(char::is_whitespace);
            if let Some(candidate) = candidate {
                let scope = mentions::scope(&app.fork.matrix, Some(&card.buffer_id));
                if separator {
                    let end = CharIndex(app.input_text.chars().count());
                    mentions::DraftText::new(
                        &mut app.input_text,
                        &mut app.fork.mention_draft,
                        scope.clone(),
                    )
                    .insert_text(" ", end);
                }
                let cursor = app.input_text.len();
                let cursor = app.fork.mention_draft.accept(
                    &mut app.input_text,
                    scope,
                    cursor..cursor,
                    &candidate,
                );
                set_cursor(ctx, input_id, cursor);
            } else {
                if separator {
                    app.input_text.push(' ');
                }
                let separator = if app.input_text.is_empty() { ": " } else { " " };
                app.input_text.push_str(target);
                app.input_text.push_str(separator);
                set_cursor(ctx, input_id, app.input_text.chars().count());
            }
            app.focus_input = true;
        }
        Action::Whois | Action::Query | Action::Mention => {}
    }
}

enum QueryScope {
    Matrix(ConnId, String),
    Irc(String, String),
}

pub struct PendingQuery {
    source: String,
    scope: QueryScope,
    target: String,
    started: Instant,
    existing: HashSet<RoomKey>,
}

const QUERY_WINDOW: Duration = Duration::from_secs(30);

fn arm_query(app: &mut WeeChatApp, source: &str, scope: QueryScope, target: &str) {
    if !app
        .client_for_buffer(source)
        .is_some_and(|(client, _)| client.is_connected())
    {
        return;
    }
    let existing = match &scope {
        QueryScope::Matrix(conn, account) => app
            .buffers
            .iter()
            .filter_map(|buffer| matrix_key(app, buffer, conn, account))
            .collect(),
        QueryScope::Irc(..) => HashSet::new(),
    };
    app.fork.pending_query = Some(PendingQuery {
        scope,
        source: source.into(),
        target: target.into(),
        started: Instant::now(),
        existing,
    });
}

/// Drop state as soon as the captured nick leaves. IRC also removes a nick
/// before adding its replacement on rename.
pub(crate) fn nick_removing(app: &mut WeeChatApp, buffer_id: &str, nick: &str) {
    if app.fork.profile_card.as_ref().is_some_and(|card| {
        !card.matrix()
            && card.buffer_id == buffer_id
            && card
                .target
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(nick))
    }) {
        app.fork.profile_card = None;
    }
}

pub(crate) fn roster_replaced(app: &mut WeeChatApp, buffer_id: &str, nicks: &[Nick]) {
    let Some(card) = app
        .fork
        .profile_card
        .as_ref()
        .filter(|card| !card.matrix() && card.buffer_id == buffer_id)
    else {
        return;
    };
    if !nicks.iter().any(|nick| {
        card.target
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case(&nick.name))
    }) {
        app.fork.profile_card = None;
    }
}

pub(crate) fn close(app: &mut WeeChatApp, matches: impl Fn(&str) -> bool) {
    if app
        .fork
        .profile_card
        .as_ref()
        .is_some_and(|card| matches(&card.buffer_id))
    {
        app.fork.profile_card = None;
    }
    if app
        .fork
        .pending_query
        .as_ref()
        .is_some_and(|query| matches(&query.source))
    {
        app.fork.pending_query = None;
    }
    app.fork.mention_picker.close(&matches);
    app.fork.thread_mention_picker.close(&matches);
    app.fork.mention_draft.close(matches);
}

fn query_scope(app: &WeeChatApp, buffer_id: &str) -> Option<QueryScope> {
    if let Some(meta) = app.fork.matrix.buffer(buffer_id) {
        let (conn, _) = buffer_id.split_once('/')?;
        return Some(QueryScope::Matrix(conn.into(), meta.server.clone()?));
    }
    let Source::Irc {
        connection,
        network,
        ..
    } = Source::from_buffer(app, app.buffer_by_id(buffer_id)?)?
    else {
        return None;
    };
    Some(QueryScope::Irc(connection, network))
}

struct IrcQuery<'a> {
    nick: &'a str,
    offset: usize,
    network: Option<&'a str>,
    switch: bool,
}

fn irc_query(args: &str) -> Option<IrcQuery<'_>> {
    // These are the spaces WeeChat's parser sees after the relay flattens input.
    let separator = [' ', '\r', '\n', '\0'];
    let argument = |rest: &str| rest.find(separator).unwrap_or(rest.len());
    let mut rest = args.trim_start_matches(separator);
    let mut network = None;
    let mut switch = true;
    while !rest.is_empty() {
        let (word, tail) = rest.split_at(argument(rest));
        let tail = tail.trim_start_matches(separator);
        match word {
            "-noswitch" => {
                switch = false;
                rest = tail;
            }
            "-server" => {
                let (server, tail) = tail.split_at(argument(tail));
                network = Some(server);
                rest = tail.trim_start_matches(separator);
            }
            nick => {
                return Some(IrcQuery {
                    nick,
                    offset: args.len() - rest.len(),
                    network,
                    switch,
                })
            }
        }
    }
    None
}

pub fn track_switch(app: &mut WeeChatApp, command: &str) {
    app.fork.pending_query = None;
    if command.starts_with("/query ") {
        if let Some(id) = app.selected_buffer_id.clone() {
            let wire = wire_query(app, &id, command);
            let args = wire.strip_prefix("/query ").unwrap();
            match query_scope(app, &id) {
                Some(scope @ QueryScope::Matrix(..)) => {
                    app.pending_buffer_switch = None;
                    if matrix_query_target(args.trim()) {
                        arm_query(app, &id, scope, args.trim());
                    }
                    return;
                }
                Some(QueryScope::Irc(connection, network)) => {
                    app.pending_buffer_switch = None;
                    if let Some(query) =
                        irc_query(args).filter(|query| query.switch && valid_irc_nick(query.nick))
                    {
                        let network = query.network.map_or(network, str::to_owned);
                        arm_query(app, &id, QueryScope::Irc(connection, network), query.nick);
                    }
                    return;
                }
                None if app.fork.matrix.buffer(&id).is_some() => {
                    app.pending_buffer_switch = None;
                    return;
                }
                None => {}
            }
        }
    }
}

pub(crate) fn wire_query<'a>(app: &WeeChatApp, buffer_id: &str, text: &'a str) -> Cow<'a, str> {
    let Some(args) = text.strip_prefix("/query ") else {
        return Cow::Borrowed(text);
    };
    let Some(scope) = query_scope(app, buffer_id) else {
        return Cow::Borrowed(text);
    };
    if matches!(scope, QueryScope::Matrix(..)) {
        if let Some(id) = args
            .trim()
            .strip_prefix('"')
            .and_then(|args| args.strip_suffix('"'))
        {
            if matrix_query_target(id) {
                return Cow::Owned(format!("/query {id}"));
            }
        }
    } else if let Some(query) = irc_query(args) {
        if let Some(nick) = query
            .nick
            .strip_prefix('"')
            .and_then(|nick| nick.strip_suffix('"'))
            .filter(|nick| valid_irc_nick(nick))
        {
            let start = "/query ".len() + query.offset;
            let end = start + query.nick.len();
            return Cow::Owned(format!("{}{nick}{}", &text[..start], &text[end..]));
        }
    }
    Cow::Borrowed(text)
}

pub(super) fn resolve_query(app: &mut WeeChatApp, ctx: &Context) {
    let Some(pending) = app.fork.pending_query.as_ref() else {
        return;
    };
    let remaining = QUERY_WINDOW.saturating_sub(pending.started.elapsed());
    let done = remaining.is_zero();
    let found = match &pending.scope {
        QueryScope::Matrix(conn, account) => {
            let own = app.fork.matrix.own_mxid(conn, account);
            app.buffers
                .iter()
                .filter_map(|buffer| {
                    let key = matrix_key(app, buffer, conn, account)?;
                    if crate::fork::matrix::upgrades::usable_target(app, &buffer.id).is_some() {
                        return None;
                    }
                    let own = own?;
                    let members = app
                        .fork
                        .matrix
                        .buffer(&buffer.id)?
                        .active_dm_members
                        .as_ref()?;
                    let exact = own != pending.target
                        && members.iter().any(|id| id == own)
                        && members.contains(&pending.target);
                    let fresh = !pending.existing.contains(&key);
                    (exact && (fresh || done)).then_some((fresh, buffer))
                })
                .max_by_key(|(fresh, buffer)| {
                    (
                        *fresh,
                        buffer.messages.back().map(|line| line.timestamp),
                        std::cmp::Reverse(buffer.number),
                    )
                })
                .map(|(_, buffer)| buffer)
        }
        QueryScope::Irc(connection, network) => app.buffers.iter().find(|buffer| {
            buffer.kind == "private"
                && buffer.plugin == "irc"
                && buffer
                    .id
                    .split_once('/')
                    .is_some_and(|(conn, _)| conn == connection)
                && buffer.server.eq_ignore_ascii_case(network)
                && buffer.name.eq_ignore_ascii_case(&pending.target)
        }),
    };
    if let Some(buffer) = found {
        let id = buffer.id.clone();
        app.fork.pending_query = None;
        app.select_buffer(id);
    } else if done {
        let matrix = matches!(pending.scope, QueryScope::Matrix(..));
        app.fork.pending_query = None;
        if matrix {
            if let Some(id) = app.selected_buffer_id.clone() {
                app.local_info(&id, "Direct chat opens in WeeChat. No verified two-member buffer is available here.");
            }
        }
    } else {
        ctx.request_repaint_after(remaining);
    }
}

fn matrix_key(app: &WeeChatApp, buffer: &Buffer, conn: &ConnId, account: &str) -> Option<RoomKey> {
    if buffer.kind != "private" || buffer.id.split_once('/')?.0 != conn.0 {
        return None;
    }
    let meta = app.fork.matrix.buffer(&buffer.id)?;
    if meta.is_thread() || meta.server.as_deref() != Some(account) {
        return None;
    }
    meta.room_key(conn)
}

#[cfg(test)]
pub(crate) fn expire_query(app: &mut WeeChatApp) {
    app.fork.pending_query.as_mut().unwrap().started -= QUERY_WINDOW;
}
