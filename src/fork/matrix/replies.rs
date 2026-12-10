use super::{
    keys::{EventKey, RoomKey},
    send::{self, Body},
};
use crate::fork::ui::{composer::Intercept, row::MenuTarget};
use crate::ui::app::WeeChatApp;

pub struct ReplyTarget {
    room: RoomKey,
    event: EventKey,
    pub sender: String,
    pub preview: String,
    error: Option<String>,
    pending: Option<send::Pending>,
}

impl ReplyTarget {
    pub fn from_row(app: &WeeChatApp, row: &MenuTarget) -> Option<Self> {
        let event = row.event.as_ref()?;
        let store = &app.fork.matrix;
        let meta = store.buffer(&row.buffer_id)?;
        if meta.is_thread() || store.event_key(&row.buffer_id, &row.line_id).as_ref() != Some(event)
        {
            return None;
        }
        let room = meta.room_key(&event.conn)?;
        let line = app
            .buffer_by_id(&row.buffer_id)?
            .messages
            .iter()
            .find(|line| line.id == row.line_id)?;
        Some(Self {
            room,
            event: event.clone(),
            sender: super::identity::author_label(store, &row.buffer_id, line),
            preview: line.plain_message.clone(),
            error: None,
            pending: None,
        })
    }

    fn destination<'a>(&self, app: &'a WeeChatApp) -> Result<&'a str, &'static str> {
        let store = &app.fork.matrix;
        let selected = store.room_buffer(&self.room).ok_or(send::UNAVAILABLE)?;
        send::available(app, &self.room, selected)?;
        store
            .event_lines(&self.event)
            .any(|(id, line)| {
                id == selected && store.line(id, line).is_some_and(|meta| !meta.redacted)
            })
            .then_some(selected)
            .ok_or(send::UNAVAILABLE)
    }

    pub fn is_sending(&self) -> bool {
        self.pending.as_ref().is_some_and(send::Pending::is_waiting)
    }

    pub fn reason<'a>(&'a self, app: &WeeChatApp) -> Option<&'a str> {
        if self.is_sending() {
            return Some("Sending Matrix reply…");
        }
        self.error.as_deref().filter(|reason| *reason == send::UNCONFIRMED).or_else(|| self.destination(app).err()).or(self
            .error
            .as_deref()
            .filter(|reason| *reason != send::UNAVAILABLE && *reason != send::REPLACED))
    }
}

pub fn pre_send(app: &mut WeeChatApp, message: &str) -> Intercept {
    let Some(reply) = &app.fork.reply else {
        return Intercept::Pass;
    };
    if reply.is_sending() {
        return Intercept::Handled;
    }
    let result = reply
        .destination(app)
        .map_err(str::to_owned)
        .and_then(|id| {
            send::dispatch(
                app,
                &reply.room,
                id,
                Body::Reply(&reply.event.event_id),
                message,
            )
        });
    let reply = app.fork.reply.as_mut().unwrap();
    match result {
        Ok(pending) => {
            reply.pending = Some(pending);
            reply.error = None;
        }
        Err(reason) => reply.error = Some(reason),
    }
    tick(app, None);
    Intercept::Handled
}

pub fn tick(app: &mut WeeChatApp, ctx: Option<&egui::Context>) {
    let Some(reply) = &mut app.fork.reply else {
        return;
    };
    let Some(pending) = &mut reply.pending else {
        return;
    };
    match pending.poll() {
        Some(Ok(())) => {
            let text = reply.pending.take().unwrap().text;
            let destination = app.fork.matrix.room_buffer(&reply.room).map(str::to_owned);
            if app.input_text == text {
                app.input_text.clear();
                app.fork.mention_draft.reset();
                app.completion = None;
                app.history_index = None;
                app.fork.reply = None;
            }
            app.record_history(text);
            app.typing_submitted = true;
            if let Some(id) = destination {
                crate::fork::ui::send_reveal::follow_room(app, &id);
            }
        }
        Some(Err(reason)) => {
            if pending.is_waiting() {
                reply.pending = None;
            }
            reply.error = Some(reason);
        }
        None if pending.is_waiting() => {
            if let Some(ctx) = ctx {
                ctx.request_repaint_after(std::time::Duration::from_millis(500));
            }
        }
        None => {}
    }
}
use std::collections::HashMap;

