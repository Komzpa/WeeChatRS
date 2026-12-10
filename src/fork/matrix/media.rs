use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use egui::{ColorImage, Context, TextureHandle};
use sha2::{Digest, Sha256};
use tokio::{
    sync::oneshot::{self, error::TryRecvError},
    task::JoinHandle,
};

use crate::{
    fork::matrix::upload::{InputError, InputReceipt, RelayBatch},
    relay::backend::BackendClient,
};

use super::{
    keys::ConnId,
    meta::{LineMeta, MediaKind},
};

const MAX_BYTES: u64 = 20 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;
const MAX_PIXELS: u64 = 25_000_000;
const MAX_AVATAR_SIDE: u32 = 2048;
const MAX_AVATAR_PIXELS: u64 = 4_000_000;
const AVATAR_RETRY: Duration = Duration::from_secs(600);
const POLL: Duration = Duration::from_millis(500);
const MAX_TEXTURE_SIDE: u32 = 2048;
const MAX_ACTIVE: usize = 4;
const MAX_ENTRIES: usize = 256;
const MAX_CACHE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_AVATAR_TEXTURES: usize = 128;
const MAX_AVATAR_EDGE: u16 = 192;
const MAX_TEXTURES: usize = 12;
const UI_DEADLINE: Duration = Duration::from_secs(30);
const FETCH_DEADLINE: Duration = Duration::from_secs(300);

