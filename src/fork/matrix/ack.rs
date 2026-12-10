use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
    time::{Duration, Instant},
};

use crate::{relay::models::WeeChatResponse, ui::app::WeeChatApp};

const PREFIX: &str = "_fork_input:";
const ECHO_WINDOW: Duration = Duration::from_secs(120);

use super::{
    keys::{RoomKey, ThreadKey},
    meta::{tags, LineMeta},
};

pub struct Ack {
    pub id: String,
    result: Mutex<Option<Result<(), String>>>,
    pub disconnected: AtomicBool,
    pub written: AtomicBool,
    echo: Mutex<Option<Echo>>,
    echoed: AtomicBool,
}

impl Ack {
    pub fn resolve(&self, result: Result<(), String>) {
        *self.result.lock().unwrap() = Some(result);
    }

    pub(super) fn take(&self) -> Option<Result<(), String>> {
        self.result.lock().unwrap().take()
    }

    pub(super) fn confirmed_by_echo(&self) -> bool {
        self.echoed.load(Ordering::Acquire)
    }
}

#[derive(PartialEq, Eq)]
struct Conversation {
    room: RoomKey,
    thread: Option<ThreadKey>,
}

impl Conversation {
    fn resolve(app: &WeeChatApp, buffer: &str) -> Option<Self> {
        let (prefix, _) = buffer.split_once('/')?;
        let conn = prefix.into();
        let meta = app.fork.matrix.buffer(buffer)?;
        Some(Self {
            room: meta.room_key(&conn)?,
            thread: if meta.is_thread() { Some(meta.thread_key(&conn)?) } else { None },
        })
    }
}

pub(super) struct Echo {
    conversation: Conversation,
    sender: String,
    lines: Vec<String>,
    started: chrono::DateTime<chrono::Utc>,
    expires: Instant,
    event: Option<(String, String, usize)>,
}

fn plain(text: &str) -> String {
    crate::ui::ansi::ANSIParser::parse(text).into_iter()
        .map(|span| span.text).collect::<String>().trim_end().to_owned()
}

impl Echo {
    pub(super) fn capture(app: &WeeChatApp, id: &str, body: &str) -> Option<Self> {
        let conversation = Conversation::resolve(app, id)?;
        let sender = app.fork.matrix.own_mxid(&conversation.room.conn, &conversation.room.account)?.to_owned();
        let lines: Vec<_> = body.lines().map(plain).collect();
        if lines.is_empty() {
            return None;
        }
        Some(Self {
            conversation, sender, lines,
            started: chrono::Utc::now(),
            expires: Instant::now() + ECHO_WINDOW,
            event: None,
        })
    }

    fn matches(&mut self, event_id: &str, row: &str, text: &str) -> bool {
        let index = self.event.as_ref().map_or(0, |(event, previous_row, count)| {
            if event == event_id && previous_row != row { *count } else { 0 }
        });
        if self.lines.get(index).is_some_and(|expected| expected == text) {
            self.event = Some((event_id.to_owned(), row.to_owned(), index + 1));
            index + 1 == self.lines.len()
        } else {
            self.event = None;
            false
        }
    }
}

pub fn observe(
    app: &WeeChatApp,
    buffer: &str,
    row: &str,
    message: Option<&str>,
    object: &serde_json::Map<String, serde_json::Value>,
) {
    let waiting = app.fork.input_responses.0.borrow();
    if waiting.is_empty() {
        return;
    }
    let Some(conversation) = Conversation::resolve(app, buffer) else { return; };
    let Some(date) = object.get("date").and_then(serde_json::Value::as_str)
        .and_then(|date| chrono::DateTime::parse_from_rfc3339(date).ok()) else { return; };
    let Some(message) = message.or_else(|| {
        app.buffer_by_id(buffer)?.messages.iter().find(|line| line.id == row)
            .map(|line| line.plain_message.as_str())
    }) else { return; };
    if !object.get("tags").is_some_and(|raw| tags(raw).any(|tag| tag == "matrix_text")) {
        return;
    }
    let mut meta = LineMeta::decode(object);
    let (Some(event), Some(sender)) = (meta.event_id.take(), meta.sender.take()) else { return; };
    if !meta.self_msg || meta.redacted || meta.is_history_control()
        || meta.reply.as_ref().is_some_and(|reply| reply.kind != super::meta::ReplyKind::Inline)
    {
        return;
    }
    let text = plain(message);
    for pending in waiting.values() {
        let Some(ack) = pending.ack.upgrade() else { continue; };
        if !ack.written.load(Ordering::Acquire) {
            continue;
        }
        let mut echo = ack.echo.lock().unwrap();
        let Some(candidate) = echo.as_mut() else { continue; };
        if candidate.conversation == conversation && candidate.sender == sender
            && Instant::now() <= candidate.expires
            && date.timestamp() >= candidate.started.timestamp()
            && date <= chrono::Utc::now() + chrono::Duration::seconds(5)
            && candidate.matches(&event, row, &text)
        {
            *echo = None;
            ack.echoed.store(true, Ordering::Release);
            break;
        }
    }
}

struct Waiting {
    conn: String,
    generation: u64,
    ack: Weak<Ack>,
}

#[derive(Default)]
pub struct Responses(RefCell<HashMap<String, Waiting>>);

impl Responses {
    pub(super) fn expect(&self, conn: &str, generation: u64, echo: Option<Echo>) -> Arc<Ack> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("{PREFIX}{}", NEXT.fetch_add(1, Ordering::Relaxed));
        let ack = Arc::new(Ack {
            id: id.clone(),
            result: Mutex::new(None),
            disconnected: AtomicBool::new(false),
            written: AtomicBool::new(false),
            echo: Mutex::new(echo),
            echoed: AtomicBool::new(false),
        });
        let mut pending = self.0.borrow_mut();
        pending.retain(|_, waiting| waiting.ack.strong_count() != 0);
        pending.insert(
            id,
            Waiting {
                conn: conn.into(),
                generation,
                ack: Arc::downgrade(&ack),
            },
        );
        ack
    }

    pub fn disconnect(&mut self, conn: &str) {
        self.0.get_mut().retain(|_, waiting| {
            let Some(ack) = waiting.ack.upgrade() else { return false; };
            if waiting.conn == conn {
                ack.disconnected.store(true, Ordering::Release);
            }
            true
        });
    }
}

pub fn receive(app: &mut WeeChatApp, conn: &str, response: &WeeChatResponse) -> bool {
    let (Some(id), Some(code)) = (response.request_id.as_deref(), response.code) else {
        return false;
    };
    if !id.starts_with(PREFIX) {
        return false;
    }
    let pending = app.fork.input_responses.0.get_mut();
    if pending.get(id).is_some_and(|waiting| {
        waiting.conn == conn && app.fork.matrix.input_session(conn) == Some(waiting.generation)
    }) {
        if let Some(ack) = pending.remove(id).and_then(|waiting| waiting.ack.upgrade()) {
            let result = if (200..300).contains(&code) {
                Ok(())
            } else {
                Err(response
                    .message
                    .clone()
                    .or_else(|| {
                        response
                            .body
                            .as_ref()?
                            .get("error")?
                            .as_str()
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| format!("WeeChat rejected the input (code {code}).")))
            };
            ack.resolve(result);
        }
    }
    true
}
