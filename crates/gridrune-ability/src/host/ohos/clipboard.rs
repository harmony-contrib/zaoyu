//! Non-blocking OpenHarmony pasteboard bridge for GridCraft's synchronous clipboard hooks.
//!
//! Writes go through [`ClipboardHelper`] (ordered async `CommandQueue`). Reads never call
//! `block_on`, `recv`, or `recv_timeout` on the UI thread: a miss returns `None` immediately and
//! lets the host start one deduplicated background `read_mime_async` for `text/plain`,
//! `text/html`, and `image/png` (PNG decoded on a dedicated worker thread). When the snapshot
//! arrives, egui is repainted and the host replays `paste_from_clipboard` or opens
//! `fromClipboard` with the fetched snapshot held in `replay`, so `paste_text`, `paste_html`, and
//! `paste_image` all read the same snapshot without re-requesting.

use openharmony_ability::OpenHarmonyApp;
use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use winit::platform::ohos::{plugins::clipboard::ClipboardMimeContent, task};
use zaoyu_ohos_common::clipboard::{ClipboardHelper, MAX_CLIPBOARD_BYTES, READY_TTL, read_mime_async};

const READ_MIMES: &[&str] = &["text/plain", "text/html", "image/png"];

#[derive(Clone, Default)]
pub struct Snapshot {
    pub text: Option<String>,
    pub html: Option<String>,
    pub image: Option<image::RgbaImage>,
}

#[derive(Default)]
struct State {
    ready: Option<(Instant, Snapshot)>,
    replay: Option<Snapshot>,
    called_text: bool,
    called_image: bool,
    event_paste: bool,
}

struct Inner {
    ability: OpenHarmonyApp,
    writer: ClipboardHelper,
    ctx: egui::Context,
    state: Mutex<State>,
    in_flight: AtomicBool,
    arrived: AtomicBool,
}

impl Inner {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn finish_error(&self, error: String) {
        log::warn!("OHOS pasteboard read failed: {error}");
        self.in_flight.store(false, Ordering::Release);
        self.ctx.request_repaint();
    }
}

#[derive(Clone)]
pub struct Clipboard {
    inner: Arc<Inner>,
}

impl Clipboard {
    pub fn new(ability: OpenHarmonyApp, ctx: egui::Context) -> Self {
        let writer = ClipboardHelper::new(ability.clone());
        Self {
            inner: Arc::new(Inner {
                ability,
                writer,
                ctx,
                state: Mutex::new(State::default()),
                in_flight: AtomicBool::new(false),
                arrived: AtomicBool::new(false),
            }),
        }
    }

    pub fn copy_html(&self, html: &str, text: &str) -> Result<(), String> {
        if html.len().saturating_add(text.len()) > MAX_CLIPBOARD_BYTES {
            return Err("Clipboard content exceeds 16 MB".into());
        }
        self.invalidate();
        let contents = vec![
            ClipboardMimeContent { mime: "text/html".into(), data: html.as_bytes().to_vec() },
            ClipboardMimeContent { mime: "text/plain".into(), data: text.as_bytes().to_vec() },
        ];
        self.inner.writer.write_mime(contents)
    }

    pub fn invalidate(&self) {
        self.inner.state().ready = None;
    }

    pub fn set_event_paste(&self, active: bool) {
        self.inner.state().event_paste = active;
    }

    pub fn begin_replay(&self, snapshot: Snapshot) {
        self.inner.state().replay = Some(snapshot);
    }

    pub fn end_replay(&self) {
        self.inner.state().replay = None;
    }

    pub fn is_reading(&self) -> bool {
        self.inner.in_flight.load(Ordering::Acquire)
    }

    /// Returns `(called_text, called_image)` since the last check and clears both flags.
    pub fn take_called(&self) -> (bool, bool) {
        let mut state = self.inner.state();
        (std::mem::take(&mut state.called_text), std::mem::take(&mut state.called_image))
    }

    pub fn read_text(&self) -> Option<String> {
        let mut state = self.inner.state();
        if let Some(snapshot) = state.replay.as_ref() {
            return snapshot.text.clone();
        }
        state.called_text = true;
        None
    }

    pub fn read_html(&self) -> Option<String> {
        let state = self.inner.state();
        if let Some(snapshot) = state.replay.as_ref() {
            return snapshot.html.clone();
        }
        // `Event::Paste(text)` already carries plain text and commits immediately on this frame;
        // do not trigger a background read (or replay) for opportunistic HTML enrichment.
        if state.event_paste {
            return None;
        }
        None
    }

    pub fn read_image(&self) -> Option<image::RgbaImage> {
        let mut state = self.inner.state();
        if let Some(snapshot) = state.replay.as_ref() {
            return snapshot.image.clone();
        }
        state.called_image = true;
        None
    }

    /// Start one deduplicated background read of `text/plain`, `text/html`, and `image/png`.
    pub fn request(&self) {
        if self.inner.in_flight.swap(true, Ordering::AcqRel) {
            return;
        }
        let inner = Arc::clone(&self.inner);
        let mimes = READ_MIMES.iter().map(|mime| (*mime).to_owned()).collect();
        task::spawn(async move {
            let response = match read_mime_async(&inner.ability, mimes, false).await {
                Ok(response) => response,
                Err(error) => {
                    inner.finish_error(error);
                    return;
                }
            };
            let decode_inner = Arc::clone(&inner);
            let spawned = std::thread::Builder::new().name("gridrune-clip-decode".into()).spawn(move || {
                let mut snapshot = Snapshot::default();
                for content in response.contents {
                    match content.mime.as_str() {
                        "text/plain" => snapshot.text = String::from_utf8(content.data).ok(),
                        "text/html" => snapshot.html = String::from_utf8(content.data).ok(),
                        "image/png" => snapshot.image = decode_png(&content.data),
                        _ => {}
                    }
                }
                let mut state = decode_inner.state();
                state.ready = Some((Instant::now(), snapshot));
                decode_inner.arrived.store(true, Ordering::Release);
                drop(state);
                decode_inner.in_flight.store(false, Ordering::Release);
                decode_inner.ctx.request_repaint();
            });
            if let Err(error) = spawned {
                inner.finish_error(format!("Could not decode pasteboard content: {error}"));
            }
        });
    }

    /// Consume a completed snapshot once after arrival.
    pub fn take_arrived(&self) -> Option<Snapshot> {
        if !self.inner.arrived.swap(false, Ordering::AcqRel) {
            return None;
        }
        let (at, snapshot) = self.inner.state().ready.take()?;
        (at.elapsed() <= READY_TTL).then_some(snapshot)
    }
}

fn decode_png(png: &[u8]) -> Option<image::RgbaImage> {
    let reader = || image::ImageReader::with_format(std::io::Cursor::new(png), image::ImageFormat::Png);
    let (width, height) = reader().into_dimensions().ok()?;
    if u64::from(width) * u64::from(height) > 16_000_000 {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    let mut decoder = reader();
    decoder.limits(limits);
    Some(decoder.decode().ok()?.into_rgba8())
}
