//! Shared OpenHarmony pasteboard helpers that never block the UI thread.
//!
//! `openharmony-ability` 1.0 runs the whole `winit`/`eframe` event loop on the ArkTS main thread,
//! and every pasteboard or permission bridge call is answered by a callback on that same thread.
//! Waiting synchronously for a read (`block_on`, `recv`, `recv_timeout`) from UI code therefore
//! deadlocks the app until the wait gives up. Reads here are always asynchronous:
//!
//! * [`ClipboardHelper`] serializes writes on a [`CommandQueue`].
//! * [`AsyncClipboard`] answers synchronous app hooks from a cache. A miss starts one background
//!   read (deduplicated with an in-flight flag), returns `None` immediately, and when the read
//!   finishes it stores the result, raises [`AsyncClipboard::take_arrived`] and wakes egui with
//!   `request_repaint()`, so the host can replay the paste on the next frame.

use openharmony_ability::OpenHarmonyApp;
use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use winit::platform::ohos::{
    drag_drop,
    plugins::{
        clipboard::{ClipboardClient, ClipboardContent, ClipboardMimeContent, ClipboardMimeSnapshot},
        permission::PermissionExt as _,
    },
    task::{self, CommandQueue},
};

/// Permission every pasteboard read needs.
pub const READ_PERMISSION: &str = "ohos.permission.READ_PASTEBOARD";
/// Largest total payload written to or accepted from the pasteboard.
pub const MAX_CLIPBOARD_BYTES: usize = 16 * 1024 * 1024;
/// Largest image file followed from a copied file URI.
pub const MAX_IMAGE_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// How long a finished read stays valid for the paste that asked for it.
///
/// The value is consumed by the replayed paste on the next frame; the bound only stops a result
/// nobody consumed from answering a much later paste after the pasteboard may have changed.
pub const READY_TTL: Duration = Duration::from_secs(5);
/// Minimum interval between two background format probes started by [`AsyncClipboard::has`].
pub const PROBE_INTERVAL: Duration = Duration::from_millis(750);

/// Ordered asynchronous OpenHarmony pasteboard writer.
#[derive(Clone)]
pub struct ClipboardHelper {
    ability: OpenHarmonyApp,
    commands: Arc<CommandQueue>,
}

impl ClipboardHelper {
    pub fn new(ability: OpenHarmonyApp) -> Self {
        Self { ability, commands: Arc::default() }
    }

    pub fn ability(&self) -> &OpenHarmonyApp {
        &self.ability
    }

    /// Native pasteboard change counter (API 18+). This is a native IPC; call it from worker
    /// tasks, not once per frame on the UI thread.
    pub fn revision(&self) -> Option<u32> {
        revision(&self.ability)
    }

    /// Write plain text to the system pasteboard asynchronously.
    pub fn write_text(&self, text: String) {
        if text.len() > MAX_CLIPBOARD_BYTES {
            log::warn!("Clipboard text exceeds 16 MB; not copied");
            return;
        }
        self.push_write(vec![ClipboardMimeContent { mime: "text/plain".into(), data: text.into_bytes() }], "text");
    }

    /// Write an RGBA8 image to the system pasteboard asynchronously.
    pub fn write_image(&self, width: u32, height: u32, rgba: Vec<u8>) {
        let ability = self.ability.clone();
        self.commands.push(async move {
            let result = async { ClipboardClient::new(&ability)?.write_image(&rgba, width, height).await }.await;
            if let Err(error) = result {
                log::warn!("OHOS pasteboard image write failed: {error}");
            }
        });
    }

    /// Write multiple MIME representations (bounded to 16 MiB) asynchronously.
    pub fn write_mime(&self, contents: Vec<ClipboardMimeContent>) -> Result<(), String> {
        let total = contents.iter().try_fold(0usize, |acc, item| acc.checked_add(item.data.len()));
        if total.is_none_or(|len| len > MAX_CLIPBOARD_BYTES) {
            return Err("Clipboard content exceeds 16 MB".into());
        }
        self.push_write(contents, "mime");
        Ok(())
    }

    fn push_write(&self, contents: Vec<ClipboardMimeContent>, what: &'static str) {
        let ability = self.ability.clone();
        self.commands.push(async move {
            let result = async { ClipboardClient::new(&ability)?.write_mime(contents).await }.await;
            if let Err(error) = result {
                log::warn!("OHOS pasteboard {what} write failed: {error}");
            }
        });
    }
}

/// Native pasteboard change counter when available (API 18+). Native IPC: keep it off per-frame
/// UI paths.
pub fn revision(ability: &OpenHarmonyApp) -> Option<u32> {
    ClipboardClient::new(ability).ok()?.revision().ok()
}

