use std::{
    fs::OpenOptions,
    io::Read,
    path::Path,
    sync::{
        atomic::{AtomicU64, AtomicU8, Ordering},
        Arc, Weak,
    },
    time::Duration,
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use futures_util::{Sink, SinkExt};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::{Error, Message};

use crate::ui::app::WeeChatApp;

pub const MAX_BYTES: usize = 10 * 1024 * 1024;
const ENCODED_CHUNK: usize = 32 * 1024;
const RAW_CHUNK: usize = ENCODED_CHUNK / 4 * 3;

pub struct Attachment {
    pub name: String,
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

impl Attachment {
    pub fn read(path: &Path) -> Result<Self, String> {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("The file needs a valid UTF-8 name.")?;
        validate_name(name)?;
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let read_error = |error| format!("Could not read {name}: {error}");
        let file = options.open(path).map_err(read_error)?;
        if !file.metadata().map_err(read_error)?.is_file() {
            return Err("Choose a regular file.".into());
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(read_error)?;
        validate_size(&bytes)?;
        let mime = match image::guess_format(&bytes) {
            Ok(image::ImageFormat::Png) => "image/png",
            Ok(image::ImageFormat::Jpeg) => "image/jpeg",
            Ok(image::ImageFormat::Gif) => "image/gif",
            Ok(image::ImageFormat::WebP) => "image/webp",
            Ok(image::ImageFormat::Bmp) => "image/bmp",
            _ if bytes.starts_with(b"%PDF-") => "application/pdf",
            _ => "application/octet-stream",
        };
        Ok(Self {
            name: name.to_owned(),
            mime,
            bytes,
        })
    }

    pub fn commands(&self, id: &str) -> Result<Vec<String>, String> {
        validate_name(&self.name)?;
        validate_size(&self.bytes)?;
        let filename = URL_SAFE_NO_PAD.encode(&self.name);
        let len = self.bytes.len();
        let digest = Sha256::digest(&self.bytes);
        let mut commands = Vec::with_capacity(len.div_ceil(RAW_CHUNK) + 2);
        commands.push(format!(
            "/matrix-upload begin {id} {filename} {} {len} {digest:x}",
            self.mime
        ));
        commands.extend(self.bytes.chunks(RAW_CHUNK).enumerate().map(|(i, chunk)| {
            format!(
                "/matrix-upload chunk {id} {i} {}",
                URL_SAFE_NO_PAD.encode(chunk)
            )
        }));
        commands.push(format!("/matrix-upload commit {id}"));
        Ok(commands)
    }
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 255
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return Err("Matrix needs a single filename of at most 255 bytes.".into());
    }
    Ok(())
}

fn validate_size(bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return Err("Matrix attachments must contain 1 byte to 10 MiB.".into());
    }
    Ok(())
}

/// Each authenticated socket has an ID, including after automatic reconnect.
#[derive(Clone, Default)]
pub struct RelaySession {
    socket: Arc<AtomicU64>,
    observed: Arc<AtomicU64>,
}

impl RelaySession {
    pub(crate) fn same_handle(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.socket, &other.socket)
    }

    pub fn for_new_client(&mut self) -> Self {
        *self = Self::default();
        self.clone()
    }

    pub fn open(&self) -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        self.socket.store(id, Ordering::Release);
        id
    }

    pub fn current(&self, connected: bool) -> Option<u64> {
        let id = self.socket.load(Ordering::Acquire);
        (connected && id != 0).then_some(id)
    }

    pub fn observe(&self, generation: u64) {
        self.observed.store(generation, Ordering::Release);
    }

    pub fn observed(&self) -> u64 {
        self.observed.load(Ordering::Acquire)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum InputError {
    Stale,
    Cancelled,
    Failed(String),
}

impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stale => f.write_str("The destination changed or the relay reconnected."),
            Self::Cancelled => f.write_str("Matrix upload cancelled."),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

pub type InputReceipt = oneshot::Receiver<Result<(), InputError>>;

/// Queue one ordinary WeeChat input for a full Matrix buffer ID. Pass the
/// generation from MatrixStore::input_session when resolving the target.
/// The receipt reports a socket write, Stale, or a transport failure.
pub fn send_exact_input(
    app: &WeeChatApp,
    buffer_id: &str,
    generation: u64,
    text: &str,
    ack: Option<Arc<super::ack::Ack>>,
) -> Result<InputReceipt, InputError> {
    let target = app.fork.matrix.chat_target(buffer_id).ok_or(InputError::Stale)?;
    queue_exact_input(app, buffer_id, generation, target, text, ack)
}

pub(crate) fn queue_exact_input(
    app: &WeeChatApp,
    buffer_id: &str,
    generation: u64,
    target: Weak<()>,
    text: &str,
    ack: Option<Arc<super::ack::Ack>>,
) -> Result<InputReceipt, InputError> {
    let (conn, raw) = buffer_id.split_once('/').ok_or(InputError::Stale)?;
    let raw_id = raw.parse().map_err(|_| InputError::Stale)?;
    let (client, _) = app.client_for_buffer(buffer_id).ok_or(InputError::Stale)?;
    if app.fork.matrix.input_session(conn) != Some(generation)
        || client.matrix_input_session() != Some(generation)
    {
        return Err(InputError::Stale);
    }
    if let Some(ack) = &ack {
        let Message::Text(frame) = input_frame(raw_id, text, Some(&ack.id)) else { unreachable!() };
        if frame.len() > 8 * 1024 * 1024 {
            return Err(InputError::Failed("The input exceeds the WeeChat relay's 8 MiB request limit. Shorten the draft and send again.".into()));
        }
    }
    let (mut batch, receipt) = RelayBatch::input(generation, raw_id, target, text.to_owned());
    batch.ack = ack;
    if !client.queue_matrix_input(batch) {
        return Err(InputError::Stale);
    }
    Ok(receipt)
}

/// The plugin's idle timeout for an uncommitted upload is 60 seconds.
pub const UPLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

const QUEUED: u8 = 0;
const BEGUN: u8 = 1;
const CANCELLED_BEFORE_BEGIN: u8 = 2;
const CANCELLING: u8 = 3;
const COMMIT_STARTED: u8 = 4;
const CANCEL_SENT: u8 = 5;
const COMMITTED: u8 = 6;

pub struct UploadControl {
    id: String,
    phase: AtomicU8,
}

impl UploadControl {
    pub fn new(id: String) -> Self {
        Self {
            id,
            phase: AtomicU8::new(QUEUED),
        }
    }

    pub fn request_cancel(&self) {
        let _ = self
            .phase
            .compare_exchange(
                QUEUED,
                CANCELLED_BEFORE_BEGIN,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .or_else(|_| {
                self.phase
                    .compare_exchange(BEGUN, CANCELLING, Ordering::AcqRel, Ordering::Acquire)
            });
    }

    pub fn can_cancel(&self) -> bool {
        matches!(self.phase.load(Ordering::Acquire), QUEUED | BEGUN)
    }

    pub fn commit_in_flight(&self) -> bool {
        matches!(self.phase.load(Ordering::Acquire), COMMIT_STARTED | COMMITTED)
    }

    pub fn committed(&self) -> bool {
        self.phase.load(Ordering::Acquire) == COMMITTED
    }

    pub fn needs_cleanup(&self) -> bool {
        matches!(self.phase.load(Ordering::Acquire), BEGUN | CANCELLING)
    }

    pub fn cancel_command(&self) -> String {
        format!("/matrix-upload cancel {}", self.id)
    }
}

pub struct RelayBatch {
    pub session: u64,
    pub buffer_id: i64,
    pub target: Weak<()>,
    pub commands: Vec<String>,
    pub sent: oneshot::Sender<Result<(), InputError>>,
    pub upload: Option<Arc<UploadControl>>,
    pub ack: Option<Arc<super::ack::Ack>>,
}

impl RelayBatch {
    pub fn input(
        session: u64,
        buffer_id: i64,
        target: Weak<()>,
        text: String,
    ) -> (Self, InputReceipt) {
        let (sent, receipt) = oneshot::channel();
        (
            Self {
                session,
                buffer_id,
                target,
                commands: vec![text],
                sent,
                upload: None,
                ack: None,
            },
            receipt,
        )
    }

    /// A queued batch belongs to one socket. A dropped or replaced Matrix
    /// buffer invalidates the target token even if its relay ID is reused.
    pub async fn write(
        self,
        session: u64,
        socket: &mut (impl Sink<Message, Error = Error> + Unpin),
    ) -> Result<(), String> {
        if self.session != session {
            let _ = self.sent.send(Err(InputError::Stale));
            return Ok(());
        }
        let send = async {
            let last = self.commands.len().saturating_sub(1);
            for (index, command) in self.commands.into_iter().enumerate() {
                if self.target.strong_count() == 0 {
                    return Ok(Err(InputError::Stale));
                }
                if let Some(upload) = &self.upload {
                    let update = match index {
                        0 => Some((QUEUED, BEGUN)),
                        index if index == last => Some((BEGUN, COMMIT_STARTED)),
                        _ => None,
                    };
                    let cancelled = if let Some((from, to)) = update {
                        upload
                            .phase
                            .compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire)
                            .is_err()
                    } else {
                        upload.phase.load(Ordering::Acquire) == CANCELLING
                    };
                    if cancelled {
                        if upload.needs_cleanup() {
                            socket
                                .send(input_frame(self.buffer_id, &upload.cancel_command(), None))
                                .await?;
                            upload.phase.store(CANCEL_SENT, Ordering::Release);
                        }
                        return Ok(Err(InputError::Cancelled));
                    }
                }
                let request_id = self.ack.as_ref().map(|ack| ack.id.as_str());
                socket.send(input_frame(self.buffer_id, &command, request_id)).await?;
                if let Some(ack) = &self.ack {
                    ack.written.store(true, Ordering::Release);
                }
                if index == last {
                    if let Some(upload) = &self.upload {
                        upload.phase.store(COMMITTED, Ordering::Release);
                    }
                }
            }
            Ok::<_, Error>(Ok(()))
        };
        match tokio::time::timeout(Duration::from_secs(30), send).await {
            Ok(Ok(result)) => {
                let _ = self.sent.send(result);
                Ok(())
            }
            outcome => {
                if let Some(upload) = &self.upload {
                    // A failed commit write may have left a pending upload.
                    let _ = upload.phase.compare_exchange(
                        COMMIT_STARTED,
                        BEGUN,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                }
                let reason = match outcome {
                    Ok(Err(error)) => format!("Could not send input to WeeChat: {error}"),
                    _ => "Sending input to WeeChat timed out.".into(),
                };
                let _ = self.sent.send(Err(InputError::Failed(reason.clone())));
                Err(reason)
            }
        }
    }
}

fn input_frame(buffer: i64, command: &str, request_id: Option<&str>) -> Message {
    let mut request = serde_json::json!({
        "request": "POST /api/input",
        "body": { "buffer_id": buffer, "command": command },
    });
    if let Some(id) = request_id {
        request["request_id"] = serde_json::json!(id);
    }
    Message::Text(request.to_string())
}
