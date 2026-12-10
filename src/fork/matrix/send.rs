use std::{borrow::Cow, sync::{atomic::Ordering, Arc}, time::{Duration, Instant}};

use crate::ui::app::WeeChatApp;

use tokio::sync::oneshot::error::TryRecvError;

use super::{
    keys::RoomKey,
    upload::{send_exact_input, InputReceipt},
};

pub const UNCONFIRMED: &str =
    "WeeChat did not confirm the input. It was possibly sent. Your draft was kept. Press Send again to retry.";
pub const UNAVAILABLE: &str = "Waiting for the original Matrix conversation.";
pub const REPLACED: &str = "This Matrix room has been replaced. Your draft was kept.";

pub enum Body<'a> {
    Room(&'a str),
    Reply(&'a str),
    Thread,
    Semantic(&'a str),
}

pub fn available(app: &WeeChatApp, room: &RoomKey, id: &str) -> Result<(), &'static str> {
    let parent = app.fork.matrix.room_buffer(room).ok_or(UNAVAILABLE)?;
    if app.selected_buffer_id.as_deref() != Some(parent) {
        return Err(UNAVAILABLE);
    }
    if [parent, id].iter().any(|id| super::upgrades::is_replaced(app, id)) {
        return Err(REPLACED);
    }
    app.client_for_buffer(id)
        .filter(|(client, _)| client.is_connected())
        .map(|_| ())
        .ok_or(UNAVAILABLE)
}

pub struct Pending {
    pub text: String,
    receipt: Option<InputReceipt>,
    ack: Arc<super::ack::Ack>,
    deadline: Instant,
    unconfirmed: bool,
}

impl Pending {
    #[cfg(test)]
    pub(crate) fn expire_confirmation(&mut self) {
        self.deadline = Instant::now();
    }

    pub fn is_waiting(&self) -> bool {
        !self.unconfirmed
    }

    pub fn poll(&mut self) -> Option<Result<(), String>> {
        if let Some(result) = self.ack.take() {
            return Some(result);
        }
        if self.unconfirmed {
            return self.ack.confirmed_by_echo().then_some(Ok(()));
        }
        if let Some(receipt) = &mut self.receipt {
            match receipt.try_recv() {
                Ok(Ok(())) => self.receipt = None,
                Ok(Err(error)) => return Some(Err(error.to_string())),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Closed) => return Some(Err("The relay disconnected while sending. Your draft was kept.".into())),
            }
        }
        if self.ack.disconnected.load(Ordering::Acquire) || Instant::now() >= self.deadline {
            self.unconfirmed = self.receipt.is_none() || self.ack.written.load(Ordering::Acquire);
            if self.unconfirmed && self.ack.confirmed_by_echo() {
                return Some(Ok(()));
            }
            let reason = if self.unconfirmed {
                UNCONFIRMED
            } else {
                "The relay disconnected or timed out before sending. Your draft was kept."
            };
            return Some(Err(reason.into()));
        }
        None
    }
}

pub fn dispatch(
    app: &WeeChatApp,
    room: &RoomKey,
    id: &str,
    body: Body<'_>,
    text: &str,
) -> Result<Pending, String> {
    if text.trim().is_empty() && !matches!(body, Body::Room(_)) {
        return Err("Enter a message before sending.".into());
    }
    available(app, room, id)?;
    if text.contains(['\r', '\0']) && !matches!(body, Body::Room(_)) {
        return Err("This draft contains a character the relay cannot safely send.".into());
    }
    let multiline = app
        .fork
        .matrix
        .buffer(id)
        .is_some_and(|meta| meta.multiline_input);
    let input: Cow<'_, str> = match body {
        Body::Room(command) => command.replace(['\r', '\n', '\0'], " ").into(),
        Body::Reply(_) if text.contains('\n') && !multiline => {
            return Err("This relay buffer cannot send a multiline Matrix reply.".into());
        }
        Body::Reply(event) if text.split(' ').any(|word| word == "--") => {
            format!("/reply -- {event} {text}").into()
        }
        Body::Reply(event) => format!("/reply {event} {text}").into(),
        Body::Thread if text.contains('\n') && !multiline => {
            return Err("This relay buffer cannot send a multiline thread message.".into());
        }
        Body::Thread if text.split('\n').any(is_command) => {
            return Err(
                "WeeChat commands cannot be sent from the thread composer. Your draft was kept."
                    .into(),
            );
        }
        Body::Thread => text.into(),
        Body::Semantic(command) => command.into(),
    };
    let generation = app
        .fork
        .matrix
        .input_session(&room.conn.0)
        .ok_or(UNAVAILABLE)?;
    let echo_body = match body {
        Body::Room(command) => (!is_command(command)).then_some(input.as_ref()),
        Body::Reply(_) | Body::Thread => Some(text),
        Body::Semantic(_) => Some(text),
    };
    let echo = echo_body.and_then(|body| super::ack::Echo::capture(app, id, body));
    let ack = app.fork.input_responses.expect(&room.conn.0, generation, echo);
    let receipt = send_exact_input(app, id, generation, &input, Some(ack.clone()))
        .map_err(|error| error.to_string())?;
    Ok(Pending::new(text, receipt, ack))
}

pub(crate) fn dispatch_relay(
    app: &WeeChatApp,
    destination: &crate::fork::ui::deferred::Destination,
    wire: &str,
    text: &str,
) -> Result<Pending, String> {
    let stale = super::upload::InputError::Stale;
    let id = destination.id();
    let (conn, _) = id.split_once('/').ok_or_else(|| stale.to_string())?;
    let (generation, target) = destination.relay_token().ok_or_else(|| stale.to_string())?;
    let ack = app.fork.input_responses.expect(conn, generation, None);
    let input = wire.replace(['\r', '\n', '\0'], " ");
    let receipt = super::upload::queue_exact_input(app, id, generation, target, &input, Some(ack.clone()))
        .map_err(|error| error.to_string())?;
    Ok(Pending::new(text, receipt, ack))
}

impl Pending {
    fn new(text: &str, receipt: InputReceipt, ack: Arc<super::ack::Ack>) -> Self {
        Self {
            text: text.to_owned(),
            receipt: Some(receipt),
            ack,
            deadline: Instant::now() + Duration::from_secs(35),
            unconfirmed: false,
        }
    }
}
// WeeChat's core-string.c, string_input_for_buffer, with the default
// command character. Each line ends at the first newline for this check.
fn is_command(line: &str) -> bool {
    let Some(rest) = line.strip_prefix('/') else {
        return false;
    };
    if rest.starts_with([' ', '*']) {
        return false;
    }
    rest.find(['/', ' '])
        .is_none_or(|index| rest.as_bytes()[index] != b'/')
}