async fn ensure_read_permission(ability: &OpenHarmonyApp) -> Result<(), String> {
    let results = ability.request_permission(READ_PERMISSION).await.map_err(|error| error.to_string())?;
    if results.iter().any(|result| result.code != 0) {
        // The pasteboard service makes the final decision (it may still allow a user-initiated
        // read); a refused read surfaces as the read's own error.
        log::warn!("READ_PASTEBOARD was not granted; attempting the pasteboard read anyway");
    }
    Ok(())
}

/// Request `ohos.permission.READ_PASTEBOARD` and read plain text. Await it from a worker task.
pub async fn read_text_async(ability: &OpenHarmonyApp) -> Result<Option<String>, String> {
    ensure_read_permission(ability).await?;
    ClipboardClient::new(ability).map_err(|error| error.to_string())?.read_text().await.map_err(|error| error.to_string())
}

/// Request `ohos.permission.READ_PASTEBOARD` and read text, PNG image, and file URIs. Await it
/// from a worker task.
pub async fn read_content_async(ability: &OpenHarmonyApp) -> Result<ClipboardContent, String> {
    ensure_read_permission(ability).await?;
    ClipboardClient::new(ability).map_err(|error| error.to_string())?.read_content().await.map_err(|error| error.to_string())
}

/// Request `ohos.permission.READ_PASTEBOARD` and read the given MIME representations, bounded to
/// 16 MiB in total. Await it from a worker task.
pub async fn read_mime_async(ability: &OpenHarmonyApp, mimes: Vec<String>, list: bool) -> Result<ClipboardMimeSnapshot, String> {
    ensure_read_permission(ability).await?;
    let snapshot = ClipboardClient::new(ability)
        .map_err(|error| error.to_string())?
        .read_mime(mimes, list)
        .await
        .map_err(|error| error.to_string())?;
    let total = snapshot.contents.iter().try_fold(0usize, |acc, item| acc.checked_add(item.data.len()));
    if total.is_none_or(|len| len > MAX_CLIPBOARD_BYTES) {
        return Err("Clipboard content exceeds 16 MB".into());
    }
    Ok(snapshot)
}

/// MIME types currently offered by the pasteboard (no content is read). Await it from a worker
/// task.
pub async fn available_mimes_async(ability: &OpenHarmonyApp) -> Result<Vec<String>, String> {
    let snapshot = ClipboardClient::new(ability)
        .map_err(|error| error.to_string())?
        .read_mime(Vec::new(), true)
        .await
        .map_err(|error| error.to_string())?;
    Ok(snapshot.available)
}

/// PNG bytes from a pasteboard snapshot: the direct `image/png` record or the first readable
/// image file (bounded to 64 MiB) referenced by a copied file URI. Runs file I/O; call it from a
/// worker.
pub fn png_from_content(content: &ClipboardContent) -> Option<Vec<u8>> {
    if let Some(png) = content.png.as_ref() {
        return Some(png.clone());
    }
    content.uris.iter().filter_map(|uri| drag_drop::file_path(uri)).find_map(|path| {
        let len = std::fs::metadata(&path).ok()?.len();
        if len == 0 || len > MAX_IMAGE_FILE_BYTES {
            return None;
        }
        std::fs::read(path).ok()
    })
}

/// Whether one of `wanted` matches `available`; `image/*` matches any image MIME.
pub fn mime_matches(available: &str, wanted: &str) -> bool {
    available == wanted || (wanted == "image/*" && available.starts_with("image/"))
}

/// What one asynchronous pasteboard read fetched.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipboardSnapshot {
    /// The convenience projection (text, PNG bytes, file URIs).
    pub content: ClipboardContent,
    /// Exact representations requested through [`ReadRequest::Mime`].
    pub mimes: Vec<ClipboardMimeContent>,
    /// PNG bytes resolved from `content` (direct PNG or a copied image file), when requested.
    pub image_png: Option<Vec<u8>>,
}

impl ClipboardSnapshot {
    /// Exact MIME representation, honouring `image/*`.
    pub fn mime(&self, wanted: &str) -> Option<&ClipboardMimeContent> {
        self.mimes.iter().find(|item| mime_matches(&item.mime, wanted))
    }

    /// First of `wanted` (in order) present in the snapshot.
    pub fn first_mime(&self, wanted: &[&str]) -> Option<&ClipboardMimeContent> {
        wanted.iter().find_map(|mime| self.mime(mime))
    }

    /// Plain text from the convenience projection or an exact `text/plain` representation.
    pub fn text(&self) -> Option<String> {
        self.content.text.clone().or_else(|| self.mime("text/plain").and_then(|item| String::from_utf8(item.data.clone()).ok()))
    }
}

