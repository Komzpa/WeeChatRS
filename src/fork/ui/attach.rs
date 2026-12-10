use std::{
    collections::HashSet,
    future::Future,
    path::PathBuf,
    sync::Arc,
    sync::Weak,
    time::{Duration, Instant},
};

use serde_json::{Map, Value};
use tokio::sync::oneshot::{self, error::TryRecvError};

use crate::{
    fork::matrix::{
        keys::{ConnId, RoomKey, ThreadKey},
        meta::{LineMeta, MediaKind},
        upload::{
            Attachment, InputError, InputReceipt, RelayBatch, UploadControl, UPLOAD_IDLE_TIMEOUT,
        },
    },
    ui::app::WeeChatApp,
};

use super::composer::Intercept;

mod frame;
pub use frame::finish as finish_frame;
pub(crate) use frame::{begin as begin_frame, reject_stale_paste, composer_route_changed};

enum Destination {
    Room(RoomKey),
    Thread(ThreadKey),
}

impl Destination {
    fn resolve<'a>(&self, matrix: &'a crate::fork::matrix::meta::MatrixStore) -> Option<&'a str> {
        match self {
            Self::Room(key) => matrix.room_buffer(key),
            Self::Thread(key) => matrix.thread_buffer(key),
        }
    }
}

pub struct Target {
    destination: Destination,
    buffer_id: String,
    raw_id: i64,
    session: u64,
    guard: Weak<()>,
    label: String,
    own_mxid: Option<String>,
    parent: Option<String>,
}

impl Target {
    pub fn capture(app: &WeeChatApp, buffer_id: &str) -> Result<Self, String> {
        let matrix = &app.fork.matrix;
        let replaced = |id| crate::fork::matrix::upgrades::is_replaced(app, id);
        if replaced(buffer_id) || matrix.parent_room(buffer_id).is_some_and(|(parent, _)| replaced(parent)) {
            return Err(crate::fork::matrix::send::REPLACED.into());
        }
        let guard = matrix.chat_target(buffer_id).ok_or("This buffer does not advertise native Matrix uploads.")?;
        Self::capture_with_guard(app, buffer_id, guard)
    }

    fn capture_with_guard(app: &WeeChatApp, buffer_id: &str, guard: Weak<()>) -> Result<Self, String> {
        let matrix = &app.fork.matrix;
        let meta = matrix
            .buffer(buffer_id)
            .filter(|meta| meta.upload_v1)
            .ok_or("This buffer does not advertise native Matrix uploads.")?;
        let (conn, raw) = buffer_id.split_once('/').ok_or("Invalid relay buffer.")?;
        let conn = ConnId::from(conn);
        let destination = if meta.is_thread() {
            meta.thread_key(&conn).map(Destination::Thread)
        } else {
            meta.room_key(&conn).map(Destination::Room)
        }
        .ok_or("The Matrix destination is unavailable.")?;
        let buffer = app
            .buffer_by_id(buffer_id)
            .filter(|_| destination.resolve(matrix) == Some(buffer_id))
            .ok_or("The Matrix destination is unavailable or ambiguous.")?;
        let session = app
            .client_for_buffer(buffer_id)
            .and_then(|(client, _)| client.matrix_input_session())
            .filter(|generation| matrix.input_session(&conn.0) == Some(*generation))
            .ok_or("Reconnect to the WeeChat relay before attaching a file.")?;
        Ok(Self {
            destination,
            buffer_id: buffer_id.to_owned(),
            raw_id: raw.parse().map_err(|_| "Invalid relay buffer ID.")?,
            session,
            guard,
            label: buffer.full_name.clone(),
            own_mxid: meta
                .server
                .as_deref()
                .and_then(|account| matrix.own_mxid(&conn, account))
                .map(str::to_owned),
            parent: matrix.parent_room(buffer_id).map(|(id, _)| id.to_owned()),
        })
    }

    fn validate(&self, app: &WeeChatApp) -> Result<(), String> {
        let current = Self::capture(app, &self.buffer_id)?;
        if self.guard.strong_count() == 0 {
            return Err("The Matrix destination changed or the relay reconnected.".into());
        }
        if self.session != current.session || self.own_mxid != current.own_mxid {
            return Err("The Matrix account or relay connection changed.".into());
        }
        Ok(())
    }

    fn matches_thread_echo(&self, app: &WeeChatApp, buffer_id: &str) -> bool {
        let Destination::Thread(origin) = &self.destination else { return false };
        let Some((prefix, _)) = buffer_id.split_once('/') else { return false };
        if prefix != origin.conn.0 {
            return false;
        }
        let matrix = &app.fork.matrix;
        let Some(meta) = matrix.buffer(buffer_id) else { return false };
        let Some(current) = meta.thread_key(&origin.conn) else { return false };
        let same_account = current.account == origin.account && current.own_mxid == origin.own_mxid;
        let exact_route = current == *origin
            || (meta.continuation_source_room_id.as_ref() == Some(&origin.room_id)
                && meta.continuation_source_thread_root.as_ref() == Some(&origin.thread_root));
        if !same_account || !exact_route || matrix.thread_buffer(&current) != Some(buffer_id) {
            return false;
        }
        let generation = matrix.input_session(prefix);
        generation.is_some()
            && app.client_for_buffer(buffer_id).is_some_and(|(client, _)| client.matrix_input_session() == generation)
            && match self.own_mxid.as_deref() {
                Some(own) => matrix.own_mxid(&origin.conn, &origin.account) == Some(own),
                None => generation == Some(self.session),
            }
    }
}

struct Prepared {
    id: String,
    name: String,
    kind: MediaKind,
    commands: Vec<String>,
}

impl Prepared {
    fn new(attachment: Attachment) -> Result<Self, String> {
        let id = format!("gui-{:032x}", rand::random::<u128>());
        let commands = attachment.commands(&id)?;
        Ok(Self {
            id,
            name: attachment.name,
            kind: if attachment.mime.starts_with("image/") {
                MediaKind::Image
            } else {
                MediaKind::File
            },
            commands,
        })
    }
}

type Preparation = Result<Option<Prepared>, String>;

enum Stage {
    Preparing(oneshot::Receiver<Preparation>),
    Sending(InputReceipt, Echo, Arc<UploadControl>),
    Submitted(Echo, Instant),
}

struct Echo {
    appeared: bool,
    name: String,
    kind: MediaKind,
    known_events: HashSet<String>,
}

struct Transfer {
    target: Target,
    stage: Stage,
}

struct Cleanup {
    target: Target,
    upload: Arc<UploadControl>,
    deadline: Instant,
    attempt: Option<(u64, InputReceipt)>,
}

impl Cleanup {
    fn pending(&mut self, app: &WeeChatApp, now: Instant) -> bool {
        if !self.upload.needs_cleanup() || now >= self.deadline {
            return false;
        }
        if let Some((_, receipt)) = &mut self.attempt {
            match receipt.try_recv() {
                Ok(Ok(())) => return false,
                Err(TryRecvError::Empty) => return true,
                _ => {}
            }
        }
        let Some(id) = self.target.destination.resolve(&app.fork.matrix) else {
            return true;
        };
        let Some(guard) = app.fork.matrix.relay_target(id) else {
            return true;
        };
        let Ok(current) = Target::capture_with_guard(app, id, guard) else {
            return true;
        };
        if self.target.own_mxid != current.own_mxid
            || self
                .attempt
                .as_ref()
                .is_some_and(|(session, _)| *session == current.session)
        {
            return true;
        }
        if let Some((client, _)) = app.client_for_buffer(id) {
            let (batch, receipt) = RelayBatch::input(
                current.session,
                current.raw_id,
                current.guard,
                self.upload.cancel_command(),
            );
            if client.queue_matrix_input(batch) {
                self.attempt = Some((current.session, receipt));
            }
        }
        true
    }
}

struct ClipboardDraft {
    target: Target,
    image: Arc<egui::ColorImage>,
    texture: egui::TextureHandle,
}

#[derive(Default)]
pub struct State {
    ctx: egui::Context,
    pub(super) thread_composer: Option<(egui::Id, ThreadKey)>,
    stale_thread_focus: bool,
    clipboard: Option<ClipboardDraft>,
    transfer: Option<Transfer>,
    cleanup: Vec<Cleanup>,
    outcome: Option<Result<String, String>>,
    rejection: Option<String>,
    frame: frame::State,
}

/// Route an attachment at the point where the destination is captured.
pub fn start(app: &mut WeeChatApp, buffer_id: &str, paths: &[PathBuf]) -> Intercept {
    start_with_picker(app, buffer_id, paths, async {
        rfd::AsyncFileDialog::new().pick_file().await.map(|file| file.path().to_path_buf())
    })
}