pub fn image_mxc(meta: &LineMeta) -> Option<&str> {
    let attachment = meta.media.as_ref()?;
    (attachment.kind == MediaKind::Image && !meta.redacted)
        .then_some(attachment.mxc_uri.as_deref())
        .flatten()
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MediaKey {
    pub conn: ConnId,
    pub session: u64,
    pub account: String,
    pub own_mxid: Option<std::sync::Arc<str>>,
    pub uri: String,
}

fn cache_name(key: &MediaKey) -> String {
    let mut hash = Sha256::new();
    hash.update(key.session.to_le_bytes());
    for part in [key.conn.0.as_str(), &key.account, key.own_mxid.as_deref().unwrap_or(""), &key.uri] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    format!("{:x}", hash.finalize())
}

fn path_token(path: &Path) -> Result<&str, String> {
    path.to_str()
        .filter(|value| {
            path.is_absolute()
                && !value.contains(['"', '\'', '\\'])
                && !value.chars().any(|c| c.is_control() || c.is_whitespace())
        })
        .ok_or_else(|| {
            "The Matrix media cache needs an absolute path without spaces, quotes or backslashes."
                .into()
        })
}

fn command(uri: &str, path: &Path) -> Result<String, String> {
    Ok(format!(
        "/matrix media download {uri} {}",
        path_token(path)?
    ))
}

/// A download path in the shape this GUI gives its cache files, from this run or an
/// earlier one. Each run signs its paths with a fresh key, so the signature cannot
/// recognise the plugin's status lines a previous run left in the room; requiring it
/// filled the transcript with download lines after every restart. The shape decides
/// only what is hidden: accepting bytes or removing a file still needs `owns`.
fn gui_cache_path(path: &Path) -> bool {
    let hex = |part: &str, len: usize| {
        part.len() == len && part.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    let in_cache = path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "weechatrs-matrix-media");
    let mut parts = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .split('-');
    in_cache
        && parts.next().is_some_and(|part| hex(part, 64))
        && parts.next().is_some_and(|part| hex(part, 16))
        && parts.next().is_some_and(|part| hex(part, 64))
        && parts.next().is_none()
}

struct CacheDirectory {
    path: PathBuf,
    lock: File,
    secret: [u8; 32],
    files: Mutex<HashSet<PathBuf>>,
}

impl Drop for CacheDirectory {
    fn drop(&mut self) {
        // Release the lock even if a concurrently spawned process inherited
        // the descriptor and has yet to close it on exec.
        let _ = self.lock.unlock();
    }
}

impl CacheDirectory {
    fn open(base: &Path) -> Result<Self, String> {
        let path = base.join("weechatrs-matrix-media");
        path_token(&path)?;
        let result = (|| {
            fs::create_dir_all(base)?;
            let path = base.canonicalize()?.join("weechatrs-matrix-media");
            if let Err(reason) = path_token(&path) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    reason,
                ));
            }
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            let metadata = path.symlink_metadata()?;
            if !metadata.is_dir() {
                return Err(std::io::Error::other(
                    "The cache path is not a real directory.",
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                if metadata.uid() != unsafe { libc::geteuid() } {
                    return Err(std::io::Error::other("The cache has a different owner."));
                }
                fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
            }
            let lock = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path.join(".lock"))?;
            lock.try_lock().map_err(|error| {
                std::io::Error::other(format!("Could not lock the cache: {error}"))
            })?;
            for entry in fs::read_dir(&path)? {
                let entry = entry?;
                if entry.file_name() != ".lock" && !entry.file_type()?.is_dir() {
                    fs::remove_file(entry.path())?;
                }
            }
            Ok(Self {
                path,
                lock,
                secret: rand::random(),
                files: Mutex::default(),
            })
        })();
        result.map_err(|error: std::io::Error| {
            format!("Could not open the Matrix media cache: {error}")
        })
    }

    fn signature(&self, buffer: &str, name: &str) -> String {
        let mut hash = Sha256::new();
        hash.update(self.secret);
        hash.update((buffer.len() as u64).to_le_bytes());
        hash.update(buffer);
        hash.update(name);
        format!("{:x}", hash.finalize())
    }

    fn request_path(&self, key: &MediaKey, buffer: &str) -> PathBuf {
        let name = format!("{}-{:016x}", cache_name(key), rand::random::<u64>());
        self.path
            .join(format!("{name}-{}", self.signature(buffer, &name)))
    }

    fn owns(&self, path: &Path, buffer: &str) -> bool {
        if path.parent() != Some(self.path.as_path()) {
            return false;
        }
        path.file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.rsplit_once('-'))
            .is_some_and(|(name, signature)| self.signature(buffer, name) == signature)
    }

    fn purge_orphans(&self) {
        // The plugin can create a file after a request times out or the relay
        // disconnects. Clean it even when no status ever reaches the GUI.
        if let Ok(directory) = fs::read_dir(&self.path) {
            for entry in directory
                .flatten()
                .filter(|entry| entry.file_name() != ".lock")
            {
                let path = entry.path();
                if !self.files.lock().unwrap().contains(&path) {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }

    fn remove(&self, path: &Path) {
        if path.as_os_str().is_empty() {
            return;
        }
        let mut files = self.files.lock().unwrap();
        files.remove(path);
        let _ = fs::remove_file(path);
    }

    #[cfg(not(test))]
    fn user_cache() -> Result<Self, String> {
        let base = ["XDG_RUNTIME_DIR", "XDG_CACHE_HOME", "LOCALAPPDATA"]
            .into_iter()
            .find_map(|name| std::env::var_os(name).filter(|value| !value.is_empty()))
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
            .ok_or("The user cache directory is unavailable.")?;
        Self::open(&base)
    }
}

fn allowed_dimensions(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_SIDE
        && height <= MAX_SIDE
        && u64::from(width) * u64::from(height) <= MAX_PIXELS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum DecodeTarget {
    Inline,
    Avatar(u16),
}

fn read_image(path: &Path, target: DecodeTarget) -> Result<ColorImage, String> {
    let file =
        File::open(path).map_err(|error| format!("The relay file is unavailable: {error}"))?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("The Matrix image exceeds 20 MiB.".into());
    }
    decode_image(&bytes, target)
}

fn decode_image(bytes: &[u8], target: DecodeTarget) -> Result<ColorImage, String> {
    let reader = || {
        image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|error| error.to_string())
    };
    let (width, height) = reader()?
        .into_dimensions()
        .map_err(|error| error.to_string())?;
    let avatar = matches!(target, DecodeTarget::Avatar(_));
    if !allowed_dimensions(width, height)
        || (avatar
            && (width > MAX_AVATAR_SIDE
                || height > MAX_AVATAR_SIDE
                || u64::from(width) * u64::from(height) > MAX_AVATAR_PIXELS))
    {
        return Err("The Matrix image is too large to decode.".into());
    }
    let mut reader = reader()?;
    let mut limits = image::Limits::default();
    let side = if avatar { MAX_AVATAR_SIDE } else { MAX_SIDE };
    limits.max_image_width = Some(side);
    limits.max_image_height = Some(side);
    limits.max_alloc = Some(if avatar { 48 } else { 128 } * 1024 * 1024);
    reader.limits(limits.clone());
    if let DecodeTarget::Avatar(edge) = target {
        use image::{AnimationDecoder, ImageDecoder, ImageFormat};
        let image = if reader.format() == Some(ImageFormat::Png) {
            let mut png = image::codecs::png::PngDecoder::new(Cursor::new(bytes))
                .map_err(|error| error.to_string())?;
            png.set_limits(limits).map_err(|error| error.to_string())?;
            if png.is_apng().map_err(|error| error.to_string())? {
                let frame = png
                    .apng()
                    .map_err(|error| error.to_string())?
                    .into_frames()
                    .next()
                    .ok_or("The Matrix avatar has no frame.")?
                    .map_err(|error| error.to_string())?;
                image::DynamicImage::ImageRgba8(frame.into_buffer())
            } else {
                image::DynamicImage::from_decoder(png).map_err(|error| error.to_string())?
            }
        } else {
            // The GIF and WebP image decoders return the first frame.
            reader.decode().map_err(|error| error.to_string())?
        };
        return Ok(crate::fork::ui::avatars::thumbnail(&image, u32::from(edge)));
    }
    let mut image = reader.decode().map_err(|error| error.to_string())?;
    if width > MAX_TEXTURE_SIDE || height > MAX_TEXTURE_SIDE {
        image = image.thumbnail(MAX_TEXTURE_SIDE, MAX_TEXTURE_SIDE);
    }
    let rgba = image.into_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Inline,
    Avatar,
}

impl DecodeTarget {
    fn kind(self) -> Kind {
        match self {
            Self::Inline => Kind::Inline,
            Self::Avatar(_) => Kind::Avatar,
        }
    }
}

impl Kind {
    fn other(self) -> Self {
        match self {
            Self::Inline => Self::Avatar,
            Self::Avatar => Self::Inline,
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    fn fetch_deadline(self) -> Duration {
        match self {
            Self::Inline => FETCH_DEADLINE,
            Self::Avatar => UI_DEADLINE,
        }
    }
}

enum Status {
    Downloading(InputReceipt),
    AwaitingFile,
    Decoding(oneshot::Receiver<Result<ColorImage, String>>),
    Idle,
}

impl Status {
    fn fetching(&self) -> bool {
        matches!(self, Self::Downloading(_) | Self::AwaitingFile)
    }

    fn active(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}

struct Failure {
    reason: String,
    retry: Option<Instant>,
}

struct Entry {
    path: PathBuf,
    status: Status,
    deadline: Instant,
    ui_deadline: Instant,
    touched: u64,
    image_size: Option<egui::Vec2>,
    target: DecodeTarget,
    bytes: u64,
    inline_requested: bool,
    failures: [Option<Failure>; 2],
}

impl Entry {
    fn fail(&mut self, reason: String, retry: Option<Instant>) {
        self.failures[self.target.kind().index()] = Some(Failure { reason, retry });
        self.status = Status::Idle;
    }
}

struct Texture {
    handle: TextureHandle,
    touched: u64,
    frame: u64,
    painted: bool,
}

#[derive(Clone, Default)]
struct AvatarFrame {
    frame: u64,
    painted: usize,
    deferred: usize,
}

impl AvatarFrame {
    fn update(ctx: &Context, update: impl FnOnce(&mut Self)) {
        let id = egui::Id::unique("matrix-avatar-frame");
        if ctx.data(|data| data.get_temp::<Self>(id)).is_none() {
            ctx.on_end_pass(
                "Matrix avatar visibility",
                Arc::new(move |ctx| {
                    let frame = ctx.cumulative_frame_nr();
                    if ctx
                        .data(|data| data.get_temp::<Self>(id))
                        .is_some_and(|state| {
                            state.frame == frame && state.painted < state.deferred
                        })
                    {
                        // A ready texture left the viewport. Let its slot age out.
                        ctx.request_repaint_after(POLL);
                    }
                }),
            );
        }
        let frame = ctx.cumulative_frame_nr();
        ctx.data_mut(|data| {
            let state = data.get_temp_mut_or_default::<Self>(id);
            if state.frame != frame {
                *state = Self {
                    frame,
                    ..Self::default()
                };
            }
            update(state);
        });
    }
}

#[derive(Default)]
pub struct Cache {
    root: Option<Result<Arc<CacheDirectory>, String>>,
    entries: HashMap<MediaKey, Entry>,
    textures: HashMap<(MediaKey, DecodeTarget), Texture>,
    workers: Vec<(Kind, JoinHandle<()>)>,
    waiting: [Option<u64>; 2],
    touch: u64,
    sweep_started: bool,
    #[cfg(test)]
    _test_base: Option<tempfile::TempDir>,
}

impl Drop for Cache {
    fn drop(&mut self) {
        if let Ok(root) = self.directory() {
            for entry in self.entries.values() {
                root.remove(&entry.path);
            }
        }
    }
}

pub enum Preview<'a> {
    Offscreen,
    Space(egui::Vec2),
    Waiting,
    Loading,
    Image(&'a TextureHandle),
    Failed(&'a str),
}

impl Cache {
    pub fn reset_connection(&mut self, conn: &str) {
        let root = self.root.as_ref().and_then(|root| root.as_ref().ok());
        self.entries.retain(|key, entry| {
            if key.conn.0 != conn {
                return true;
            }
            if let Some(root) = root {
                root.remove(&entry.path);
            }
            false
        });
        self.textures.retain(|(key, _), _| key.conn.0 != conn);
        // Keep the worker handles until the blocking closures actually exit.
    }

    pub fn initialize(&mut self) {
        #[cfg(not(test))]
        self.root
            .get_or_insert_with(|| CacheDirectory::user_cache().map(Arc::new));
        if self.sweep_started {
            return;
        }
        if let (Ok(root), Ok(runtime)) = (self.directory(), tokio::runtime::Handle::try_current()) {
            let directory = Arc::downgrade(root);
            runtime.spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    let Some(root) = directory.upgrade() else {
                        break;
                    };
                    if tokio::task::spawn_blocking(move || root.purge_orphans())
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            });
            self.sweep_started = true;
        }
    }

    fn directory(&self) -> Result<&Arc<CacheDirectory>, String> {
        self.root
            .as_ref()
            .ok_or("The Matrix media cache has not been initialized.")?
            .as_ref()
            .map_err(String::clone)
    }

    pub fn contains_inline(&self, key: &MediaKey) -> bool {
        self.entries.get(key).is_some_and(|entry| entry.inline_requested)
    }

    pub fn preview(
        &mut self,
        ctx: &Context,
        key: MediaKey,
        client: &dyn BackendClient,
        buffer: &str,
        target: Weak<()>,
        visible: bool,
    ) -> Preview<'_> {
        self.variant(ctx, key, client, buffer, target, visible, DecodeTarget::Inline)
    }

    pub fn avatar(
        &mut self,
        ctx: &Context,
        key: MediaKey,
        client: &dyn BackendClient,
        buffer: &str,
        target: Weak<()>,
        edge: u16,
    ) -> Preview<'_> {
        self.variant(
            ctx,
            key,
            client,
            buffer,
            target,
            true,
            DecodeTarget::Avatar(edge.clamp(1, MAX_AVATAR_EDGE)),
        )
    }

    fn variant(
        &mut self,
        ctx: &Context,
        key: MediaKey,
        client: &dyn BackendClient,
        buffer: &str,
        target: Weak<()>,
        visible: bool,
        decode: DecodeTarget,
    ) -> Preview<'_> {
        self.touch += 1;
        let frame = ctx.cumulative_frame_nr();
        let kind = decode.kind();
        let texture_key = (key.clone(), decode);
        if self.textures.contains_key(&texture_key) {
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.touched = self.touch;
            }
            let texture = self.textures.get_mut(&texture_key).unwrap();
            texture.touched = self.touch;
            if visible && kind == Kind::Avatar {
                if !texture.painted || texture.frame != frame {
                    AvatarFrame::update(ctx, |state| state.painted += 1);
                }
                texture.frame = frame;
                texture.painted = true;
            }
            return Preview::Image(&texture.handle);
        }
        let now = Instant::now();
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.touched = self.touch;
            entry.inline_requested |= visible && kind == Kind::Inline;
        }
        if self.entries.get(&key).is_some_and(|entry| {
            entry.failures[kind.index()]
                .as_ref()
                .is_some_and(|failure| {
                    failure
                        .retry
                        .is_none_or(|retry| entry.bytes == 0 && now < retry)
                        || !visible
                })
        }) {
            let failure = self.entries[&key].failures[kind.index()].as_ref().unwrap();
            if visible {
                if let Some(retry) = failure.retry {
                    ctx.request_repaint_after(retry.saturating_duration_since(now));
                }
            }
            return Preview::Failed(&failure.reason);
        }
        if let Some(entry) = self.entries.get(&key).filter(|entry| entry.status.active()) {
            if entry.status.fetching() && now >= entry.ui_deadline && kind == entry.target.kind() {
                return Preview::Failed("The relay has not provided the Matrix image yet.");
            }
            return Preview::Loading;
        }
        if !visible {
            return self
                .entries
                .get(&key)
                .and_then(|entry| entry.image_size)
                .map_or(Preview::Offscreen, Preview::Space);
        }
        if kind == Kind::Avatar && !self.avatar_space(frame, false) {
            let ready = self.textures.keys()
                .filter(|(_, target)| target.kind() == Kind::Avatar)
                .count();
            AvatarFrame::update(ctx, |state| state.deferred = ready);
            return Preview::Offscreen;
        }
        if !self.admit(kind, frame, ctx) {
            return Preview::Waiting;
        }
        if self.entries.get(&key).is_some_and(|entry| entry.bytes > 0) {
            if kind == Kind::Avatar {
                self.avatar_space(frame, true);
            }
            self.read(&key, decode, now);
        } else {
            self.begin(key.clone(), buffer, target, client, decode, now);
        }
        if let Some(failure) = &self.entries[&key].failures[kind.index()] {
            return Preview::Failed(&failure.reason);
        }
        ctx.request_repaint_after(POLL);
        Preview::Loading
    }

    fn avatar_space(&mut self, frame: u64, reserve: bool) -> bool {
        let count = self
            .textures
            .keys()
            .filter(|(_, target)| target.kind() == Kind::Avatar)
            .count()
            + self
                .entries
                .values()
                .filter(|entry| {
                    entry.target.kind() == Kind::Avatar
                        && matches!(entry.status, Status::Decoding(_))
                })
                .count();
        if count < MAX_AVATAR_TEXTURES {
            return true;
        }
        let victim = self
            .textures
            .iter()
            .filter(|((_, target), texture)| {
                target.kind() == Kind::Avatar && texture.frame + 1 < frame
            })
            .min_by_key(|(_, texture)| texture.touched);
        match victim {
            Some((key, _)) => {
                if reserve {
                    let key = key.clone();
                    self.textures.remove(&key);
                }
                true
            }
            None => false,
        }
    }

    fn admit(&mut self, kind: Kind, frame: u64, ctx: &Context) -> bool {
        self.workers.retain(|(_, worker)| !worker.is_finished());
        let slots = self
            .entries
            .values()
            .filter(|entry| entry.status.fetching())
            .map(|entry| entry.target.kind())
            .chain(self.workers.iter().map(|(kind, _)| *kind));
        let mut counts = [0; 2];
        for slot in slots {
            counts[slot.index()] += 1;
        }
        let competing = self.waiting[kind.other().index()].is_some_and(|seen| seen + 1 >= frame);
        let owns_three = counts[kind.index()] >= MAX_ACTIVE - 1;
        // Give the later-drawn surface a chance to use the fourth slot in
        // this frame. A homogeneous viewport can use it on the next frame.
        let waited = self.waiting[kind.index()].is_some_and(|seen| seen + 1 == frame);
        let full = counts.iter().sum::<usize>() >= MAX_ACTIVE;
        if full || (owns_three && (competing || !waited)) {
            self.waiting[kind.index()] = Some(frame);
            if !full {
                // The fourth slot is reserved for the later-drawn consumer for one frame.
                ctx.request_repaint_after(POLL);
            }
            return false;
        }
        true
    }

    fn evict_entry(&mut self, reclaim_bytes: bool) -> bool {
        let Some(victim) = self
            .entries
            .iter()
            .filter(|(_, entry)| !entry.status.active() && (!reclaim_bytes || entry.bytes > 0))
            .min_by_key(|(_, entry)| entry.touched)
            .map(|(key, _)| key.clone())
        else {
            return false;
        };
        let mut entry = self.entries.remove(&victim).unwrap();
        if let Ok(root) = self.directory() {
            root.remove(&entry.path);
        }
        self.textures.remove(&(victim.clone(), DecodeTarget::Inline));
        // Disk pressure frees the original while preserving terminal failures
        // and download cooldowns for the two consumers.
        if reclaim_bytes && entry.failures.iter().any(Option::is_some) {
            entry.path.clear();
            entry.bytes = 0;
            self.entries.insert(victim, entry);
        }
        true
    }

    fn begin(
        &mut self,
        key: MediaKey,
        buffer: &str,
        target: Weak<()>,
        client: &dyn BackendClient,
        decode: DecodeTarget,
        now: Instant,
    ) {
        if self.entries.len() >= MAX_ENTRIES && !self.entries.contains_key(&key) {
            self.evict_entry(false);
        }
        let kind = decode.kind();
        let request = (|| {
            let (_, raw_id) = buffer.split_once('/').ok_or("Invalid Matrix buffer.")?;
            let raw_id = raw_id.parse().map_err(|_| "Invalid Matrix buffer ID.")?;
            let root = self.directory()?;
            let path = root.request_path(&key, buffer);
            let command = command(&key.uri, &path)?;
            let (batch, rx) = RelayBatch::input(key.session, raw_id, target, command);
            root.files.lock().unwrap().insert(path.clone());
            if !client.queue_matrix_input(batch) {
                root.remove(&path);
                return Err("The relay disconnected before requesting the Matrix image.".into());
            }
            Ok((path, rx))
        })();
        let entry = self.entries.entry(key).or_insert_with(|| Entry {
            path: PathBuf::new(),
            status: Status::Idle,
            deadline: now,
            ui_deadline: now,
            touched: self.touch,
            image_size: None,
            target: decode,
            bytes: 0,
            inline_requested: false,
            failures: [None, None],
        });
        entry.target = decode;
        entry.inline_requested |= kind == Kind::Inline;
        entry.failures[kind.index()] = None;
        match request {
            Ok((path, rx)) => {
                entry.path = path;
                entry.deadline = now + kind.fetch_deadline();
                entry.ui_deadline = now + UI_DEADLINE;
                entry.status = Status::Downloading(rx);
            }
            Err(reason) => entry.fail(reason, None),
        }
    }

    fn read(&mut self, key: &MediaKey, target: DecodeTarget, now: Instant) {
        self.read_with(key, target, now, read_image);
    }

    fn read_with(
        &mut self,
        key: &MediaKey,
        target: DecodeTarget,
        now: Instant,
        decode: impl FnOnce(&Path, DecodeTarget) -> Result<ColorImage, String> + Send + 'static,
    ) {
        let entry = self.entries.get_mut(key).unwrap();
        let (tx, rx) = oneshot::channel();
        let path = entry.path.clone();
        let worker = tokio::task::spawn_blocking(move || {
            let _ = tx.send(decode(&path, target));
        });
        self.workers.push((target.kind(), worker));
        entry.target = target;
        entry.failures[target.kind().index()] = None;
        entry.deadline = now + UI_DEADLINE;
        entry.status = Status::Decoding(rx);
    }

    /// True for a status line about a GUI cache download, whichever run asked for it.
    pub fn is_gui_diagnostic(message: &str) -> bool {
        Self::parse_diagnostic(message).is_some_and(|(path, _)| gui_cache_path(Path::new(path)))
    }

    fn parse_diagnostic(message: &str) -> Option<(&str, Option<Result<(), &str>>)> {
        let message = message.strip_prefix("matrix: ")?;
        let (path, result) = if let Some(path) = message.strip_prefix("Downloading media to ") {
            (path, None)
        } else if let Some(path) = message.strip_prefix("Successfully downloaded media to ") {
            (path, Some(Ok(())))
        } else if let Some((path, _)) = message
            .strip_prefix("Error writing media to ")
            .and_then(|tail| tail.split_once(": "))
        {
            (path, Some(Err(message)))
        } else {
            // Backend directory errors and generic fetch errors do not identify
            // a single download path and can also come from a manual command.
            return None;
        };
        Some((path, result))
    }

    /// Returns whether the line is hidden. Accept bytes only after a path-bearing
    /// completion for a path this run signed for this buffer, once the file is closed.
    pub fn status_line(&mut self, buffer: &str, message: &str) -> bool {
        let Some((path, result)) = Self::parse_diagnostic(message) else {
            return false;
        };
        let path = Path::new(path);
        if !gui_cache_path(path) {
            return false;
        }
        let Ok(root) = self.directory().cloned() else {
            return true;
        };
        if !root.owns(path, buffer) {
            return true;
        }
        let Some(result) = result else { return true };
        let Some((key, entry)) = self
            .entries
            .iter_mut()
            .find(|(_, entry)| entry.path == path)
        else {
            root.remove(path);
            return true;
        };
        if !entry.status.fetching() {
            return true;
        }
        let now = Instant::now();
        if entry.target.kind() == Kind::Avatar && now >= entry.deadline {
            root.remove(path);
            entry.path.clear();
            entry.fail(
                "The relay did not provide the Matrix avatar in time.".into(),
                Some(now + AVATAR_RETRY),
            );
            return true;
        }
        let complete = result.map_err(str::to_owned).and_then(|()| {
            let metadata = path.symlink_metadata().map_err(|error| error.to_string())?;
            if !metadata.is_file() || metadata.len() == 0 {
                return Err("The relay did not provide a Matrix image file.".into());
            }
            if metadata.len() > MAX_BYTES {
                return Err("The Matrix image exceeds 20 MiB.".into());
            }
            Ok(metadata.len())
        });
        match complete {
            Ok(bytes) => {
                entry.bytes = bytes;
                entry.status = Status::Idle;
                let key = key.clone();
                // Preserve eager inline decoding. Avatars may have scrolled out
                // of view by the time the relay provides the file.
                if entry.target == DecodeTarget::Inline {
                    self.read(&key, DecodeTarget::Inline, Instant::now());
                }
                self.enforce_disk_budget();
            }
            Err(reason) => {
                root.remove(path);
                entry.path.clear();
                entry.fail(reason, None);
            }
        }
        true
    }

    fn enforce_disk_budget(&mut self) {
        while self.entries.values().map(|entry| entry.bytes).sum::<u64>() > MAX_CACHE_BYTES {
            if !self.evict_entry(true) {
                break;
            }
        }
    }

    pub fn tick(&mut self, ctx: &Context, now: Instant) {
        let frame = ctx.cumulative_frame_nr();
        let root = self.root.as_ref().and_then(|root| root.as_ref().ok());
        for (key, entry) in &mut self.entries {
            if !entry.status.active() {
                continue;
            }
            if now >= entry.deadline {
                let fetching = entry.status.fetching();
                let retry =
                    (fetching && entry.target.kind() == Kind::Avatar).then(|| now + AVATAR_RETRY);
                if fetching {
                    if let Some(root) = root {
                        root.remove(&entry.path);
                    }
                    entry.path.clear();
                }
                entry.fail(
                    "The relay did not provide a usable Matrix image in time.".into(),
                    retry,
                );
                continue;
            }
            match &mut entry.status {
                Status::Downloading(rx) => match rx.try_recv() {
                    Ok(Ok(())) => entry.status = Status::AwaitingFile,
                    Ok(Err(reason @ (InputError::Stale | InputError::Cancelled))) => {
                        if let Some(root) = root {
                            root.remove(&entry.path);
                        }
                        entry.path.clear();
                        entry.fail(reason.to_string(), None);
                    }
                    // A transport failure can occur after the peer received the frame.
                    Ok(Err(InputError::Failed(_))) | Err(TryRecvError::Closed) => {
                        entry.status = Status::AwaitingFile;
                    }
                    Err(TryRecvError::Empty) => {}
                },
                Status::Decoding(rx) => match rx.try_recv() {
                    Ok(Ok(image)) => {
                        let name = if entry.target == DecodeTarget::Inline {
                            entry.image_size =
                                Some(egui::vec2(image.size[0] as f32, image.size[1] as f32));
                            "Matrix image"
                        } else {
                            "Matrix avatar"
                        };
                        let handle = ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
                        self.textures.insert(
                            (key.clone(), entry.target),
                            Texture {
                                handle,
                                touched: entry.touched,
                                frame,
                                painted: false,
                            },
                        );
                        entry.status = Status::Idle;
                    }
                    Ok(Err(reason)) => entry.fail(reason, None),
                    Err(TryRecvError::Closed) => {
                        entry.fail("Matrix image decoding stopped.".into(), None);
                    }
                    Err(TryRecvError::Empty) => {}
                },
                _ => {}
            }
            match entry.status {
                Status::Downloading(_) | Status::Decoding(_) => {
                    ctx.request_repaint_after(POLL.min(entry.deadline - now));
                }
                Status::AwaitingFile => {
                    let wake = if now < entry.ui_deadline { entry.ui_deadline } else { entry.deadline };
                    ctx.request_repaint_after(wake - now);
                }
                Status::Idle => {}
            }
        }
        while self
            .textures
            .keys()
            .filter(|(_, target)| target.kind() == Kind::Inline)
            .count()
            > MAX_TEXTURES
        {
            let victim = self
                .textures
                .iter()
                .filter(|((_, target), _)| target.kind() == Kind::Inline)
                .min_by_key(|(_, texture)| texture.touched)
                .map(|(key, _)| key.clone())
                .unwrap();
            self.textures.remove(&victim);
        }
        self.workers.retain(|(_, worker)| !worker.is_finished());
        self.enforce_disk_budget();
        // A decode may outlive the entry that owned it and still hold admission.
        if !self.workers.is_empty() {
            ctx.request_repaint_after(POLL);
        }
    }
}

