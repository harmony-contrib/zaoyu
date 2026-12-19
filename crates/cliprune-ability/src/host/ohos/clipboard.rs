//! Non-blocking OpenHarmony pasteboard bridge for FilmCraft's synchronous `clipboard_media` hook.
//!
//! `openharmony-ability` 1.0 runs the entire winit/eframe loop on the ArkTS main thread, so this
//! module never calls `block_on`, `recv`, `recv_timeout`, or per-frame `revision()` IPC on the UI
//! thread. Instead, a miss returns `None` immediately and lets the host start one deduplicated
//! background read (`read_content_async` on `winit`'s worker pool, followed by grant persistence and
//! PNG decoding on a dedicated thread). When the read finishes, egui is repainted and the host
//! replays `edit.paste` / `edit.pasteInsert` with the fetched snapshot held in `replay`.

use filmcraft_ui_egui::ClipboardMedia;
use image::ImageDecoder as _;
use openharmony_ability::OpenHarmonyApp;
use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use winit::platform::ohos::task;
use zaoyu_ohos_common::clipboard::{PROBE_INTERVAL, READY_TTL, available_mimes_async, mime_matches, read_content_async};

use super::files::Grants;

const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;

fn decode_png(bytes: &[u8]) -> Result<ClipboardMedia, String> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err("Clipboard image exceeds the 64 MiB limit".into());
    }
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(MAX_IMAGE_BYTES as u64);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(|error| format!("Cannot read clipboard image: {error}"))?;
    let (width, height) = decoder.dimensions();
    let width = usize::try_from(width).map_err(|error| error.to_string())?;
    let height = usize::try_from(height).map_err(|error| error.to_string())?;
    let expected = width.checked_mul(height).and_then(|size| size.checked_mul(4)).ok_or("Clipboard image is too large")?;
    if width == 0 || height == 0 || expected > MAX_IMAGE_BYTES {
        return Err("Clipboard image is empty or exceeds the 64 MiB limit".into());
    }
    let rgba = image::DynamicImage::from_decoder(decoder).map_err(|error| format!("Cannot decode clipboard image: {error}"))?.to_rgba8();
    Ok(ClipboardMedia::Image { width, height, rgba: rgba.into_raw() })
}

fn clone_media(media: &ClipboardMedia) -> ClipboardMedia {
    match media {
        ClipboardMedia::Files(paths) => ClipboardMedia::Files(paths.clone()),
        ClipboardMedia::Image { width, height, rgba } => ClipboardMedia::Image { width: *width, height: *height, rgba: rgba.clone() },
    }
}

#[derive(Default)]
struct State {
    /// Finished read waiting for the host replay: `(finished_at, media_or_none)`.
    ready: Option<(Instant, Option<ClipboardMedia>)>,
    /// Snapshot exposed to the synchronous hook only while a replayed paste runs.
    replay: Option<Option<ClipboardMedia>>,
    /// Set when the synchronous hook was called outside a replay pass.
    called: bool,
    /// Formats offered by the pasteboard from the last background probe (no permission prompt).
    formats: Vec<String>,
    probed_at: Option<Instant>,
}

struct Inner {
    app: OpenHarmonyApp,
    grants: Arc<Grants>,
    ctx: egui::Context,
    errors: std::sync::mpsc::Sender<String>,
    state: Mutex<State>,
    in_flight: AtomicBool,
    probing: AtomicBool,
    arrived: AtomicBool,
}

impl Inner {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn finish_error(&self, error: String) {
        log::warn!("OHOS pasteboard read failed: {error}");
        let _ = self.errors.send(error);
        self.in_flight.store(false, Ordering::Release);
        self.ctx.request_repaint();
    }
}

#[derive(Clone)]
pub struct MediaClipboard {
    inner: Arc<Inner>,
}

