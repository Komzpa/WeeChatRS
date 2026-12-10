use crate::{fork::matrix::upload::RelaySession, relay::backend::BackendEvent, ui::app::WeeChatApp};

use std::{
    cell::RefCell,
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};

const ROUTE_PREFIX: &str = "\0fork-event:";

// The upstream forwarder receives only its route string. Transfer its context
// once at construction, before spawning the task.
thread_local! {
    static FORWARDER_CONTEXT: RefCell<Option<egui::Context>> = const { RefCell::new(None) };
}

#[derive(Default)]
pub(crate) struct Routes(HashMap<String, Route>);

struct Route {
    id: u64,
    session: RelaySession,
}

pub(crate) fn register(
    app: &mut WeeChatApp,
    prefix: &str,
    session: Option<RelaySession>,
    ctx: &egui::Context,
) -> String {
    FORWARDER_CONTEXT.set(Some(ctx.clone()));
    let Some(session) = session else {
        return prefix.to_owned();
    };
    static NEXT_ROUTE: AtomicU64 = AtomicU64::new(1);
    let id = NEXT_ROUTE.fetch_add(1, Ordering::Relaxed);
    let route = format!("{ROUTE_PREFIX}{id}/{prefix}");
    app.fork.event_routes.0.retain(|prefix, _| app.connections.iter().any(|conn| conn.prefix == *prefix));
    app.fork.event_routes.0.insert(prefix.to_owned(), Route { id, session });
    route
}

pub(crate) fn take_context() -> Option<egui::Context> {
    FORWARDER_CONTEXT.take()
}

pub(crate) fn event_prefix(app: &WeeChatApp, route: String, event: &BackendEvent) -> Option<String> {
    let Some(token) = route.strip_prefix(ROUTE_PREFIX) else {
        return Some(route);
    };
    let (id, prefix) = token.split_once('/')?;
    let source = app.fork.event_routes.0.get(prefix)?;
    if id.parse::<u64>().ok()? != source.id {
        return None;
    }
    accepts_event(app, prefix, Some(&source.session), event).then(|| prefix.to_owned())
}

fn accepts_event(app: &WeeChatApp, prefix: &str, session: Option<&RelaySession>, event: &BackendEvent) -> bool {
    let Some(session) = session else {
        return true;
    };
    let current = app.connections.iter().find(|conn| conn.prefix == prefix);
    if !current
        .and_then(|conn| conn.client.relay_event_session())
        .is_some_and(|current| session.same_handle(current))
    {
        return false;
    }
    let generation = match event {
        BackendEvent::_WeeChat(response) => response.socket_generation,
        BackendEvent::_WeeChatSocket(generation) => Some(*generation),
        _ => None,
    };
    generation.is_none_or(|generation| session.current(true) == Some(generation))
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) struct EventSource {
    prefix: String,
    session: Option<RelaySession>,
}

#[cfg(test)]
impl EventSource {
    pub(crate) fn new(prefix: String, session: Option<RelaySession>) -> Self {
        Self { prefix, session }
    }
}

#[cfg(test)]
pub(crate) fn dispatch(app: &mut WeeChatApp, source: EventSource, event: BackendEvent) {
    if accepts_event(app, &source.prefix, source.session.as_ref(), &event) {
        app.handle_event(&source.prefix, event);
    }
}

pub(crate) fn stamp_response(
    mut response: crate::relay::models::WeeChatResponse,
    generation: u64,
) -> crate::relay::models::WeeChatResponse {
    response.socket_generation = Some(generation);
    response
}

#[cfg(test)]
pub(crate) fn forward_response(
    tx: &tokio::sync::mpsc::UnboundedSender<BackendEvent>,
    response: crate::relay::models::WeeChatResponse,
    generation: u64,
) {
    let _ = tx.send(BackendEvent::_WeeChat(stamp_response(response, generation)));
}

pub(crate) fn wake_forwarder(ctx: Option<&egui::Context>) {
    if let Some(ctx) = ctx {
        ctx.request_repaint();
    }
}

pub fn wake(ctx: &egui::Context, changed: bool) {
    if changed {
        ctx.request_repaint();
    }
}