/// What an [`AsyncClipboard`] read fetches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadRequest {
    /// Text, PNG and URIs ([`ClipboardClient::read_content`]).
    Content,
    /// `Content`, plus PNG bytes resolved from a copied image file.
    ContentWithImage,
    /// Exact MIME representations ([`ClipboardClient::read_mime`]).
    Mime(Vec<String>),
}

#[derive(Default)]
struct State {
    /// Finished read waiting for the paste that asked for it: (request, finished at, result).
    ready: Option<(ReadRequest, Instant, Arc<ClipboardSnapshot>)>,
    /// Read currently running, so a different request is not merged into it.
    running: Option<ReadRequest>,
    /// Last error, reported once.
    error: Option<String>,
    /// Formats offered by the pasteboard, from the last background probe.
    formats: Vec<String>,
    /// When the last background probe started.
    probed_at: Option<Instant>,
}

struct Inner {
    ability: OpenHarmonyApp,
    state: Mutex<State>,
    in_flight: AtomicBool,
    probing: AtomicBool,
    arrived: AtomicBool,
    repaint: Mutex<Option<egui::Context>>,
    writer: ClipboardHelper,
}

impl Inner {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        let ctx = self.repaint.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(ctx) = ctx {
            ctx.request_repaint();
        }
    }
}

/// Non-blocking pasteboard reader for synchronous app clipboard hooks.
///
/// Every method returns immediately on the calling (UI) thread. Typical host wiring:
///
/// 1. The app's synchronous paste hook calls [`text`](Self::text) / [`image_png`](Self::image_png)
///    / [`content`](Self::content) / [`mime`](Self::mime). A cached result is returned (and
///    consumed); otherwise one background read starts and `None` is returned.
/// 2. When the read finishes, egui is woken and [`take_arrived`](Self::take_arrived) turns true
///    once; the host replays the paste (for example by calling the app's paste command or by
///    injecting the paste shortcut), and the hook now answers from the cache.
#[derive(Clone)]
pub struct AsyncClipboard {
    inner: Arc<Inner>,
}

impl AsyncClipboard {
    pub fn new(ability: OpenHarmonyApp) -> Self {
        let writer = ClipboardHelper::new(ability.clone());
        Self {
            inner: Arc::new(Inner {
                ability,
                state: Mutex::new(State::default()),
                in_flight: AtomicBool::new(false),
                probing: AtomicBool::new(false),
                arrived: AtomicBool::new(false),
                repaint: Mutex::new(None),
                writer,
            }),
        }
    }

    /// Wake `ctx` whenever a background read or probe finishes.
    pub fn with_repaint(self, ctx: egui::Context) -> Self {
        self.set_repaint(ctx);
        self
    }

    /// Wake `ctx` whenever a background read or probe finishes.
    pub fn set_repaint(&self, ctx: egui::Context) {
        *self.inner.repaint.lock().unwrap_or_else(PoisonError::into_inner) = Some(ctx);
    }

    pub fn ability(&self) -> &OpenHarmonyApp {
        &self.inner.ability
    }

    /// The ordered writer sharing this clipboard's ability.
    pub fn writer(&self) -> &ClipboardHelper {
        &self.inner.writer
    }

    /// Whether a background read is running.
    pub fn is_reading(&self) -> bool {
        self.inner.in_flight.load(Ordering::Acquire)
    }

    /// True once after a background read finished with a result; the host should replay the
    /// paste so the hook can consume it.
    pub fn take_arrived(&self) -> bool {
        self.inner.arrived.swap(false, Ordering::AcqRel)
    }

    /// Last read error, reported once.
    pub fn take_error(&self) -> Option<String> {
        self.inner.state().error.take()
    }

    /// Drop any cached result, e.g. after this app wrote to the pasteboard.
    pub fn invalidate(&self) {
        let mut state = self.inner.state();
        state.ready = None;
        state.formats.clear();
        state.probed_at = None;
    }

    /// Consume a fresh result for `request`, or start reading it in the background.
    pub fn snapshot(&self, request: ReadRequest) -> Option<Arc<ClipboardSnapshot>> {
        {
            let mut state = self.inner.state();
            match state.ready.take() {
                Some((ready, at, snapshot)) if ready == request && at.elapsed() <= READY_TTL => return Some(snapshot),
                Some(other) if other.1.elapsed() <= READY_TTL => state.ready = Some(other),
                _ => {}
            }
        }
        self.request(request);
        None
    }

