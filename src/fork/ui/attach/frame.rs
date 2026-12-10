use std::path::PathBuf;

use crate::{
    fork::matrix::keys::{RoomKey, ThreadKey},
    ui::app::WeeChatApp,
};

const CHANGED: &str = "The displayed conversation changed. Try again in the current chat.";

#[derive(PartialEq, Eq)]
struct Room {
    id: String,
    key: Option<RoomKey>,
    matrix: bool,
    generation: Option<u64>,
}

impl Room {
    fn selected(app: &WeeChatApp) -> Option<Self> {
        let id = app.selected_buffer_id.as_ref()?;
        Some(Self {
            id: id.clone(),
            key: app.fork.matrix.room_identity(id),
            matrix: app.fork.matrix.buffer(id).is_some(),
            generation: id
                .split_once('/')
                .and_then(|(prefix, _)| app.fork.matrix.input_session(prefix)),
        })
    }
}

#[derive(Default)]
struct Display {
    room: Option<Room>,
    thread: Option<ThreadKey>,
}

#[derive(Default)]
pub(super) struct State {
    previous: Display,
    painted: Display,
    pending: Option<(Option<ThreadKey>, Work)>,
    opened_preview: bool,
    active: bool,
}

pub(super) enum Work {
    Attach(String, Vec<PathBuf>),
    Confirm,
}

pub(crate) fn begin(app: &mut WeeChatApp) {
    let state = &mut app.fork.attachments.frame;
    state.previous = std::mem::take(&mut state.painted);
    state.active = true;
}

pub(super) fn paint_room(app: &mut WeeChatApp) {
    app.fork.attachments.frame.painted.room = Room::selected(app);
}

pub(super) fn paint_thread(app: &mut WeeChatApp, key: &ThreadKey) {
    app.fork.attachments.frame.painted.thread = Some(key.clone());
}

pub(crate) fn room_changed(app: &WeeChatApp) -> bool {
    let state = &app.fork.attachments.frame;
    let previous = &state.previous.room;
    let current = Room::selected(app);
    state.active
        && (previous.as_ref().is_some_and(|room| room.matrix)
            || current.as_ref().is_some_and(|room| room.matrix))
        && *previous != current
}

/// The painted composer can accept its first deliberate send. Preserve the
/// previous identity check when an action could have targeted a different room.
pub(crate) fn composer_route_changed(app: &WeeChatApp) -> bool {
    if !room_changed(app) {
        return false;
    }
    let frame = &app.fork.attachments.frame;
    let current = Room::selected(app);
    if frame.painted.room != current {
        return true;
    }
    match (&frame.previous.room, current) {
        (None, Some(_)) => false,
        (Some(previous), Some(current)) if previous.key.is_some() => previous.key != current.key,
        _ => true,
    }
}

pub(crate) fn reject_stale_paste(app: &mut WeeChatApp, ctx: &egui::Context) {
    if !room_changed(app) {
        return;
    }
    let old = app.fork.attachments.frame.previous.room.as_ref();
    let id = crate::ui::input::input_id();
    let id = old
        .and_then(|room| room.key.as_ref())
        .map_or(id, |key| id.with(key));
    let addressed = super::super::edit_menu::discard_addressed_paste(ctx, id);
    let raw = ctx.input_mut(|input| {
        let count = input.events.len();
        input
            .events
            .retain(|event| !matches!(event, egui::Event::PasteImage(_)));
        input.events.len() != count
    });
    if raw || addressed {
        app.fork.attachments.rejection = Some(CHANGED.into());
    }
}

pub(super) fn refuse_room_change(app: &mut WeeChatApp) -> bool {
    if room_changed(app) {
        app.fork.attachments.rejection = Some(CHANGED.into());
        true
    } else {
        false
    }
}

pub(super) fn queue(
    app: &mut WeeChatApp,
    thread: Option<ThreadKey>,
    work: impl FnOnce() -> Work,
) -> bool {
    if !app.fork.attachments.frame.active {
        return false;
    }
    if refuse(app, thread.as_ref()) {
        return true;
    }
    let state = &mut app.fork.attachments.frame;
    if state.pending.is_none() {
        state.pending = Some((thread, work()));
    }
    true
}

pub(super) fn refuse(app: &mut WeeChatApp, thread: Option<&ThreadKey>) -> bool {
    if refuse_room_change(app) {
        return true;
    }
    let state = &app.fork.attachments.frame;
    if state.active && thread.is_some_and(|key| state.previous.thread.as_ref() != Some(key)) {
        app.fork.attachments.rejection = Some(CHANGED.into());
        return true;
    }
    false
}

pub(super) fn preview_opened(app: &mut WeeChatApp) {
    let state = &mut app.fork.attachments.frame;
    state.opened_preview = state.active;
}

pub fn finish(app: &mut WeeChatApp, ctx: &egui::Context) {
    let pending = app.fork.attachments.frame.pending.take();
    let changed = room_changed(app);
    let opened_preview = std::mem::take(&mut app.fork.attachments.frame.opened_preview);
    if changed && opened_preview {
        app.fork.attachments.clipboard = None;
        app.fork.attachments.rejection = Some(CHANGED.into());
        ctx.request_repaint();
    }
    app.fork.attachments.frame.active = false;
    let Some((thread, work)) = pending else {
        return;
    };
    if changed
        || thread
            .as_ref()
            .is_some_and(|key| super::super::side_panel::thread_attachment_target(app) != Some(key))
    {
        app.fork.attachments.rejection = Some(CHANGED.into());
    } else {
        match work {
            Work::Attach(id, paths) => {
                super::start(app, &id, &paths);
            }
            Work::Confirm => super::send_clipboard(app),
        }
    }
    ctx.request_repaint();
}