pub(in crate::fork) fn start_with_picker(
    app: &mut WeeChatApp,
    buffer_id: &str,
    paths: &[PathBuf],
    pick: impl Future<Output = Option<PathBuf>> + Send + 'static,
) -> Intercept {
    let Some(meta) = app.fork.matrix.buffer(buffer_id) else {
        return Intercept::Pass;
    };
    let thread = buffer_id.split_once('/').and_then(|(conn, _)| meta.thread_key(&conn.into()));
    if frame::queue(app, thread, || frame::Work::Attach(buffer_id.to_owned(), paths.to_vec())) {
        return Intercept::Handled;
    }
    let result = (|| {
        let target = Target::capture(app, buffer_id)?;
        if paths.len() > 1 {
            return Err("Drop one file at a time to upload to Matrix.".into());
        }
        let path = paths.first().cloned();
        prepare(app, target, async move {
            let path = match path {
                Some(path) => path,
                None => {
                    let Some(path) = pick.await else {
                        return Ok(None);
                    };
                    path
                }
            };
            tokio::task::spawn_blocking(move || Prepared::new(Attachment::read(&path)?).map(Some))
                .await
                .map_err(|error| format!("Could not prepare the attachment: {error}"))?
        })
    })();
    if let Err(error) = result {
        app.fork.attachments.rejection = Some(error);
    }
    Intercept::Handled
}

fn thread_buffer<'a>(app: &'a WeeChatApp, key: &ThreadKey) -> Result<&'a str, &'static str> {
    use crate::fork::matrix::{send, threads};
    let buffer = threads::resolve(app, key)
        .ok_or("The Matrix thread is unavailable for attachments.")?;
    send::available(app, &key.room_key(), &buffer.id)?;
    Ok(&buffer.id)
}

pub(super) fn start_thread(app: &mut WeeChatApp, key: &ThreadKey, paths: &[PathBuf]) {
    match thread_buffer(app, key).map(str::to_owned) {
        Ok(buffer) => {
            start(app, &buffer, paths);
        }
        Err(reason) => app.fork.attachments.rejection = Some(reason.into()),
    }
}

fn prepare(
    app: &mut WeeChatApp,
    target: Target,
    work: impl Future<Output = Preparation> + Send + 'static,
) -> Result<(), String> {
    if app.fork.attachments.transfer.is_some() || app.fork.attachments.clipboard.is_some() {
        return Err("A Matrix attachment is already in progress.".into());
    }
    let (tx, rx) = oneshot::channel();
    app.fork.attachments.outcome = None;
    app.fork.attachments.transfer = Some(Transfer {
        target,
        stage: Stage::Preparing(rx),
    });
    let ctx = app.fork.attachments.ctx.clone();
    tokio::spawn(async move {
        if tx.send(work.await).is_ok() {
            ctx.request_repaint();
        }
    });
    Ok(())
}

impl State {
    pub(in crate::fork) fn with_context(ctx: egui::Context) -> Self {
        Self { ctx, ..Self::default() }
    }

    pub fn in_progress(&self) -> bool {
        self.clipboard.is_some() || self.transfer.is_some()
    }
}

const STALE_THREAD: &str = "The thread composer is no longer available for attachments.";

fn thread_composer(app: &WeeChatApp) -> Option<(egui::Id, ThreadKey)> {
    // The widget can still own focus on the frame when its parent changes.
    app.fork.thread.as_ref()
        .and_then(|thread| Some((thread.composer_id?, thread.key().clone())))
        .or_else(|| app.fork.attachments.thread_composer.clone())
}

pub(super) fn refuse_stale_thread_paste(app: &mut WeeChatApp, ctx: &egui::Context) {
    app.fork.attachments.stale_thread_focus = false;
    let Some((id, key)) = thread_composer(app) else { return };
    if super::side_panel::thread_attachment_target(app) == Some(&key) {
        return;
    }
    let addressed = super::edit_menu::discard_addressed_paste(ctx, id);
    let focused = ctx.memory(|memory| memory.has_focus(id));
    app.fork.attachments.stale_thread_focus = focused;
    let raw = focused && ctx.input_mut(|input| {
        let before = input.events.len();
        input.events.retain(|event| !matches!(event, egui::Event::Paste(_) | egui::Event::PasteImage(_)));
        before != input.events.len()
    });
    if addressed || raw {
        app.fork.attachments.rejection = Some(STALE_THREAD.into());
    }
}

fn owned_thread(app: &WeeChatApp, ctx: &egui::Context) -> Option<Result<ThreadKey, &'static str>> {
    if app.fork.attachments.stale_thread_focus {
        return Some(Err(STALE_THREAD));
    }
    let (id, key) = thread_composer(app)?;
    if !ctx.memory(|memory| memory.has_focus(id)) {
        return None;
    }
    Some(if super::side_panel::thread_attachment_target(app) == Some(&key) {
        Ok(key)
    } else {
        Err(STALE_THREAD)
    })
}

#[cfg(test)]
pub fn open_picker(app: &mut WeeChatApp, ctx: &egui::Context, room_buffer: String) {
    if !claim_picker(app, ctx) {
        app.start_upload(room_buffer, None);
    }
}

pub fn claim_picker(app: &mut WeeChatApp, ctx: &egui::Context) -> bool {
    match owned_thread(app, ctx) {
        Some(Ok(key)) => start_thread(app, &key, &[]),
        Some(Err(reason)) => app.fork.attachments.rejection = Some(reason.into()),
        None => return frame::refuse_room_change(app),
    }
    true
}

pub fn unclaimed_drop(
    app: &mut WeeChatApp,
    ctx: &egui::Context,
    files: Vec<egui::DroppedFileHandle>,
) -> Vec<egui::DroppedFileHandle> {
    if !files.is_empty() && reject_drop(app, ctx, app.file_share_uploading) {
        Vec::new()
    } else {
        files
    }
}

pub fn reject_drop(app: &mut WeeChatApp, ctx: &egui::Context, upstream_busy: bool) -> bool {
    if let Some(target) = owned_thread(app, ctx) {
        let key = match target {
            Ok(key) => key,
            Err(reason) => {
                app.fork.attachments.rejection = Some(reason.into());
                return true;
            }
        };
        let paths = ctx.input(|i| i.raw.dropped_files.iter()
            .map(|file| file.path().to_path_buf()).collect::<Vec<_>>());
        if paths.iter().any(|path| path.as_os_str().is_empty()) {
            app.fork.attachments.rejection = Some("The drop did not provide a local file path.".into());
        } else {
            start_thread(app, &key, &paths);
        }
        return true;
    }
    if frame::refuse_room_change(app) {
        return true;
    }
    let matrix = app
        .selected_buffer_id
        .as_deref()
        .is_some_and(|id| app.fork.matrix.buffer(id).is_some());
    if !matrix {
        return upstream_busy;
    }
    let invalid = ctx.input(|i| {
        i.raw
            .dropped_files
            .iter()
            .any(|file| file.path().as_os_str().is_empty())
    });
    if invalid {
        app.fork.attachments.rejection = Some("The drop did not provide a local file path.".into());
        return true;
    }
    if let Some(buffer_id) = app.selected_buffer_id.clone() {
        let paths = ctx.input(|input| input.raw.dropped_files.iter()
            .map(|file| file.path().to_path_buf()).collect::<Vec<_>>());
        start(app, &buffer_id, &paths);
    }
    true
}

fn submit(app: &WeeChatApp, target: &Target, prepared: Prepared) -> Result<Stage, String> {
    let known_events = app
        .buffer_by_id(&target.buffer_id)
        .into_iter()
        .flat_map(|buffer| buffer.messages.iter())
        .filter_map(|line| {
            app.fork
                .matrix
                .line(&target.buffer_id, &line.id)?
                .event_id
                .clone()
        })
        .collect();
    let (sent, rx) = oneshot::channel();
    let upload = Arc::new(UploadControl::new(prepared.id));
    let batch = RelayBatch {
        session: target.session,
        buffer_id: target.raw_id,
        target: target.guard.clone(),
        commands: prepared.commands,
        sent,
        upload: Some(upload.clone()),
        ack: None,
    };
    let (client, _) = app
        .client_for_buffer(&target.buffer_id)
        .ok_or("The relay disconnected.")?;
    if !client.queue_matrix_input(batch) {
        return Err("The relay disconnected before the upload could be queued.".into());
    }
    Ok(Stage::Sending(
        rx,
        Echo {
            appeared: false,
            name: prepared.name,
            kind: prepared.kind,
            known_events,
        },
        upload,
    ))
}

fn advance(app: &WeeChatApp, transfer: &mut Transfer, now: Instant) -> Result<bool, String> {
    let thread = matches!(transfer.target.destination, Destination::Thread(_));
    if !thread || matches!(transfer.stage, Stage::Preparing(_)) {
        transfer.target.validate(app)?;
    }
    match &mut transfer.stage {
        Stage::Preparing(rx) => match rx.try_recv() {
            Ok(Ok(Some(prepared))) => transfer.stage = submit(app, &transfer.target, prepared)?,
            Ok(Ok(None)) => return Ok(false),
            Ok(Err(reason)) => return Err(reason),
            Err(TryRecvError::Closed) => return Err("Attachment preparation stopped.".into()),
            Err(TryRecvError::Empty) => {}
        },
        Stage::Sending(rx, echo, upload) => match rx.try_recv() {
            Ok(Ok(())) => {
                let echo = Echo {
                    appeared: echo.appeared,
                    name: std::mem::take(&mut echo.name),
                    kind: echo.kind,
                    known_events: std::mem::take(&mut echo.known_events),
                };
                transfer.stage = Stage::Submitted(echo, now + Duration::from_secs(90));
            }
            Ok(Err(InputError::Cancelled)) => return Ok(false),
            Ok(Err(reason)) => return Err(reason.to_string()),
            Err(TryRecvError::Closed) => {
                return Err("The connection closed while sending the attachment.".into())
            }
            Err(TryRecvError::Empty) if thread => {
                if let Err(reason) = transfer.target.validate(app) {
                    upload.request_cancel();
                    if !upload.commit_in_flight() {
                        return Err(reason);
                    }
                }
            }
            Err(TryRecvError::Empty) => {}
        },
        Stage::Submitted(echo, deadline) if thread && (echo.appeared || now >= *deadline) => return Ok(false),
        Stage::Submitted(echo, deadline) if now >= *deadline => {
            if echo.appeared {
                return Ok(false);
            }
            return Err("The room did not show a matching attachment within 90 seconds.".into());
        }
        Stage::Submitted(..) => {}
    }
    Ok(true)
}

