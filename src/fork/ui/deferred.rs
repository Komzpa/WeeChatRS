use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, Weak},
};

use crate::ui::app::{BackendType, WeeChatApp};

#[derive(Default)]
pub struct State {
    buffers: RefCell<HashMap<String, Arc<()>>>,
    share: Option<(String, tokio::task::AbortHandle)>,
    pub(crate) np_results: Destinations,
    pub(crate) sysinfo_results: Destinations,
    pub(crate) share_results: Destinations,
}

impl State {
    pub(super) fn has_pending(&self) -> bool {
        self.buffers.borrow().values().any(|token| Arc::weak_count(token) != 0)
    }
}

pub(crate) fn relay_buffer(app: &WeeChatApp, id: &str) -> bool {
    id.split_once('/').is_some_and(|(prefix, _)| {
        app.connections.iter().any(|connection| {
            connection.prefix == prefix && connection.backend_type == BackendType::WeeChat
        })
    })
}

pub(crate) const CHANGED: &str = "The original relay buffer closed, changed, or reconnected.";

#[derive(Clone)]
pub(crate) struct Destination {
    id: String,
    relay: Option<(Option<u64>, Weak<()>)>,
    buffer: Option<(String, i32)>,
    matrix_account: Option<std::sync::Arc<str>>,
}

impl Destination {
    pub fn capture(app: &WeeChatApp, id: String) -> Self {
        let relay = relay_buffer(app, &id).then(|| {
            let generation = id
                .split_once('/')
                .and_then(|(prefix, _)| app.fork.matrix.input_session(prefix));
            let mut buffers = app.fork.deferred.buffers.borrow_mut();
            buffers.retain(|_, token| Arc::weak_count(token) != 0);
            let token = Arc::downgrade(buffers.entry(id.clone()).or_default());
            (generation, token)
        });
        let buffer = relay.as_ref().and_then(|_| app.buffer_by_id(&id))
            .map(|buffer| (buffer.full_name.clone(), buffer.number));
        let matrix_account = app.fork.matrix.buffer(&id).and_then(|meta| meta.account_mxid.clone());
        Self { id, relay, buffer, matrix_account }
    }

    pub(crate) fn relay_token(&self) -> Option<(u64, Weak<()>)> {
        let (generation, token) = self.relay.as_ref()?;
        Some(((*generation)?, token.clone()))
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn current(&self, app: &WeeChatApp) -> bool {
        self.relay.as_ref().is_none_or(|(generation, token)| {
            token.strong_count() != 0
                && generation.is_some()
                && self.buffer.as_ref().is_some_and(|(name, number)| {
                    app.buffer_by_id(&self.id).is_some_and(|buffer| {
                        buffer.full_name == *name && buffer.number == *number
                    })
                })
                && app
                    .client_for_buffer(&self.id)
                    .is_some_and(|(client, _)| client.matrix_input_session() == *generation)
        })
    }

    pub fn matrix_account_changed(&self, app: &WeeChatApp) -> bool {
        app.fork.matrix.buffer(&self.id).is_some_and(|meta| meta.account_mxid != self.matrix_account)
    }

    pub fn issue(&self, app: &WeeChatApp) -> Option<&'static str> {
        (!self.current(app)).then_some(CHANGED)
    }

    pub fn issue_at(&self, app: &WeeChatApp, id: &str) -> Option<&'static str> {
        (self.id != id || !self.current(app)).then_some(CHANGED)
    }
}

pub fn captured_issue(app: &WeeChatApp, destination: Option<&Destination>, id: &str) -> Option<&'static str> {
    destination.map_or(Some(CHANGED), |destination| destination.issue_at(app, id))
}

pub fn validate_paste_queue(app: &mut WeeChatApp, destination: &Destination, id: &str) -> bool {
    if destination.issue_at(app, id).is_none() {
        return true;
    }
    app.paste_error = Some("The rest of the paste wasn't sent: disconnected".to_string());
    app.paste_queue = None;
    false
}