    /// Start a background read of `request` unless one is already running.
    pub fn request(&self, request: ReadRequest) {
        if self.inner.in_flight.swap(true, Ordering::AcqRel) {
            return;
        }
        self.inner.state().running = Some(request.clone());
        let inner = Arc::clone(&self.inner);
        task::spawn(async move {
            let result = fetch(&inner.ability, &request).await;
            {
                let mut state = inner.state();
                state.running = None;
                match result {
                    Ok(snapshot) => {
                        state.formats = snapshot_formats(&snapshot);
                        state.probed_at = Some(Instant::now());
                        state.ready = Some((request, Instant::now(), Arc::new(snapshot)));
                        inner.arrived.store(true, Ordering::Release);
                    }
                    Err(error) => {
                        log::warn!("OHOS pasteboard read failed: {error}");
                        state.error = Some(error);
                    }
                }
            }
            inner.in_flight.store(false, Ordering::Release);
            inner.wake();
        });
    }

    /// Plain text for a synchronous paste hook (see the type docs).
    pub fn text(&self) -> Option<String> {
        self.snapshot(ReadRequest::Content)?.text()
    }

    /// PNG bytes (direct PNG or copied image file) for a synchronous paste hook.
    pub fn image_png(&self) -> Option<Vec<u8>> {
        self.snapshot(ReadRequest::ContentWithImage)?.image_png.clone()
    }

    /// Text, PNG and file URIs for a synchronous paste hook.
    pub fn content(&self) -> Option<ClipboardContent> {
        Some(self.snapshot(ReadRequest::Content)?.content.clone())
    }

    /// First of `mimes` (in order) for a synchronous paste hook.
    pub fn mime(&self, mimes: &[&str]) -> Option<ClipboardMimeContent> {
        let request = ReadRequest::Mime(mimes.iter().map(|mime| (*mime).to_owned()).collect());
        self.snapshot(request)?.first_mime(mimes).cloned()
    }

    /// Whether the pasteboard offers one of `mimes`, answered from the last background probe.
    /// Starts a new rate-limited probe (no permission prompt, no content read) when stale.
    pub fn has(&self, mimes: &[&str]) -> bool {
        let (answer, stale) = {
            let state = self.inner.state();
            let answer = state.formats.iter().any(|available| mimes.iter().any(|mime| mime_matches(available, mime)));
            (answer, state.probed_at.is_none_or(|at| at.elapsed() >= PROBE_INTERVAL))
        };
        if stale {
            self.probe();
        }
        answer
    }

    /// Start a background format probe unless one is running.
    pub fn probe(&self) {
        if self.inner.probing.swap(true, Ordering::AcqRel) {
            return;
        }
        self.inner.state().probed_at = Some(Instant::now());
        let inner = Arc::clone(&self.inner);
        task::spawn(async move {
            let result = available_mimes_async(&inner.ability).await;
            let changed = {
                let mut state = inner.state();
                let formats = result.unwrap_or_default();
                let changed = state.formats != formats;
                state.formats = formats;
                state.probed_at = Some(Instant::now());
                changed
            };
            inner.probing.store(false, Ordering::Release);
            if changed {
                inner.wake();
            }
        });
    }
}

fn snapshot_formats(snapshot: &ClipboardSnapshot) -> Vec<String> {
    let mut formats: Vec<String> = snapshot.mimes.iter().map(|item| item.mime.clone()).collect();
    if snapshot.content.text.is_some() {
        formats.push("text/plain".into());
    }
    if snapshot.content.png.is_some() || snapshot.image_png.is_some() {
        formats.push("image/png".into());
    }
    if !snapshot.content.uris.is_empty() {
        formats.push("text/uri-list".into());
    }
    formats.sort();
    formats.dedup();
    formats
}

async fn fetch(ability: &OpenHarmonyApp, request: &ReadRequest) -> Result<ClipboardSnapshot, String> {
    match request {
        ReadRequest::Content => Ok(ClipboardSnapshot { content: read_content_async(ability).await?, ..Default::default() }),
        ReadRequest::ContentWithImage => {
            let content = read_content_async(ability).await?;
            let image_png = png_from_content(&content);
            Ok(ClipboardSnapshot { content, image_png, ..Default::default() })
        }
        ReadRequest::Mime(mimes) => {
            let snapshot = read_mime_async(ability, mimes.clone(), false).await?;
            Ok(ClipboardSnapshot { mimes: snapshot.contents, ..Default::default() })
        }
    }
}

/// Push a synthetic "paste" shortcut (Cmd/Ctrl+V key press and release) into `raw`, for hosts
/// whose app triggers its own paste command from the shortcut (`consume_shortcut` /
/// `consume_key`) and needs to replay it after an asynchronous read finished.
pub fn inject_paste_shortcut(raw: &mut egui::RawInput) {
    let modifiers = egui::Modifiers::COMMAND;
    for pressed in [true, false] {
        raw.events.push(egui::Event::Key { key: egui::Key::V, physical_key: Some(egui::Key::V), pressed, repeat: false, modifiers });
    }
}