#[cfg(test)]
#[path = "media/review_tests.rs"]
mod review_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fork::ui::attach::tests::Harness, ui::app::WeeChatApp};

    pub(super) fn key() -> MediaKey {
        MediaKey {
            conn: ConnId::from("relay"),
            session: 5,
            account: "home".into(),
            own_mxid: None,
            uri: "mxc://example.org/image".into(),
        }
    }

    pub(super) fn cache() -> Cache {
        let directory = tempfile::tempdir_in(".").unwrap();
        let root = CacheDirectory::open(&directory.path().canonicalize().unwrap());
        assert!(root.is_ok(), "{:?}", root.as_ref().err());
        let mut cache = Cache::default();
        cache.root = Some(root.map(Arc::new));
        cache._test_base = Some(directory);
        cache
    }

    pub(super) fn preview<'a>(
        app: &WeeChatApp,
        cache: &'a mut Cache,
        ctx: &Context,
        key: MediaKey,
    ) -> Preview<'a> {
        let (client, _) = app.client_for_buffer("relay/7").unwrap();
        let target = app.fork.matrix.relay_target("relay/7").unwrap();
        cache.preview(ctx, key, client, "relay/7", target, true)
    }

    pub(super) fn png() -> Vec<u8> {
        let mut bytes = Vec::new();
        let image = image::RgbaImage::from_pixel(8, 8, image::Rgba([12, 34, 56, 255]));
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn matrix_media_cache_name_is_path_safe() {
        let mut key = key();
        key.uri = "mxc://example.org/../../some-file".into();
        let name = cache_name(&key);
        assert_eq!(name.len(), 64);
        assert!(name.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let original = key.clone();
        key.conn = ConnId::from("other");
        assert_ne!(cache_name(&key), cache_name(&original));
        key = original.clone();
        key.account = "alt".into();
        assert_ne!(cache_name(&key), cache_name(&original));
        key = original.clone();
        key.own_mxid = Some(std::sync::Arc::from("@different:example.org"));
        assert_ne!(cache_name(&key), cache_name(&original));
        key = original.clone();
        key.session += 1;
        assert_ne!(cache_name(&key), cache_name(&original));
    }

    #[test]
    fn matrix_media_download_path_is_one_weechat_argument() {
        // hook-command.c:724-728 calls string_split with a space separator,
        // no quote set, and STRIP_LEFT | STRIP_RIGHT | COLLAPSE_SEPS.
        let split = |text: &str| {
            text.split(' ')
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let uri = "mxc://example.org/image";
        let path = "/tmp/weechatrs-matrix-media/request";
        let input = command(uri, Path::new(path)).unwrap();
        assert_eq!(split(&input), ["/matrix", "media", "download", uri, path]);
        for bad in [
            "relative",
            "/tmp/a path",
            "/tmp/bad\npath",
            "/tmp/back\\slash",
            "/tmp/\"quoted\"",
        ] {
            assert!(command(uri, Path::new(bad)).is_err(), "{bad:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn startup_purges_late_downloads_from_the_private_cache() {
        use std::os::unix::fs::PermissionsExt;
        let base = tempfile::tempdir_in(".").unwrap();
        let base = base.path().canonicalize().unwrap();
        let root = CacheDirectory::open(&base).unwrap();
        assert_eq!(
            root.path.metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(
            CacheDirectory::open(&base).is_err(),
            "an active cache must not be swept"
        );
        let late = root.path.join("late-download");
        drop(root);
        // The relay can still finish after the GUI releases its cache.
        fs::write(&late, b"original bytes").unwrap();
        let root = CacheDirectory::open(&base).unwrap();
        assert!(root.path.is_absolute());
        assert!(!late.exists());
        assert!(CacheDirectory::open(&base.join("space in path")).is_err());
    }

    #[test]
    fn preview_ui_timeout_keeps_the_relay_slot_until_a_reply_or_long_deadline() {
        let harness = Harness::new();
        let mut cache = cache();
        let ctx = Context::default();
        let mut keys = Vec::new();
        for i in 0..=MAX_ACTIVE {
            let mut key = key();
            key.uri = format!("mxc://example.org/image{i}");
            keys.push(key);
        }
        for (index, key) in keys[..MAX_ACTIVE].iter().enumerate() {
            if index == MAX_ACTIVE - 1 {
                assert!(matches!(
                    preview(&harness.app, &mut cache, &ctx, key.clone()),
                    Preview::Waiting
                ));
                ctx.run_ui(Default::default(), |_| {})
                    .drop_without_applying_deltas();
            }
            assert!(matches!(
                preview(&harness.app, &mut cache, &ctx, key.clone()),
                Preview::Loading
            ));
        }
        let started = Instant::now();
        cache.tick(&ctx, started + UI_DEADLINE + Duration::from_secs(1));
        let extra = keys.last().unwrap();
        assert!(matches!(
            preview(&harness.app, &mut cache, &ctx, extra.clone()),
            Preview::Waiting
        ));
        assert_eq!(harness.batches.lock().unwrap().len(), MAX_ACTIVE);

        let path = cache.entries[&keys[0]].path.display();
        let reply = format!("matrix: Error writing media to {path}: test error");
        assert!(cache.status_line("relay/7", &reply));
        ctx.run_ui(Default::default(), |_| {})
            .drop_without_applying_deltas();
        assert!(matches!(
            preview(&harness.app, &mut cache, &ctx, extra.clone()),
            Preview::Loading
        ));
        assert_eq!(harness.batches.lock().unwrap().len(), MAX_ACTIVE + 1);
        cache.tick(&ctx, started + FETCH_DEADLINE + Duration::from_secs(1));
        assert!(cache.entries.values().all(|entry| !entry.status.active()));
    }

    #[test]
    fn inline_decode_rejects_excessive_dimensions_and_pixel_counts() {
        assert!(allowed_dimensions(4096, 4096));
        assert!(!allowed_dimensions(8193, 1));
        assert!(!allowed_dimensions(6000, 6000));
        assert!(!allowed_dimensions(0, 5));
    }

    #[test]
    fn stalled_partial_matrix_image_is_not_accepted_as_complete() {
        let harness = Harness::new();
        let mut cache = cache();
        let ctx = Context::default();
        let key = key();
        let bytes = png();
        assert!(decode_image(&bytes, DecodeTarget::Inline).is_ok());
        assert!(decode_image(&bytes[..bytes.len() / 2], DecodeTarget::Inline).is_err());

        assert!(matches!(
            preview(&harness.app, &mut cache, &ctx, key.clone()),
            Preview::Loading
        ));
        let entry = &cache.entries[&key];
        fs::write(&entry.path, &bytes[..bytes.len() / 2]).unwrap();
        let after_timeout = entry.deadline + Duration::from_secs(1);
        cache.tick(&ctx, after_timeout);
        assert!(matches!(
            preview(&harness.app, &mut cache, &ctx, key),
            Preview::Failed(_)
        ));
        assert!(cache.textures.is_empty());
    }

    #[tokio::test]
    async fn matrix_media_request_survives_image_cache_eviction() {
        let harness = Harness::new();
        let mut cache = cache();
        let ctx = Context::default();
        let key = key();
        assert!(matches!(
            preview(&harness.app, &mut cache, &ctx, key.clone()),
            Preview::Loading
        ));
        cache.textures.clear();
        assert!(matches!(
            preview(&harness.app, &mut cache, &ctx, key.clone()),
            Preview::Loading
        ));
        let batch = harness.batches.lock().unwrap().pop().unwrap();
        assert!(harness.batches.lock().unwrap().is_empty());
        let path = cache.entries[&key].path.clone();
        assert_eq!(batch.session, 5);
        assert_eq!(batch.buffer_id, 7);
        assert_eq!(
            batch.commands,
            [format!(
                "/matrix media download mxc://example.org/image {}",
                path.display()
            )]
        );

        fs::write(&path, png()).unwrap();
        assert!(cache.status_line(
            "relay/7",
            &format!(
                "matrix: Successfully downloaded media to {}",
                path.display()
            )
        ));
        for attempt in 0..2 {
            tokio::time::timeout(Duration::from_secs(3), async {
                while cache.entries[&key].status.active() {
                    cache.tick(&ctx, Instant::now());
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(
                matches!(preview(&harness.app, &mut cache, &ctx, key.clone()), Preview::Image(texture) if texture.size() == [8, 8])
            );
            if attempt == 0 {
                cache.textures.clear();
                assert!(matches!(
                    preview(&harness.app, &mut cache, &ctx, key.clone()),
                    Preview::Loading
                ));
            }
        }
        assert!(harness.batches.lock().unwrap().is_empty());
    }

    #[cfg(test)]
    impl Cache {
        pub(in crate::fork) fn for_test() -> Self {
            cache()
        }

        pub(in crate::fork) fn avatar_texture_count(&self) -> usize {
            self.textures.keys().filter(|(_, target)| matches!(target, DecodeTarget::Avatar(_))).count()
        }
    }
}
