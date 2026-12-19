//! Native HarmonyOS pasteboard backend for Glyphune (`fontcraft::craft::platform::clipboard`).
//!
//! `openharmony-ability` runs the editor on the ArkTS main thread, which also answers every
//! pasteboard and permission bridge call, so nothing here waits for a read on that thread.

use fontcraft::craft::platform::clipboard::{ClipboardBackend, ClipboardError, ClipboardImage, Flavor, RGBA8};
use openharmony_ability::OpenHarmonyApp;
use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use winit::platform::ohos::{
    plugins::clipboard::{ClipboardClient, ClipboardMimeContent},
    task::{self, CommandQueue},
};
use zaoyu_ohos_common::clipboard::{self as common, AsyncClipboard};

/// How long the cached native change counter is trusted before refreshing it in the background.
const REVISION_TTL: Duration = Duration::from_millis(250);

#[derive(Default)]
struct NativeRevisionState {
    checked_at: Option<Instant>,
    value: Option<u32>,
}

struct NativeRevision {
    ability: OpenHarmonyApp,
    state: Mutex<NativeRevisionState>,
    refreshing: AtomicBool,
}

impl NativeRevision {
    fn new(ability: OpenHarmonyApp) -> Self {
        Self { ability, state: Mutex::new(NativeRevisionState::default()), refreshing: AtomicBool::new(false) }
    }

    fn cached_and_refresh(self: &Arc<Self>) -> Option<u32> {
        let (value, stale) = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            (state.value, state.checked_at.is_none_or(|at| at.elapsed() >= REVISION_TTL))
        };
        if stale && !self.refreshing.swap(true, Ordering::AcqRel) {
            let this = Arc::clone(self);
            task::spawn(async move {
                let rev = common::revision(&this.ability);
                {
                    let mut state = this.state.lock().unwrap_or_else(PoisonError::into_inner);
                    state.value = rev;
                    state.checked_at = Some(Instant::now());
                }
                this.refreshing.store(false, Ordering::Release);
            });
        }
        value
    }

    fn set(&self, value: Option<u32>) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.value = value;
        state.checked_at = value.map(|_| Instant::now());
    }
}

pub(super) struct OhosClipboard {
    clip: AsyncClipboard,
    commands: Arc<CommandQueue>,
    revision: Arc<Mutex<Option<u32>>>,
    native_revision: Arc<NativeRevision>,
    pending: Arc<AtomicUsize>,
}

impl OhosClipboard {
    pub(super) fn new(ability: OpenHarmonyApp, ctx: egui::Context) -> Self {
        let clip = AsyncClipboard::new(ability.clone()).with_repaint(ctx);
        let native_revision = Arc::new(NativeRevision::new(ability));
        Self { clip, commands: Arc::default(), revision: Arc::default(), native_revision, pending: Arc::default() }
    }

    fn read_cached(&mut self, mimes: &[&str], limit: u64) -> Result<Option<Flavor>, ClipboardError> {
        if let Some(error) = self.clip.take_error() {
            log::warn!("OHOS pasteboard read failed: {error}");
        }
        let Some(content) = self.clip.mime(mimes) else {
            return Ok(None);
        };
        if content.data.len() as u64 > limit {
            return Err(ClipboardError::TooLarge { limit });
        }
        if !mimes.iter().any(|wanted| common::mime_matches(&content.mime, wanted)) {
            return Ok(None);
        }
        Ok(Some(Flavor::new(content.mime, content.data)))
    }
}

impl ClipboardBackend for OhosClipboard {
    fn write(&mut self, flavors: &[Flavor]) -> Result<usize, ClipboardError> {
        // Best first, within the pasteboard's 16 MiB budget.
        let (mut contents, mut total, mut first) = (Vec::new(), 0usize, None);
        for (at, flavor) in flavors.iter().enumerate() {
            if total.saturating_add(flavor.data.len()) > common::MAX_CLIPBOARD_BYTES {
                continue;
            }
            total += flavor.data.len();
            first.get_or_insert(at);
            contents.push(ClipboardMimeContent { mime: flavor.mime.to_string(), data: flavor.data.clone() });
        }
        if !flavors.is_empty() && contents.is_empty() {
            return Err(ClipboardError::TooLarge { limit: common::MAX_CLIPBOARD_BYTES as u64 });
        }
        self.clip.invalidate();
        self.native_revision.set(None);
        *self.revision.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let (ability, revision_slot, native_rev, pending) =
            (self.clip.ability().clone(), Arc::clone(&self.revision), Arc::clone(&self.native_revision), Arc::clone(&self.pending));
        pending.fetch_add(1, Ordering::SeqCst);
        self.commands.push(async move {
            let result = async { ClipboardClient::new(&ability)?.write_mime(contents).await }.await;
            match result {
                Ok(()) => {
                    let rev = common::revision(&ability);
                    native_rev.set(rev);
                    *revision_slot.lock().unwrap_or_else(PoisonError::into_inner) = rev;
                }
                Err(error) => log::warn!("OHOS pasteboard write failed: {error}"),
            }
            pending.fetch_sub(1, Ordering::SeqCst);
        });
        Ok(first.unwrap_or(0))
    }

    fn owns(&mut self) -> Option<bool> {
        if self.pending.load(Ordering::SeqCst) > 0 {
            return Some(true);
        }
        // Copy the value out: never hold the mutex across any other call.
        let ours = *self.revision.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(ours) = ours else { return Some(false) };
        Some(self.native_revision.cached_and_refresh() == Some(ours))
    }

    fn read(&mut self, mimes: &[&str], limit: u64) -> Result<Option<Flavor>, ClipboardError> {
        self.read_cached(mimes, limit)
    }

    fn read_image(&mut self, limit: u64) -> Result<Option<ClipboardImage>, ClipboardError> {
        Ok(self.read_cached(&[RGBA8], limit)?.and_then(|flavor| flavor.rgba8_image()))
    }

    fn read_files(&mut self, limit: usize) -> Result<Option<Vec<std::path::PathBuf>>, ClipboardError> {
        let Some(uris) = self.read_cached(&["text/uri-list"], 4 << 20)? else { return Ok(None) };
        let text = std::str::from_utf8(&uris.data).map_err(|e| ClipboardError::Other(e.to_string()))?;
        let paths: Vec<_> =
            text.lines().filter_map(|uri| winit::platform::ohos::drag_drop::file_path(uri.trim())).take(limit.saturating_add(1)).collect();
        if paths.len() > limit {
            return Err(ClipboardError::TooLarge { limit: limit as u64 });
        }
        Ok(Some(paths))
    }

    fn has(&mut self, mimes: &[&str]) -> bool {
        self.clip.has(mimes)
    }

    fn take_arrived(&mut self) -> bool {
        self.clip.take_arrived()
    }
}