fn fail(app: &mut WeeChatApp, transfer: Transfer, reason: String, now: Instant) {
    if let Stage::Sending(_, _, upload) = transfer.stage {
        upload.request_cancel();
        if upload.needs_cleanup() {
            app.fork.attachments.cleanup.push(Cleanup {
                target: transfer.target,
                upload,
                deadline: now + UPLOAD_IDLE_TIMEOUT,
                attempt: None,
            });
        }
    }
    app.fork.attachments.outcome = Some(Err(reason));
}

pub fn tick(app: &mut WeeChatApp, ctx: &egui::Context) {
    let now = Instant::now();
    if let Some(mut transfer) = app.fork.attachments.transfer.take() {
        match advance(app, &mut transfer, now) {
            Ok(true) => {
                match &transfer.stage {
                    Stage::Preparing(_) => {} // The picker or worker wakes the UI.
                    Stage::Sending(..) => ctx.request_repaint_after(Duration::from_millis(500)),
                    Stage::Submitted(_, deadline) => ctx.request_repaint_after(*deadline - now),
                }
                app.fork.attachments.transfer = Some(transfer);
            }
            Ok(false) if matches!(transfer.stage, Stage::Sending(..)) => {
                app.fork.attachments.outcome = Some(Ok(InputError::Cancelled.to_string()));
            }
            Ok(false) if matches!(transfer.stage, Stage::Submitted(Echo { appeared: false, .. }, _)) => {
                app.fork.attachments.outcome = Some(Ok("Attachment sent, not confirmed.".into()));
            }
            Ok(false) => {}
            Err(reason) => fail(app, transfer, reason, now),
        }
    }
    let mut cleanup = std::mem::take(&mut app.fork.attachments.cleanup);
    cleanup.retain_mut(|entry| entry.pending(app, now));
    if !cleanup.is_empty() {
        ctx.request_repaint_after(Duration::from_millis(500));
    }
    app.fork.attachments.cleanup = cleanup;
    if let Some(reason) = app.fork.attachments.rejection.clone() {
        egui::Window::new("Attachment")
            .id(egui::Id::unique("matrix-attachment-feedback"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -56.0))
            .show(ctx, |ui| {
                ui.label(reason);
                if ui.small_button("Dismiss").clicked() {
                    app.fork.attachments.rejection = None;
                }
            });
    }
}

/// The editor's normal paste path continues to own text, including multiline
/// text and clipboard offers that carry both text and an image.
pub fn paste(app: &mut WeeChatApp, ctx: &egui::Context, input_id: egui::Id) -> Intercept {
    if !app.selected_buffer_id.as_deref().is_some_and(|id| crate::fork::buffer_kind::matrix_buffer(&app.fork.matrix, id)) {
        return Intercept::Pass;
    }
    paste_into(app, ctx, input_id, None)
}

pub(super) fn paste_thread(
    app: &mut WeeChatApp,
    ctx: &egui::Context,
    input_id: egui::Id,
    key: &ThreadKey,
) {
    paste_into(app, ctx, input_id, Some(key));
}

fn paste_into(
    app: &mut WeeChatApp,
    ctx: &egui::Context,
    input_id: egui::Id,
    thread: Option<&ThreadKey>,
) -> Intercept {
    if !ctx.memory(|memory| memory.has_focus(input_id)) {
        return Intercept::Pass;
    }
    let (image, has_text) = ctx.input_mut(|input| {
        let mut image = None;
        let mut has_text = false;
        input.events.retain(|event| match event {
            egui::Event::Paste(text) => {
                has_text |= !text.is_empty();
                true
            }
            egui::Event::PasteImage(pixels) => {
                image.get_or_insert_with(|| pixels.clone());
                false
            }
            _ => true,
        });
        (image, has_text)
    });
    let Some(image) = image.filter(|_| !has_text) else {
        return Intercept::Pass;
    };
    if frame::refuse(app, thread) {
        return Intercept::Handled;
    }
    let result = (|| {
        if app.fork.attachments.clipboard.is_some() || app.fork.attachments.transfer.is_some() {
            return Err("Finish or cancel the current Matrix attachment first.".into());
        }
        let id = match thread {
            Some(key) => thread_buffer(app, key)?,
            None => app.selected_buffer_id.as_deref()
                .ok_or("Select a Matrix chat before pasting an image.")?,
        };
        let target = Target::capture(app, id)?;
        let [width, height] = image.size;
        if width == 0
            || height == 0
            || width
                .checked_mul(height)
                .filter(|count| *count <= 16_777_216)
                != Some(image.pixels.len())
        {
            return Err("The clipboard image is empty or larger than 16 megapixels.".into());
        }
        let stride = width.div_ceil(256).max(height.div_ceil(160));
        let thumbnail = if stride == 1 {
            image.as_ref().clone()
        } else {
            let pixels = (0..height)
                .step_by(stride)
                .flat_map(|y| {
                    image.pixels[y * width..][..width]
                        .iter()
                        .step_by(stride)
                        .copied()
                })
                .collect();
            egui::ColorImage::new([width.div_ceil(stride), height.div_ceil(stride)], pixels)
        };
        let texture = ctx.load_texture("clipboard attachment", thumbnail, Default::default());
        app.fork.attachments.clipboard = Some(ClipboardDraft {
            target,
            image,
            texture,
        });
        frame::preview_opened(app);
        Ok(())
    })();
    if let Err(reason) = result {
        app.fork.attachments.rejection = Some(reason);
    }
    ctx.request_repaint();
    Intercept::Handled
}

fn send_clipboard(app: &mut WeeChatApp) {
    let Some(ClipboardDraft { target, image, .. }) = app.fork.attachments.clipboard.take() else {
        return;
    };
    let result = target.validate(app).and_then(|()| {
        prepare(app, target, async move {
            tokio::task::spawn_blocking(move || {
                use image::ImageEncoder;
                let rgba: Vec<u8> = image
                    .pixels
                    .iter()
                    .flat_map(|pixel| pixel.to_srgba_unmultiplied())
                    .collect();
                let mut bytes = Vec::new();
                image::codecs::png::PngEncoder::new(&mut bytes)
                    .write_image(
                        &rgba,
                        image.size[0] as u32,
                        image.size[1] as u32,
                        image::ExtendedColorType::Rgba8,
                    )
                    .map_err(|error| format!("Could not encode the clipboard image: {error}"))?;
                Prepared::new(Attachment {
                    name: "clipboard.png".into(),
                    mime: "image/png",
                    bytes,
                })
                .map(Some)
            })
            .await
            .map_err(|error| format!("Could not prepare the clipboard image: {error}"))?
        })
    });
    if let Err(reason) = result {
        app.fork.attachments.outcome = Some(Err(reason));
    }
}

pub(super) fn room_clipboard_open(app: &WeeChatApp) -> bool {
    let active_thread = super::side_panel::thread_attachment_target(app);
    app.fork.attachments.clipboard.as_ref().is_some_and(|draft| {
        match &draft.target.destination {
            Destination::Thread(key) => Some(key) != active_thread,
            Destination::Room(_) => true,
        }
    })
}

pub fn strip(app: &mut WeeChatApp, ui: &mut egui::Ui) {
    frame::paint_room(app);
    let active_thread = super::side_panel::thread_attachment_target(app).cloned();
    strip_destination(app, ui, None, active_thread.as_ref());
}

pub(super) fn strip_thread(app: &mut WeeChatApp, ui: &mut egui::Ui, thread: &ThreadKey) {
    frame::paint_thread(app, thread);
    strip_destination(app, ui, Some(thread), None);
}