use crate::fork::matrix::meta::{LineMeta, ReplyKind};
use crate::relay::models::Line;

#[derive(Default)]
pub struct ReplyProjection {
    rows: HashMap<String, ProjectedReply>,
    anchors: HashMap<String, String>,
}

pub struct ProjectedReply {
    pub title: String,
    pub quotes: Vec<String>,
    pub orphaned: bool,
    pub target_event: Option<String>,
}

#[derive(Default)]
struct EventReply<'a> {
    body: Option<&'a str>,
    context: Vec<&'a str>,
    header: Option<&'a str>,
    sender: Option<String>,
    target: Option<String>,
    quotes: Vec<&'a str>,
}

impl ReplyProjection {
    /// The caller supplies exactly the lines the timeline is about to render.
    /// Group by the responding event, even when rows are noncontiguous.
    pub fn new<'a, 'm>(
        lines: impl IntoIterator<Item = &'a Line>,
        metadata: impl Fn(&Line) -> Option<&'m LineMeta>,
    ) -> Self {
        let mut projection = Self::default();
        let mut events: HashMap<&str, EventReply<'_>> = HashMap::new();
        for line in lines {
            let Some(meta) = metadata(line) else { continue };
            if let Some(event) = meta.event_id.as_deref() {
                events.entry(event).or_default().add(line, meta);
            } else if meta.reply.is_some() {
                let mut context = EventReply::default();
                context.add(line, meta);
                projection.attach(context);
            }
        }
        for event in events.into_values() {
            projection.attach(event);
        }
        projection
    }

    fn attach(&mut self, event: EventReply<'_>) {
        let Some(&first) = event.context.first() else {
            return;
        };
        let anchor = event.body.unwrap_or(first);
        let title = if let Some(sender) = event.sender {
            format!("Reply to {sender}")
        } else if let Some(header) = event.header {
            header.trim_end_matches(':').to_owned()
        } else if let Some(target) = &event.target {
            format!("Reply to {target}")
        } else {
            "Reply".into()
        };

        self.rows.insert(
            anchor.to_owned(),
            ProjectedReply {
                title,
                quotes: event.quotes.into_iter().map(str::to_owned).collect(),
                orphaned: event.body.is_none(),
                target_event: event.target,
            },
        );
        self.anchors.extend(
            event
                .context
                .into_iter()
                .filter(|&id| id != anchor)
                .map(|id| (id.to_owned(), anchor.to_owned())),
        );
    }

    pub fn card(&self, line: &Line) -> Option<&ProjectedReply> {
        self.rows.get(line.id.as_str())
    }

    pub fn hides(&self, line: &Line) -> bool {
        self.anchors.contains_key(line.id.as_str())
    }

    pub fn grouping_predecessor<'a>(&self, line: &'a Line) -> Option<&'a Line> {
        self.card(line).is_none_or(|card| !card.orphaned).then_some(line)
    }

    pub fn anchor_for<'b>(&'b self, id: &'b str) -> &'b str {
        self.anchors.get(id).map(String::as_str).unwrap_or(id)
    }
}

impl<'a> EventReply<'a> {
    fn add(&mut self, line: &'a Line, meta: &LineMeta) {
        let Some(reply) = meta
            .reply
            .as_ref()
            .filter(|reply| reply.kind != ReplyKind::Inline)
        else {
            self.body.get_or_insert(&line.id);
            return;
        };
        self.context.push(&line.id);
        if self.sender.is_none() {
            self.sender = reply.sender.clone();
        }
        if self.target.is_none() {
            self.target = reply.event_id.clone();
        }
        match reply.kind {
            ReplyKind::Header => {
                self.header.get_or_insert(&line.plain_message);
            }
            ReplyKind::Quote => {
                let text = line.plain_message.strip_prefix("> ").unwrap_or(&line.plain_message);
                self.quotes.push(text);
            }
            ReplyKind::Inline => {}
        }
    }
}