impl MediaClipboard {
    pub fn new(app: OpenHarmonyApp, grants: Arc<Grants>, ctx: egui::Context, errors: std::sync::mpsc::Sender<String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                app,
                grants,
                ctx,
                errors,
                state: Mutex::new(State::default()),
                in_flight: AtomicBool::new(false),
                probing: AtomicBool::new(false),
                arrived: AtomicBool::new(false),
            }),
        }
    }

    /// Synchronous `HostHooks::clipboard_media` adapter. Never blocks and never starts a read
    /// directly so the host can ignore Copy's `remember_stale_clipboard_media` call.
    pub fn hook(&self) -> Box<dyn FnMut() -> Option<ClipboardMedia>> {
        let inner = Arc::clone(&self.inner);
        Box::new(move || {
            let mut state = inner.state();
            if let Some(media) = state.replay.as_ref() {
                return media.as_ref().map(clone_media);
            }
            state.called = true;
            None
        })
    }

    pub fn take_called(&self) -> bool {
        std::mem::take(&mut self.inner.state().called)
    }

    pub fn is_reading(&self) -> bool {
        self.inner.in_flight.load(Ordering::Acquire)
    }

    pub fn begin_replay(&self, media: Option<ClipboardMedia>) {
        self.inner.state().replay = Some(media);
    }

    pub fn end_replay(&self) {
        self.inner.state().replay = None;
    }

    pub fn invalidate(&self) {
        let mut state = self.inner.state();
        state.ready = None;
        state.formats.clear();
        state.probed_at = None;
    }

    /// Best-effort hint from the last background format probe (never prompts, never blocks).
    pub fn has_media_hint(&self) -> bool {
        let state = self.inner.state();
        state.formats.iter().any(|mime| mime_matches(mime, "image/*") || mime_matches(mime, "text/uri-list"))
    }

    /// Refresh offered pasteboard MIME types in the background (rate-limited, no permission prompt).
    pub fn probe(&self) {
        {
            let mut state = self.inner.state();
            if state.probed_at.is_some_and(|at| at.elapsed() < PROBE_INTERVAL) {
                return;
            }
            if self.inner.probing.swap(true, Ordering::AcqRel) {
                return;
            }
            state.probed_at = Some(Instant::now());
        }
        let inner = Arc::clone(&self.inner);
        task::spawn(async move {
            let result = available_mimes_async(&inner.app).await;
            {
                let mut state = inner.state();
                state.formats = result.unwrap_or_default();
                state.probed_at = Some(Instant::now());
            }
            inner.probing.store(false, Ordering::Release);
        });
    }

    /// Start one deduplicated background pasteboard read (permission + content on `winit`'s worker
    /// pool; grant persistence + PNG decoding on a dedicated thread).
    pub fn request(&self) {
        if self.inner.in_flight.swap(true, Ordering::AcqRel) {
            return;
        }
        let inner = Arc::clone(&self.inner);
        task::spawn(async move {
            let content = match read_content_async(&inner.app).await {
                Ok(content) => content,
                Err(error) => {
                    inner.finish_error(error);
                    return;
                }
            };
            let decode_inner = Arc::clone(&inner);
            let spawned = std::thread::Builder::new().name("cliprune-clip-decode".into()).spawn(move || {
                let result = if !content.uris.is_empty() {
                    decode_inner.grants.persist(&content.uris, false).map(|paths| {
                        Some(ClipboardMedia::Files(paths.into_iter().map(|path| path.to_string_lossy().into_owned()).collect()))
                    })
                } else {
                    content.png.as_deref().map(decode_png).transpose()
                };
                match result {
                    Ok(media) => {
                        let mut state = decode_inner.state();
                        state.ready = Some((Instant::now(), media));
                        decode_inner.arrived.store(true, Ordering::Release);
                        drop(state);
                        decode_inner.in_flight.store(false, Ordering::Release);
                        decode_inner.ctx.request_repaint();
                    }
                    Err(error) => decode_inner.finish_error(error),
                }
            });
            if let Err(error) = spawned {
                inner.finish_error(format!("Could not decode pasteboard content: {error}"));
            }
        });
    }

    /// Consume a completed read result once after arrival.
    pub fn take_arrived(&self) -> Option<Option<ClipboardMedia>> {
        if !self.inner.arrived.swap(false, Ordering::AcqRel) {
            return None;
        }
        let (at, media) = self.inner.state().ready.take()?;
        (at.elapsed() <= READY_TTL).then_some(media)
    }
}