fn strip_destination(
    app: &mut WeeChatApp,
    ui: &mut egui::Ui,
    composer: Option<&ThreadKey>,
    active_thread: Option<&ThreadKey>,
) {
    let belongs_here = |target: &Target| match (&target.destination, composer) {
        (Destination::Thread(key), Some(composer)) => key == composer,
        (Destination::Thread(key), None) => Some(key) != active_thread,
        (Destination::Room(_), composer) => composer.is_none(),
    };
    if let Some(draft) = app.fork.attachments.clipboard.as_ref()
        .filter(|draft| belongs_here(&draft.target))
    {
        let mut send = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            ui.image(&draft.texture);
            ui.vertical(|ui| {
                ui.label(format!("Paste image into {}", draft.target.label));
                ui.horizontal(|ui| {
                    let label = if composer.is_some() { "Send image" } else { "Send" };
                    send = ui.button(label).clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
        });
        if send {
            let thread = match &draft.target.destination {
                Destination::Room(_) => None,
                Destination::Thread(key) => Some(key.clone()),
            };
            if !frame::queue(app, thread, || frame::Work::Confirm) {
                send_clipboard(app);
            }
        } else if cancel {
            app.fork.attachments.clipboard = None;
        }
    }
    if let Some(transfer) = app.fork.attachments.transfer.as_ref()
        .filter(|transfer| belongs_here(&transfer.target))
    {
        let label = match &transfer.stage {
            Stage::Preparing(_) => format!("Preparing attachment for {}", transfer.target.label),
            Stage::Sending(_, echo, _) => {
                format!("Sending {} to {}", echo.name, transfer.target.label)
            }
            Stage::Submitted(echo, _) if echo.appeared => String::new(),
            Stage::Submitted(echo, _) => format!(
                "Waiting for {} to show {}",
                transfer.target.label, echo.name
            ),
        };
        if !label.is_empty() {
            ui.horizontal(|ui| {
                ui.small(label);
                if let Stage::Sending(_, _, upload) = &transfer.stage {
                    if upload.can_cancel() && ui.small_button("Cancel").clicked() {
                        upload.request_cancel();
                    }
                }
            });
        }
    }
    if let Some(outcome) = app.fork.attachments.outcome.as_ref().filter(|_| composer.is_none()) {
        let label = match outcome {
            Ok(message) => message.clone(),
            Err(error) => format!("Attachment failed: {error}"),
        };
        ui.horizontal(|ui| {
            ui.small(label);
            if ui.small_button("Dismiss").clicked() {
                app.fork.attachments.outcome = None;
            }
        });
    }
}

/// Observe live rows only. The plugin sends no transfer ID in a media echo,
/// so the composer reports the matching room event it actually observed.
pub fn observe(
    app: &mut WeeChatApp,
    buffer_id: &str,
    line_id: &str,
    message: Option<&str>,
    obj: &Map<String, Value>,
) {
    crate::fork::matrix::ack::observe(app, buffer_id, line_id, message, obj);
    let Some(transfer) = &app.fork.attachments.transfer else {
        return;
    };
    let target = &transfer.target;
    let thread_submitted = matches!(target.destination, Destination::Thread(_)) && match &transfer.stage {
        Stage::Submitted(..) => true,
        Stage::Sending(_, _, upload) => upload.committed(),
        Stage::Preparing(_) => false,
    };
    let current = target.validate(app).is_ok();
    let exact_echo = if thread_submitted {
        target.matches_thread_echo(app, buffer_id)
    } else {
        current && buffer_id == target.buffer_id
    };
    if !current && !exact_echo {
        return;
    }
    let echo = match &transfer.stage {
        Stage::Sending(_, echo, _) | Stage::Submitted(echo, _) => echo,
        Stage::Preparing(_) => return,
    };
    let outcome =
        if let Some(error) = message.filter(|message| {
            (exact_echo && message.starts_with("matrix-upload: "))
                || ((exact_echo || (current && target.parent.as_deref() == Some(buffer_id)))
                    && message.starts_with("Failed to upload Matrix attachment: "))
        }) {
            let meta = LineMeta::decode(obj);
            if meta.event_id.is_some()
                || obj
                    .get("tags")
                    .is_some_and(|raw| crate::fork::matrix::meta::tags(raw).next().is_some())
            {
                return;
            }
            Err(error.to_owned())
        } else {
            if !exact_echo {
                return;
            }
            let meta = LineMeta::decode(obj);
            let Some(event_id) = meta.event_id else {
                return;
            };
            if echo.appeared
                || !meta.self_msg
                || target
                    .own_mxid
                    .as_ref()
                    .is_some_and(|own| meta.sender.as_ref() != Some(own))
                || echo.known_events.contains(&event_id)
                || !meta
                    .media
                    .is_some_and(|media| media.name == echo.name && media.kind == echo.kind)
                || app.fork.matrix.line(buffer_id, line_id).is_some_and(|old| {
                    old.event_id.as_ref() == Some(&event_id) && old.media.is_some()
                })
            {
                return;
            }
            Ok(format!(
                "An attachment with this name appeared in {}: {}",
                target.label, echo.name
            ))
        };
    match outcome {
        Err(reason) => {
            if let Some(transfer) = app.fork.attachments.transfer.take() {
                if thread_submitted {
                    app.fork.attachments.outcome = Some(Ok(format!("Attachment sent, not confirmed. {reason}")));
                } else {
                    fail(app, transfer, reason, Instant::now());
                }
            }
        }
        Ok(message) => {
            if let Some(Transfer {
                stage: Stage::Sending(_, echo, _) | Stage::Submitted(echo, _),
                ..
            }) = &mut app.fork.attachments.transfer
            {
                echo.appeared = true;
            }
            app.fork.attachments.outcome = Some(Ok(message));
        }
    }
}

#[cfg(test)]
pub(in crate::fork) mod tests {
    use super::*;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use serde_json::json;
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    };
    use tokio_tungstenite::tungstenite::Message;

    use crate::{
        fork::{matrix::upload::MAX_BYTES, tests::fixtures},
        relay::backend::{BackendClient, BackendEvent},
        ui::app::{BackendType, ConnectionHandle},
    };

    struct FakeRelay {
        tagged: Arc<Mutex<Vec<String>>>,
        session: Arc<AtomicU64>,
        batches: Arc<Mutex<Vec<RelayBatch>>>,
    }

    impl BackendClient for FakeRelay {
        fn connect(&mut self) {}
        fn disconnect(&mut self) {}
        fn send_message(&self, buffer: &str, message: &str) {
            assert_eq!((buffer, message), ("7", "/matrix history"));
        }
        fn fetch_lines(&self, _: &str, _: usize) {}
        fn fetch_tagged_lines(&self, _: &str, _: usize, tag: &str) {
            self.tagged.lock().unwrap().push(tag.to_owned());
        }
        fn fetch_nicks(&self, _: &str) {}
        fn mark_read(&self, _: &str) {}
        fn is_connected(&self) -> bool {
            self.matrix_input_session().is_some()
        }
        fn matrix_input_session(&self) -> Option<u64> {
            let session = self.session.load(Ordering::Relaxed);
            (session != 0).then_some(session)
        }
        fn queue_matrix_input(&self, batch: RelayBatch) -> bool {
            self.batches.lock().unwrap().push(batch);
            true
        }
    }

    pub(in crate::fork) struct Harness {
        pub(in crate::fork) app: WeeChatApp,
        session: Arc<AtomicU64>,
        pub(in crate::fork) tagged: Arc<Mutex<Vec<String>>>,
        pub(in crate::fork) batches: Arc<Mutex<Vec<RelayBatch>>>,
    }

    impl Harness {
        pub(in crate::fork) fn new() -> Self {
            Self::with_context(egui::Context::default())
        }

        pub(in crate::fork) fn with_context(ctx: egui::Context) -> Self {
            let mut app = WeeChatApp::new(&eframe::CreationContext::_new_kittest(ctx));
            let session = Arc::new(AtomicU64::new(5));
            let batches = Arc::new(Mutex::new(Vec::new()));
            let tagged = Arc::new(Mutex::new(Vec::new()));
            Self::add_relay(
                &mut app,
                "relay",
                5,
                session.clone(),
                tagged.clone(),
                batches.clone(),
            );
            let mut other_room = fixtures::live_matrix_room(8);
            other_room["local_variables"]["room_id"] = json!("!other:example.org");
            fixtures::buffers(
                &mut app,
                "relay",
                vec![
                    fixtures::live_matrix_room(7),
                    other_room,
                    fixtures::matrix_thread(9),
                    fixtures::irc_channel(10),
                    json!({
                        "id": 11, "number": 11, "name": "matrix.server.home", "short_name": "home",
                        "local_variables": {"plugin": "matrix", "type": "server", "server": "home", "nick": "@me:example.org"}
                    }),
                ],
            );
            Self {
                app,
                session,
                tagged,
                batches,
            }
        }

        pub(in crate::fork) fn another_relay(
            &mut self,
            prefix: &str,
            socket: u64,
        ) -> Arc<Mutex<Vec<RelayBatch>>> {
            let batches = Arc::new(Mutex::new(Vec::new()));
            Self::add_relay(
                &mut self.app,
                prefix,
                socket,
                Arc::new(AtomicU64::new(socket)),
                Arc::default(),
                batches.clone(),
            );
            batches
        }

        fn add_relay(
            app: &mut WeeChatApp,
            prefix: &str,
            socket: u64,
            session: Arc<AtomicU64>,
            tagged: Arc<Mutex<Vec<String>>>,
            batches: Arc<Mutex<Vec<RelayBatch>>>,
        ) {
            app.connections.push(ConnectionHandle {
                prefix: prefix.into(),
                label: prefix.into(),
                backend_type: BackendType::WeeChat,
                client: Box::new(FakeRelay {
                    session,
                    tagged,
                    batches,
                }),
                status: "Connected".into(),
                is_connecting: false,
                connecting_pending: false,
                auth_error: None,
                auto_reconnect: false,
                connection_log: Default::default(),
                znc_reply: None,
                server_status: Default::default(),
                lag: Default::default(),
                link_lag: Default::default(),
                relay_api: None,
                ssh_tunnel: None,
            });
            app.handle_event(prefix, BackendEvent::_WeeChatSocket(socket));
        }

        pub(super) async fn until_prepared(&mut self) {
            let ctx = egui::Context::default();
            tokio::time::timeout(Duration::from_secs(3), async {
                while self
                    .app
                    .fork
                    .attachments
                    .transfer
                    .as_ref()
                    .is_some_and(|transfer| matches!(transfer.stage, Stage::Preparing(_)))
                {
                    tick(&mut self.app, &ctx);
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }

        fn start_file(&mut self, buffer: &str, name: &str, bytes: &[u8]) -> tempfile::TempDir {
            let dir = tempfile::tempdir_in(".").unwrap();
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            self.app.start_upload(buffer.to_owned(), Some(path));
            dir
        }
    }

    #[tokio::test]
    async fn matrix_clipboard_upload_keeps_chunk_order_and_round_trips_bytes() {
        let mut harness = Harness::new();
        let bytes = (0..(24 * 1024 + 17))
            .map(|i| (i % 251) as u8)
            .collect::<Vec<_>>();
        let _file = harness.start_file("relay/9", "sample.bin", &bytes);
        harness.app.selected_buffer_id = Some("relay/8".into());
        harness.until_prepared().await;
        let batch = harness.batches.lock().unwrap().pop().unwrap();
        let id = batch.commands[0]
            .split_ascii_whitespace()
            .nth(2)
            .unwrap()
            .to_string();
        let mut wire = Vec::new();
        let mut sink = futures_util::sink::unfold(&mut wire, |sink: &mut Vec<Value>, frame| {
            let Message::Text(json) = frame else {
                panic!("expected a request")
            };
            sink.push(serde_json::from_str(&json).unwrap());
            std::future::ready(Ok(sink))
        });
        batch.write(5, &mut sink).await.unwrap();
        let digest = <sha2::Sha256 as sha2::Digest>::digest(&bytes);
        let expected = [
            format!("/matrix-upload begin {id} c2FtcGxlLmJpbg application/octet-stream {} {digest:x}", bytes.len()),
            format!("/matrix-upload chunk {id} 0 {}", URL_SAFE_NO_PAD.encode(&bytes[..24 * 1024])),
            format!("/matrix-upload chunk {id} 1 {}", URL_SAFE_NO_PAD.encode(&bytes[24 * 1024..])),
            format!("/matrix-upload commit {id}"),
        ].map(|command| json!({"request":"POST /api/input", "body":{"buffer_id":9,"command":command}}));
        assert_eq!(wire, expected);
        let decoded: Vec<u8> = wire[1..3]
            .iter()
            .flat_map(|request| {
                let encoded = request["body"]["command"]
                    .as_str()
                    .unwrap()
                    .split_ascii_whitespace()
                    .last()
                    .unwrap();
                assert!(encoded.len() <= 32 * 1024);
                URL_SAFE_NO_PAD.decode(encoded).unwrap()
            })
            .collect();
        assert_eq!(decoded, bytes);
        assert!(harness.batches.lock().unwrap().is_empty());
        assert!(!harness.app.file_share_uploading);
    }

    #[tokio::test]
    async fn matrix_clipboard_upload_rejects_oversized_payload_before_queuing_chunks() {
        let mut harness = Harness::new();
        let _file = harness.start_file("relay/7", "huge.bin", &vec![0; MAX_BYTES + 1]);
        harness.until_prepared().await;
        assert!(harness.batches.lock().unwrap().is_empty());
        assert!(matches!(
            &harness.app.fork.attachments.outcome,
            Some(Err(reason)) if reason.contains("10 MiB")
        ));
    }

    #[test]
    fn matrix_upload_requires_an_explicit_backend_capability() {
        let mut harness = Harness::new();
        assert!(Target::capture(&harness.app, "relay/9").is_ok());
        let mut unsupported = fixtures::matrix_thread(9);
        unsupported["local_variables"]
            .as_object_mut()
            .unwrap()
            .remove("matrix_upload_v1");
        fixtures::buffers(
            &mut harness.app,
            "relay",
            vec![unsupported, fixtures::irc_channel(10)],
        );
        assert!(Target::capture(&harness.app, "relay/9").is_err());
        assert_eq!(start(&mut harness.app, "relay/9", &[]), Intercept::Handled);
        assert!(harness.app.fork.attachments.rejection.is_some());
        assert_eq!(start(&mut harness.app, "relay/10", &[]), Intercept::Pass);
        assert!(harness.batches.lock().unwrap().is_empty());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_configured_share_host_is_never_invoked_for_matrix_destinations() {
        #[derive(Debug)]
        struct Dropped(PathBuf);
        impl egui::DroppedFile for Dropped {
            fn path(&self) -> &std::path::Path {
                &self.0
            }
            fn bytes(&self) -> Result<Vec<u8>, String> {
                panic!("the unsupported drop should not read file bytes");
            }
        }

        let ctx = egui::Context::default();
        let mut harness = Harness::with_context(ctx.clone());
        let mut room = fixtures::matrix_room(7);
        let mut thread = fixtures::matrix_thread(9);
        for buffer in [&mut room, &mut thread] {
            buffer["local_variables"]
                .as_object_mut()
                .unwrap()
                .remove("matrix_upload_v1");
        }
        fixtures::buffers(
            &mut harness.app,
            "relay",
            vec![
                room,
                thread,
                fixtures::irc_channel(10),
                json!({
                    "id": 11, "number": 11, "name": "matrix.server.home", "short_name": "home",
                    "local_variables": {"plugin": "matrix", "type": "server", "server": "home", "nick": "@me:example.org"}
                }),
            ],
        );
        harness.app.file_share_service = crate::ui::fileshare::FileShareService::Litterbox;
        // start_upload_paths sets progress synchronously before spawning any
        // outbound file sharing. This current-thread test never yields to it.
        let assert_no_external_share = |app: &WeeChatApp| {
            assert!(
                app.file_share_progress.is_none(),
                "external sharing was invoked"
            );
            assert!(!app.file_share_uploading);
        };
        harness.app.update_check = false;
        let mut frame = eframe::Frame::_new_kittest();
        let path = std::env::current_dir().unwrap().join("offline-file");
        for id in ["relay/7", "relay/9", "relay/11"] {
            harness.app.selected_buffer_id = Some(id.into());
            ctx.run_ui(
                egui::RawInput {
                    dropped_files: vec![Arc::new(Dropped(path.clone()))],
                    ..Default::default()
                },
                |ui| eframe::App::ui(&mut harness.app, ui, &mut frame),
            )
            .textures_delta
            .clear();
            assert_no_external_share(&harness.app);
            assert!(harness.app.fork.attachments.rejection.take().is_some());

            for path in [None, Some(path.clone())] {
                harness.app.start_upload(id.into(), path);
                assert_no_external_share(&harness.app);
                assert!(harness.app.fork.attachments.rejection.take().is_some());
            }
        }
        assert!(harness.batches.lock().unwrap().is_empty());
        harness
            .app
            .start_upload("relay/10".into(), Some("offline-file".into()));
        assert!(
            harness.app.file_share_progress.is_some(),
            "IRC keeps the upstream share path"
        );
    }

    #[tokio::test]
    async fn one_matrix_drop_uses_native_upload_during_generic_share() {
        #[derive(Debug)]
        struct Dropped(PathBuf);
        impl egui::DroppedFile for Dropped {
            fn path(&self) -> &std::path::Path {
                &self.0
            }
            fn bytes(&self) -> Result<Vec<u8>, String> {
                std::fs::read(&self.0).map_err(|error| error.to_string())
            }
        }

        let ctx = egui::Context::default();
        let mut harness = Harness::with_context(ctx.clone());
        harness.app.update_check = false;
        harness.app.file_share_uploading = true;
        let dir = tempfile::tempdir_in(".").unwrap();
        let path = dir.path().join("native.bin");
        std::fs::write(&path, b"native upload").unwrap();
        let mut frame = eframe::Frame::_new_kittest();
        for buffer in ["relay/10", "relay/7"] {
            harness.app.select_buffer(buffer.into());
            for dropped_files in [vec![], vec![Arc::new(Dropped(path.clone())) as egui::DroppedFileHandle]] {
                ctx.run_ui(
                    egui::RawInput { dropped_files, ..Default::default() },
                    |ui| eframe::App::ui(&mut harness.app, ui, &mut frame),
                ).drop_without_applying_deltas();
            }
            assert!(harness.app.file_share_uploading);
            assert_eq!(harness.app.fork.attachments.transfer.is_some(), buffer == "relay/7");
        }
        harness.until_prepared().await;
        let batches = harness.batches.lock().unwrap();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].buffer_id, 7);
        assert!(batches[0].commands[0].starts_with("/matrix-upload begin "));
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_rejected_without_waiting_for_a_writer() {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let dir = tempfile::tempdir_in(".").unwrap();
        let path = dir.path().join("pipe");
        let cpath = CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(Attachment::read(&path).err());
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap().as_deref(),
            Some("Choose a regular file.")
        );
    }

    #[tokio::test]
    async fn exact_input_is_written_only_on_the_socket_that_supplied_the_buffer_map() {
        use crate::fork::matrix::upload::{send_exact_input, InputError};
        let harness = Harness::new();
        let receipt = send_exact_input(&harness.app, "relay/9", 5, "thread text", None).unwrap();
        let batch = harness.batches.lock().unwrap().pop().unwrap();
        let mut wire = Vec::new();
        {
            let mut sink = futures_util::sink::unfold(&mut wire, |wire: &mut Vec<Value>, frame| {
                let Message::Text(text) = frame else {
                    panic!("expected input frame")
                };
                wire.push(serde_json::from_str(&text).unwrap());
                std::future::ready(Ok(wire))
            });
            batch.write(5, &mut sink).await.unwrap();
            let late = send_exact_input(&harness.app, "relay/9", 5, "not for next socket", None).unwrap();
            let batch = harness.batches.lock().unwrap().pop().unwrap();
            batch.write(6, &mut sink).await.unwrap();
            assert_eq!(late.await.unwrap(), Err(InputError::Stale));
        }
        assert_eq!(receipt.await.unwrap(), Ok(()));
        assert_eq!(
            wire,
            [json!({"request":"POST /api/input","body":{"buffer_id":9,"command":"thread text"}})]
        );

        harness.session.store(6, Ordering::Relaxed);
        assert!(matches!(
            send_exact_input(&harness.app, "relay/9", 5, "old", None),
            Err(InputError::Stale)
        ));
        assert!(matches!(
            send_exact_input(&harness.app, "relay/9", 6, "new socket, old map", None),
            Err(InputError::Stale)
        ));
        assert!(harness.batches.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn tombstone_disarms_queued_chat_and_preparing_upload_without_breaking_media_target() {
        use crate::fork::matrix::{send, upload::InputError};

        let mut harness = Harness::new();
        let live = fixtures::live_matrix_room(7);
        fixtures::buffers(&mut harness.app, "relay", vec![live, fixtures::matrix_thread(9)]);
        harness.app.select_buffer("relay/7".into());
        let room = harness.app.fork.matrix.room_identity("relay/7").unwrap();
        let pending = send::dispatch(&harness.app, &room, "relay/7", send::Body::Semantic("private draft"), "private draft").unwrap();
        let mut pending = pending;
        let batch = harness.batches.lock().unwrap().pop().unwrap();
        let media = harness.app.fork.matrix.relay_target("relay/7").unwrap();
        let _file = harness.start_file("relay/7", "private.txt", b"private bytes");
        assert!(matches!(harness.app.fork.attachments.transfer.as_ref().unwrap().stage, Stage::Preparing(_)));

        fixtures::event(&mut harness.app, "relay", "buffer_localvar_changed", 7, fixtures::matrix_room(7));
        let mut sink = futures_util::sink::unfold((), |(), _: Message| {
            panic!("a queued chat frame crossed the tombstone");
            #[allow(unreachable_code)]
            std::future::ready(Ok::<(), tokio_tungstenite::tungstenite::Error>(()))
        });
        batch.write(5, &mut sink).await.unwrap();
        assert_eq!(pending.poll(), Some(Err(InputError::Stale.to_string())));
        harness.until_prepared().await;
        assert!(harness.batches.lock().unwrap().is_empty());
        assert!(Target::capture(&harness.app, "relay/7").is_err());
        assert!(Target::capture(&harness.app, "relay/9").is_err());
        assert!(media.upgrade().is_some(), "download target is still live");
    }

    #[tokio::test]
    async fn ordinary_input_and_multi_chunk_upload_write_in_order_on_one_socket() {
        use crate::fork::matrix::upload::send_exact_input;
        use futures_util::StreamExt;
        use tokio_tungstenite::{tungstenite::protocol::Role, WebSocketStream};

        let mut harness = Harness::new();
        let before = send_exact_input(&harness.app, "relay/9", 5, "before", None).unwrap();
        let _file = harness.start_file("relay/9", "sample.bin", &vec![42; 24 * 1024 + 17]);
        harness.until_prepared().await;
        let after = send_exact_input(&harness.app, "relay/9", 5, "after", None).unwrap();
        let batches = std::mem::take(&mut *harness.batches.lock().unwrap());

        let (a, b) = tokio::io::duplex(1024);
        let mut sender = WebSocketStream::from_raw_socket(a, Role::Client, None).await;
        let mut receiver = WebSocketStream::from_raw_socket(b, Role::Server, None).await;
        let expected = ["before", "begin", "chunk", "chunk", "commit", "after"];
        let write = async {
            for batch in batches {
                batch.write(5, &mut sender).await.unwrap();
            }
        };
        let verify = async {
            for expected in expected {
                let frame = receiver.next().await.unwrap().unwrap();
                let value: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                let text = value["body"]["command"].as_str().unwrap();
                assert_eq!(
                    text.strip_prefix("/matrix-upload ")
                        .and_then(|upload| upload.split(' ').next())
                        .unwrap_or(text),
                    expected
                );
                assert_eq!(value["body"]["buffer_id"], 9);
            }
        };
        tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(write, verify);
        })
        .await
        .unwrap();
        assert_eq!(before.await.unwrap(), Ok(()));
        assert_eq!(after.await.unwrap(), Ok(()));
    }

    #[tokio::test]
    async fn cancelling_after_begin_emits_only_a_cancel_for_that_transfer() {
        let mut harness = Harness::new();
        let _file = harness.start_file("relay/7", "example.txt", b"hello");
        harness.until_prepared().await;
        let batch = harness.batches.lock().unwrap().pop().unwrap();
        let upload = batch.upload.as_ref().unwrap().clone();
        let mut commands = Vec::new();
        {
            let mut wire = futures_util::sink::unfold(
                &mut commands,
                |commands: &mut Vec<String>, frame: Message| {
                    let request: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                    commands.push(request["body"]["command"].as_str().unwrap().to_owned());
                    if commands.len() == 1 {
                        upload.request_cancel();
                    }
                    std::future::ready(Ok(commands))
                },
            );
            batch.write(5, &mut wire).await.unwrap();
        }
        assert_eq!(commands.len(), 2);
        assert!(commands[0].starts_with("/matrix-upload begin "));
        assert_eq!(
            commands[1],
            format!(
                "/matrix-upload cancel {}",
                commands[0].split(' ').nth(2).unwrap()
            )
        );
        tick(&mut harness.app, &egui::Context::default());
        assert!(harness.batches.lock().unwrap().is_empty());
        assert!(harness.app.fork.attachments.cleanup.is_empty());
        assert_eq!(
            harness.app.fork.attachments.outcome,
            Some(Ok("Matrix upload cancelled.".into()))
        );
    }

    #[tokio::test]
    async fn interrupted_upload_is_cancelled_after_reconnect_only_in_the_exact_thread() {
        use tokio_tungstenite::tungstenite::Error;
        let mut harness = Harness::new();
        let _file = harness.start_file("relay/9", "example.txt", b"hello");
        harness.until_prepared().await;
        let batch = harness.batches.lock().unwrap().pop().unwrap();
        let original_cancel = batch.upload.as_ref().unwrap().cancel_command();
        let mut written = 0;
        {
            let mut wire =
                futures_util::sink::unfold(&mut written, |written: &mut usize, _: Message| {
                    *written += 1;
                    std::future::ready(if *written == 1 {
                        Ok(written)
                    } else {
                        Err(Error::ConnectionClosed)
                    })
                });
            assert!(batch.write(5, &mut wire).await.is_err());
        }
        assert_eq!(written, 2);
        let ctx = egui::Context::default();
        harness.session.store(0, Ordering::Relaxed);
        harness
            .app
            .handle_event("relay", BackendEvent::Disconnected);
        tick(&mut harness.app, &ctx);
        assert!(harness.batches.lock().unwrap().is_empty());

        harness.session.store(6, Ordering::Relaxed);
        harness.app.handle_event("relay", BackendEvent::Connected);
        harness
            .app
            .handle_event("relay", BackendEvent::_WeeChatSocket(6));
        let mut different_thread = fixtures::matrix_thread(9);
        different_thread["local_variables"]["thread_root"] = json!("$different-root");
        let actual_thread = fixtures::matrix_thread(19);
        let server = json!({
            "id": 11, "number": 11, "name": "matrix.server.home", "short_name": "home",
            "local_variables": {"plugin": "matrix", "type": "server", "server": "home", "nick": "@me:example.org"}
        });
        fixtures::buffers(
            &mut harness.app,
            "relay",
            vec![fixtures::matrix_room(7), different_thread, server.clone()],
        );
        tick(&mut harness.app, &ctx);
        assert!(harness.batches.lock().unwrap().is_empty());
        fixtures::buffers(&mut harness.app, "relay", vec![actual_thread, server]);
        tick(&mut harness.app, &ctx);
        let cancel = harness.batches.lock().unwrap().pop().unwrap();
        assert_eq!(cancel.session, 6);
        assert_eq!(cancel.buffer_id, 19);
        assert_eq!(cancel.commands, [original_cancel]);
    }

    #[tokio::test]
    async fn matrix_file_share_prepares_native_bytes_without_external_url() {
        let mut harness = Harness::new();
        let bytes = b"%PDF-1.7\nnative attachment";
        let _file = harness.start_file("relay/7", "example.pdf", bytes);
        harness.until_prepared().await;
        let batches = harness.batches.lock().unwrap();
        let [batch] = batches.as_slice() else {
            panic!("expected exactly one upload")
        };
        let [begin, chunk, commit] = batch.commands.as_slice() else {
            panic!("expected one chunk")
        };
        let id = begin.split_ascii_whitespace().nth(2).unwrap();
        assert_eq!(
            begin,
            &format!(
                "/matrix-upload begin {id} ZXhhbXBsZS5wZGY application/pdf {} {:x}",
                bytes.len(),
                <sha2::Sha256 as sha2::Digest>::digest(bytes)
            )
        );
        assert_eq!(
            chunk,
            &format!(
                "/matrix-upload chunk {id} 0 {}",
                URL_SAFE_NO_PAD.encode(bytes)
            )
        );
        assert_eq!(commit, &format!("/matrix-upload commit {id}"));
        assert!(!harness.app.file_share_uploading);
    }

    fn media_line(id: i64, event: &str, sender: &str, own: bool) -> Value {
        let mut tags = fixtures::media_tags("mxc://example.org/upload");
        let tags = tags.as_array_mut().unwrap();
        tags[0] = json!(format!("matrix_id_{event}"));
        tags.push(json!(format!("matrix_sender_{sender}")));
        if own {
            tags.push(json!("self_msg"));
        }
        tags.push(json!("notify_none"));
        tags.push(json!("no_highlight"));
        let mut line = fixtures::line(id, "attached photo", json!(tags));
        line["notify_level"] = json!(-1);
        line
    }

    #[tokio::test]
    async fn committed_thread_upload_waits_for_an_exact_same_account_continuation() {
        for verified in [true, false] {
            let mut harness = Harness::new();
            let _file = harness.start_file("relay/9", "photo 😊.png", b"\x89PNG\r\n\x1a\nbytes");
            harness.until_prepared().await;
            let batch = harness.batches.lock().unwrap().pop().unwrap();
            let mut sink = futures_util::sink::unfold((), |(), _: Message| {
                std::future::ready(Ok::<(), tokio_tungstenite::tungstenite::Error>(()))
            });
            batch.write(5, &mut sink).await.unwrap();
            let mut continuation = fixtures::matrix_thread(9);
            let vars = &mut continuation["local_variables"];
            vars["matrix_continuation_source_room_id"] = json!("!room:example.org");
            vars["matrix_continuation_source_thread_root"] = json!("$root:example.org");
            vars["room_id"] = json!("!successor:example.org");
            vars["thread_root"] = json!("$continuation:example.org");
            fixtures::event(&mut harness.app, "relay", "buffer_localvar_changed", 9, continuation.clone());
            continuation["id"] = json!(21);
            continuation["local_variables"]["server"] = json!("another-account");
            fixtures::event(&mut harness.app, "relay", "buffer_opened", 21, continuation);

            let ctx = egui::Context::default();
            tick(&mut harness.app, &ctx);
            assert!(harness.app.fork.attachments.transfer.is_some(), "commit already left this client");
            fixtures::event(&mut harness.app, "relay", "buffer_line_added", 21,
                media_line(31, "$wrong-account", "@me:example.org", true));
            assert!(harness.app.fork.attachments.outcome.is_none());
            if verified {
                fixtures::event(&mut harness.app, "relay", "buffer_line_added", 9,
                    media_line(32, "$continued", "@me:example.org", true));
                assert!(matches!(&harness.app.fork.attachments.outcome, Some(Ok(text)) if text.contains("appeared")));
            } else {
                let Some(Transfer { stage: Stage::Submitted(_, deadline), .. }) =
                    &mut harness.app.fork.attachments.transfer else { panic!("upload stopped waiting") };
                *deadline = Instant::now();
                tick(&mut harness.app, &ctx);
                assert!(matches!(&harness.app.fork.attachments.outcome, Some(Ok(text)) if text.contains("sent, not confirmed")));
            }
            assert!(harness.batches.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn matrix_upload_matching_echo_is_inferred_and_later_failure_surfaces() {
        let mut harness = Harness::new();
        let old = media_line(1, "$old", "@me:example.org", true);
        fixtures::snapshot(&mut harness.app, "relay", 7, vec![old.clone()]);
        let _file = harness.start_file("relay/7", "photo 😊.png", b"\x89PNG\r\n\x1a\nbytes");
        harness.until_prepared().await;
        harness
            .batches
            .lock()
            .unwrap()
            .pop()
            .unwrap()
            .sent
            .send(Ok(()))
            .unwrap();
        tick(&mut harness.app, &egui::Context::default());
        for (buffer, line) in [
            (7, old),
            (7, media_line(2, "$somebody", "@other:example.org", false)),
            (
                7,
                media_line(3, "$wrong-sender", "@other:example.org", true),
            ),
            (8, media_line(4, "$other-room", "@me:example.org", true)),
        ] {
            fixtures::event(&mut harness.app, "relay", "buffer_line_added", buffer, line);
            assert!(matches!(
                harness
                    .app
                    .fork
                    .attachments
                    .transfer
                    .as_ref()
                    .unwrap()
                    .stage,
                Stage::Submitted(..)
            ));
        }
        fixtures::event(
            &mut harness.app,
            "relay",
            "buffer_line_added",
            7,
            media_line(5, "$this-upload", "@me:example.org", true),
        );
        assert!(harness.app.fork.attachments.transfer.is_some());
        assert!(
            matches!(&harness.app.fork.attachments.outcome, Some(Ok(text)) if text.contains("An attachment with this name appeared"))
        );
        let error = "Failed to upload Matrix attachment: test";
        fixtures::event(
            &mut harness.app,
            "relay",
            "buffer_line_added",
            7,
            fixtures::line(6, error, json!([])),
        );
        assert!(matches!(&harness.app.fork.attachments.outcome, Some(Err(text)) if text == error));
    }

    #[tokio::test]
    async fn upload_observes_events_even_when_the_echo_sorts_before_the_existing_tail() {
        let mut harness = Harness::new();
        let mut old = media_line(20, "$old", "@me:example.org", true);
        old["date"] = json!("2026-12-10T09:00:00Z");
        fixtures::snapshot(&mut harness.app, "relay", 7, vec![old.clone()]);
        let _file = harness.start_file("relay/7", "photo 😊.png", b"\x89PNG\r\n\x1a\nbytes");
        harness.until_prepared().await;
        harness
            .batches
            .lock()
            .unwrap()
            .pop()
            .unwrap()
            .sent
            .send(Ok(()))
            .unwrap();
        tick(&mut harness.app, &egui::Context::default());

        old["id"] = json!(21.0);
        fixtures::event(&mut harness.app, "relay", "buffer_line_data_changed", 7, old);
        assert_eq!(
            harness.app.fork.matrix.line("relay/7", "21").unwrap().event_id.as_deref(),
            Some("$old")
        );
        assert!(harness.app.fork.attachments.outcome.is_none());
        fixtures::event(
            &mut harness.app,
            "relay",
            "buffer_line_added",
            7,
            media_line(22, "$new", "@me:example.org", true),
        );
        assert_eq!(
            harness.app.buffer_by_id("relay/7").unwrap().messages[0].id,
            "22"
        );
        assert!(matches!(&harness.app.fork.attachments.outcome, Some(Ok(_))));
    }

    #[test]
    fn history_reset_invalidates_the_input_session_and_the_tagged_snapshot() {
        use crate::fork::matrix::{history, upload::send_exact_input};

        let mut harness = Harness::new();
        for reset in [BackendEvent::Disconnected, BackendEvent::Connected] {
            let old = harness.app.fork.matrix.input_session("relay").unwrap();
            fixtures::snapshot(&mut harness.app, "relay", 7, vec![]);
            history::request_older(&mut harness.app, "relay/7");
            let tag = harness.tagged.lock().unwrap().pop().unwrap();
            assert!(harness.app.fork.history.retaining("relay/7"));
            harness.app.handle_event("relay", reset);
            assert_eq!(harness.app.fork.matrix.input_session("relay"), None);
            assert!(!harness.app.fork.history.retaining("relay/7"));

            harness.session.store(old + 1, Ordering::Relaxed);
            harness.app.handle_event("relay", BackendEvent::_WeeChatSocket(old + 1));
            fixtures::buffers(&mut harness.app, "relay", vec![fixtures::matrix_room(7)]);
            fixtures::dispatch(
                &mut harness.app,
                "relay",
                json!({
                    "request_id": tag, "code": 200,
                    "body": [fixtures::line(9, "stale page", json!(["matrix_text"]))]
                }),
            );
            assert!(harness.app.buffer_by_id("relay/7").unwrap().messages.is_empty());
            assert!(send_exact_input(&harness.app, "relay/7", old, "/redact $test", None).is_err());
            assert_eq!(harness.app.fork.matrix.input_session("relay"), Some(old + 1));
            let _receipt = send_exact_input(&harness.app, "relay/7", old + 1, "new socket", None).unwrap();
            let mut batches = harness.batches.lock().unwrap();
            let batch = batches.pop().unwrap();
            assert_eq!((batch.session, batch.buffer_id), (old + 1, 7));
            assert!(batches.is_empty());
        }
    }

    #[tokio::test]
    async fn matrix_upload_aborts_on_reconnect_or_reused_destination() {
        for reconnect in [true, false] {
            let mut harness = Harness::new();
            let _file = harness.start_file("relay/7", "example.txt", b"hello");
            if reconnect {
                harness.session.store(6, Ordering::Relaxed);
                harness.app.handle_event("relay", BackendEvent::Connected);
            } else {
                let mut replaced = fixtures::matrix_room(7);
                replaced["local_variables"]["room_id"] = json!("!replacement:example.org");
                fixtures::buffers(&mut harness.app, "relay", vec![replaced]);
            }
            harness.until_prepared().await;
            assert!(harness.batches.lock().unwrap().is_empty());
            assert!(matches!(harness.app.fork.attachments.outcome, Some(Err(_))));
        }
    }

    #[tokio::test]
    async fn matrix_upload_queued_for_old_socket_cannot_write_to_new_socket() {
        let mut harness = Harness::new();
        let _file = harness.start_file("relay/7", "example.txt", b"hello");
        harness.until_prepared().await;
        let batch = harness.batches.lock().unwrap().pop().unwrap();
        let mut sent = false;
        let mut sink = futures_util::sink::unfold(&mut sent, |sent: &mut bool, _: Message| {
            *sent = true;
            std::future::ready(Ok(sent))
        });
        batch.write(6, &mut sink).await.unwrap();
        assert!(!sent, "an old transaction reached the new socket");
        tick(&mut harness.app, &egui::Context::default());
        assert!(matches!(harness.app.fork.attachments.outcome, Some(Err(_))));
    }

    #[tokio::test]
    async fn matrix_upload_plugin_error_stays_in_chat_and_surfaces_in_composer() {
        let mut harness = Harness::new();
        let _file = harness.start_file("relay/7", "example.txt", b"hello");
        harness.until_prepared().await;
        let error = "matrix-upload: upload buffer or thread does not match transfer id";
        fixtures::event(
            &mut harness.app,
            "relay",
            "buffer_line_added",
            7,
            fixtures::line(1, error, json!([])),
        );
        assert!(matches!(&harness.app.fork.attachments.outcome, Some(Err(text)) if text == error));
        assert_eq!(
            harness.app.buffer_by_id("relay/7").unwrap().messages[0].plain_message,
            error
        );
    }
    fn clipboard_image() -> egui::Event {
        egui::Event::PasteImage(Arc::new(egui::ColorImage::filled(
            [2, 3],
            egui::Color32::RED,
        )))
    }

    fn composer_frame(harness: &mut Harness, events: Vec<egui::Event>) -> Option<String> {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("attachment-test-editor");
        let mut multiline = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                ctx.memory_mut(|memory| memory.request_focus(id));
                if super::super::composer::paste(&mut harness.app, &ctx, id) == Intercept::Pass {
                    multiline = crate::ui::paste::take_multiline_paste(&ctx);
                }
                ui.add(egui::TextEdit::singleline(&mut harness.app.input_text).id(id));
            },
        );
        output.textures_delta.clear();
        multiline
    }

    #[test]
    fn irc_relay_image_paste_is_left_for_the_upstream_editor() {
        let mut harness = Harness::new();
        harness.app.selected_buffer_id = Some("relay/10".into());
        let ctx = egui::Context::default();
        let input_id = egui::Id::unique("irc-image-paste");
        let mut output = ctx.run_ui(egui::RawInput {
            events: vec![clipboard_image()],
            ..Default::default()
        }, |ui| {
            ui.memory_mut(|memory| memory.request_focus(input_id));
            assert_eq!(super::super::composer::paste(&mut harness.app, &ctx, input_id), Intercept::Pass);
            assert!(ui.input(|input| input.events.iter().any(|event| matches!(event, egui::Event::PasteImage(_)))));
        });
        output.textures_delta.clear();
        assert!(harness.app.fork.attachments.rejection.is_none());
        assert!(harness.app.fork.attachments.clipboard.is_none());
        assert!(harness.batches.lock().unwrap().is_empty());
    }

    #[test]
    fn pasted_image_in_an_unsupported_matrix_buffer_never_uses_sharing() {
        let mut harness = Harness::new();
        harness.app.file_share_service = crate::ui::fileshare::FileShareService::Litterbox;
        let mut room = fixtures::matrix_room(7);
        let mut thread = fixtures::matrix_thread(9);
        for buffer in [&mut room, &mut thread] {
            buffer["local_variables"]
                .as_object_mut()
                .unwrap()
                .remove("matrix_upload_v1");
        }
        fixtures::buffers(
            &mut harness.app,
            "relay",
            vec![
                room,
                thread,
                json!({
                    "id": 11, "number": 11, "name": "matrix.server.home", "short_name": "home",
                    "local_variables": {"plugin": "matrix", "type": "server", "server": "home", "nick": "@me:example.org"}
                }),
            ],
        );
        for id in ["relay/7", "relay/9", "relay/11"] {
            harness.app.selected_buffer_id = Some(id.into());
            composer_frame(&mut harness, vec![clipboard_image()]);
            assert!(harness.app.fork.attachments.rejection.take().is_some());
            assert!(harness.app.fork.attachments.clipboard.is_none());
            assert!(
                harness.app.file_share_progress.is_none(),
                "external sharing was invoked"
            );
        }
        assert!(harness.batches.lock().unwrap().is_empty());
    }

    #[test]
    fn clipboard_image_probe_does_not_compete_with_text_paste() {
        let mut harness = Harness::new();
        harness.app.selected_buffer_id = Some("relay/7".into());
        let text = "line one
line two";
        assert_eq!(
            composer_frame(
                &mut harness,
                vec![clipboard_image(), egui::Event::Paste(text.into())]
            ),
            Some(text.to_owned())
        );
        assert!(harness.app.fork.attachments.clipboard.is_none());
        assert!(harness.batches.lock().unwrap().is_empty());
    }

    #[test]
    fn non_image_text_clipboard_stays_silent_for_native_text_paste() {
        let mut harness = Harness::new();
        harness.app.selected_buffer_id = Some("relay/10".into());
        assert_eq!(
            composer_frame(&mut harness, vec![egui::Event::Paste("plain text".into())]),
            None
        );
        assert_eq!(harness.app.input_text, "plain text");
        assert!(harness.app.fork.attachments.rejection.is_none());
        assert!(harness.batches.lock().unwrap().is_empty());

        composer_frame(&mut harness, vec![clipboard_image()]);
        assert_eq!(harness.app.input_text, "plain text");
        assert!(harness.app.fork.attachments.rejection.is_none());
        assert!(harness.batches.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn captured_clipboard_target_survives_room_change() {
        let mut harness = Harness::new();
        harness.app.selected_buffer_id = Some("relay/7".into());
        composer_frame(&mut harness, vec![clipboard_image(), clipboard_image()]);
        assert!(harness.app.fork.attachments.clipboard.is_some());
        assert!(harness.batches.lock().unwrap().is_empty());
        harness.app.selected_buffer_id = Some("relay/8".into());
        send_clipboard(&mut harness.app);
        send_clipboard(&mut harness.app);
        harness.until_prepared().await;
        let batches = harness.batches.lock().unwrap();
        let [batch] = batches.as_slice() else {
            panic!("expected exactly one upload")
        };
        assert_eq!(batch.buffer_id, 7);
        let [begin, chunk, commit] = batch.commands.as_slice() else {
            panic!("expected one PNG chunk")
        };
        let id = begin.split_ascii_whitespace().nth(2).unwrap();
        assert!(begin.contains("Y2xpcGJvYXJkLnBuZw image/png"));
        let encoded = chunk
            .strip_prefix(&format!("/matrix-upload chunk {id} 0 "))
            .unwrap();
        let decoded = image::load_from_memory(&URL_SAFE_NO_PAD.decode(encoded).unwrap())
            .unwrap()
            .to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 3));
        assert!(decoded.pixels().all(|p| p.0 == [255, 0, 0, 255]));
        assert_eq!(commit, &format!("/matrix-upload commit {id}"));
    }

    #[test]
    fn clipboard_target_never_falls_back_from_thread_to_room() {
        let mut harness = Harness::new();
        harness.app.selected_buffer_id = Some("relay/9".into());
        composer_frame(&mut harness, vec![clipboard_image()]);
        assert!(harness.app.fork.attachments.clipboard.is_some());
        fixtures::buffers(&mut harness.app, "relay", vec![fixtures::matrix_room(7)]);
        harness.app.selected_buffer_id = Some("relay/7".into());
        send_clipboard(&mut harness.app);
        assert!(matches!(
            &harness.app.fork.attachments.outcome,
            Some(Err(_))
        ));
        assert!(harness.batches.lock().unwrap().is_empty());
    }
}