pub fn show_issue(ui: &mut egui::Ui, issue: Option<&str>) {
    if let Some(reason) = issue {
        ui.colored_label(ui.visuals().error_fg_color, reason);
    }
}

pub fn paste_action(app: &mut WeeChatApp, destination: &Destination, active: bool, join: bool) -> bool {
    if !active {
        return true;
    }
    if let Some(reason) = destination.issue(app).or_else(|| {
        (join && app.selected_buffer_id.as_deref() != Some(destination.id()))
            .then_some("Select the original conversation before pasting into its draft.")
    }) {
        app.paste_error = Some(reason.into());
        return false;
    }
    true
}

#[derive(Default, Clone)]
pub(crate) struct Destinations(Arc<Mutex<VecDeque<Destination>>>);

impl Destinations {
    fn take_current(&self, app: &WeeChatApp) -> bool {
        self.0.lock().unwrap().pop_front().is_some_and(|destination| destination.current(app))
    }
}

/// Tags completions in send order, including failures whose upstream payload has no ID.
pub(crate) struct CompletionSender<T> {
    tx: tokio::sync::mpsc::UnboundedSender<T>,
    destinations: Destinations,
    destination: Destination,
}

impl<T> CompletionSender<T> {
    pub(crate) fn new(
        app: &WeeChatApp,
        tx: tokio::sync::mpsc::UnboundedSender<T>,
        destinations: &Destinations,
        id: &str,
    ) -> Self {
        Self {
            tx,
            destinations: destinations.clone(),
            destination: Destination::capture(app, id.to_owned()),
        }
    }

    pub(crate) fn send(self, result: T) -> Result<(), tokio::sync::mpsc::error::SendError<T>> {
        let mut queue = self.destinations.0.lock().unwrap();
        self.tx.send(result)?;
        queue.push_back(self.destination);
        Ok(())
    }
}

pub(crate) fn np_ready(app: &WeeChatApp) -> bool {
    app.fork.deferred.np_results.take_current(app)
}

pub(crate) fn sysinfo_ready(app: &WeeChatApp) -> bool {
    app.fork.deferred.sysinfo_results.take_current(app)
}

pub(crate) fn share_ready(app: &mut WeeChatApp) -> bool {
    if !app.fork.deferred.share_results.take_current(app) {
        return false;
    }
    app.fork.deferred.share = None;
    true
}

pub fn track_share(app: &mut WeeChatApp, id: String, task: tokio::task::JoinHandle<()>) {
    if relay_buffer(app, &id) {
        app.fork.deferred.share = Some((id, task.abort_handle()));
    }
}

pub fn invalidate(app: &mut WeeChatApp, affected: impl Fn(&str) -> bool) {
    let mut cancelled = false;
    app.fork.deferred.buffers.get_mut().retain(|id, token| {
        let remove = affected(id);
        cancelled |= remove && Arc::weak_count(token) != 0;
        !remove
    });
    let stale = |id: &str| affected(id) && relay_buffer(app, id);
    let modal = app
        .pending_paste
        .as_ref()
        .is_some_and(|paste| stale(paste.destination.id()));
    let queue = app
        .paste_queue
        .as_ref()
        .is_some_and(|paste| stale(paste.destination.id()));
    if modal {
        app.pending_paste = None;
        app.paste_share_upload = None;
    }
    if queue {
        app.paste_queue = None;
    }
    let share = app
        .fork
        .deferred
        .share
        .as_ref()
        .is_some_and(|(id, _)| affected(id));
    if share {
        if let Some((_, task)) = app.fork.deferred.share.take() {
            task.abort();
        }
        if let Some(progress) = app.file_share_progress.take() {
            progress.cancel();
        }
        app.file_share_uploading = false;
        app.remove_paste_upload();
    }
    if cancelled || modal || queue || share {
        app.paste_error = Some(
            "The original relay buffer closed or reconnected. Pending actions were cancelled."
                .into(),
        );
    }
}
