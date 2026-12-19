//! Native pasteboard formats through the same Ability plugins as the sibling apps.
//!
//! `openharmony-ability` runs the editor on the ArkTS main thread, which also answers every
//! pasteboard and permission bridge call, so nothing here waits for a read on that thread:
//!
//! * [`ClipboardBackend::read`] (and `read_image` / `read_files`) answer from a fresh cached read
//!   or start one deduplicated background read and return `Ok(None)` at once.
//! * A user's Paste in VectorCraft takes the deferred path (`placing::adopt_for_paste` ->
//!   `Clipboard::read_later`): the closure [`ClipboardBackend::try_read_later`] returns runs on the
//!   placing worker thread, where it may wait for the single in-flight read (or fetch sequentially
//!   when the earlier read did not cover the requested MIME types). The paste therefore lands on
//!   the first try without a second concurrent permission/IPC request, and the host does not
//!   replay `Cmd+V` on `take_arrived()` (VectorCraft also calls `read(&[TEXT])` during Copy/Cut
//!   via `held_text()`, so replaying `Cmd+V` there would trigger a spurious Paste after Copy).
//! * [`ClipboardBackend::has`] answers from a rate-limited background format probe (no permission
//!   prompt); the app asks it from its `ClipboardProbe` worker thread.
//! * [`ClipboardBackend::owns`] never holds the revision mutex across native IPC and refreshes the
//!   native change counter in the background instead of on the UI thread.
//! * [`ClipboardBackend::take_arrived`] reports a finished background read once.

use craft::platform::clipboard::{ClipboardBackend, ClipboardError, ClipboardImage, Flavor, LaterRead, RGBA8, TryLaterRead};
use openharmony_ability::OpenHarmonyApp;
use std::{
    sync::{
        Arc, Condvar, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread::ThreadId,
    time::{Duration, Instant},
};
use winit::platform::ohos::{
    plugins::clipboard::{ClipboardClient, ClipboardMimeContent},
    task::{self, CommandQueue},
};
use zaoyu_ohos_common::clipboard::{self as common, AsyncClipboard};

use super::files::{self, Errors};

/// How long a finished read answers later reads of the same (or fewer) formats.
const REUSE: Duration = Duration::from_secs(1);
/// How long an unconsumed background read stays ready for `read()`.
const READY_TTL: Duration = Duration::from_secs(5);
/// How long the cached native change counter is trusted before refreshing it in the background.
const REVISION_TTL: Duration = Duration::from_millis(250);
/// Longest wait of a deferred read on a worker thread (a first paste may show the permission prompt).
const LATER_READ_WAIT: Duration = Duration::from_secs(60);

static UI_THREAD: OnceLock<ThreadId> = OnceLock::new();

/// Remember the egui/ArkTS main thread. Call it from the eframe creator.
pub fn mark_ui_thread() {
    let _ = UI_THREAD.set(std::thread::current().id());
}

/// Whether the caller may be the UI thread (unknown counts as yes, so nothing ever waits there).
fn maybe_ui_thread() -> bool {
    UI_THREAD.get().is_none_or(|ui| *ui == std::thread::current().id())
}

#[derive(Clone)]
struct CompletedRead {
    at: Instant,
    requested: Vec<String>,
    contents: Arc<[ClipboardMimeContent]>,
}

impl CompletedRead {
    fn covers(&self, mimes: &[&str]) -> bool {
        mimes.iter().all(|mime| self.requested.iter().any(|read| read == mime))
    }
}

#[derive(Default)]
struct ReadState {
    in_flight: bool,
    seq: u64,
    ready: Option<CompletedRead>,
    recent: Option<CompletedRead>,
    arrived: bool,
    error: Option<String>,
}

struct ReadSlot {
    ability: OpenHarmonyApp,
    state: Mutex<ReadState>,
    cond: Condvar,
    repaint: Mutex<Option<egui::Context>>,
}

impl ReadSlot {
    fn new(ability: OpenHarmonyApp, repaint: Option<egui::Context>) -> Self {
        Self { ability, state: Mutex::new(ReadState::default()), cond: Condvar::new(), repaint: Mutex::new(repaint) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ReadState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wake(&self) {
        let ctx = self.repaint.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(ctx) = ctx {
            ctx.request_repaint();
        }
    }

    fn finish_read(&self, requested: Vec<String>, result: Result<Vec<ClipboardMimeContent>, String>, notify_arrived: bool) {
        let mut should_wake = false;
        {
            let mut state = self.lock();
            state.in_flight = false;
            state.seq = state.seq.wrapping_add(1);
            match result {
                Ok(contents) => {
                    let has_data = !contents.is_empty();
                    let completed = CompletedRead { at: Instant::now(), requested, contents: Arc::from(contents) };
                    state.recent = Some(completed.clone());
                    if notify_arrived && has_data {
                        state.ready = Some(completed);
                        state.arrived = true;
                        should_wake = true;
                    }
                }
                Err(error) => {
                    state.error = Some(error);
                    should_wake = notify_arrived;
                }
            }
        }
        self.cond.notify_all();
        if should_wake {
            self.wake();
        }
    }

    fn invalidate(&self) {
        let mut state = self.lock();
        state.ready = None;
        state.recent = None;
        state.arrived = false;
    }

    fn take_arrived(&self) -> bool {
        let mut state = self.lock();
        std::mem::take(&mut state.arrived)
    }

    fn start_background(self: &Arc<Self>, requested: Vec<String>) {
        {
            let mut state = self.lock();
            if state.in_flight {
                return;
            }
            state.in_flight = true;
        }
        let slot = Arc::clone(self);
        task::spawn(async move {
            let result = common::read_mime_async(&slot.ability, requested.clone(), false).await.map(|snap| snap.contents);
            slot.finish_read(requested, result, true);
        });
    }
}

/// Ensures `in_flight` is cleared and waiters wake even if a deferred read exits unexpectedly.
struct InFlightGuard(Option<Arc<ReadSlot>>);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Some(slot) = self.0.take() {
            {
                let mut state = slot.lock();
                state.in_flight = false;
                state.seq = state.seq.wrapping_add(1);
            }
            slot.cond.notify_all();
        }
    }
}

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

pub struct Clipboard {
    /// Used for the rate-limited background format probe in `has()` (no permission prompt).
    probe: AsyncClipboard,
    reads: Arc<ReadSlot>,
    /// Writes stay in order.
    commands: Arc<CommandQueue>,
    revision: Arc<Mutex<Option<u32>>>,
    native_revision: Arc<NativeRevision>,
    pending: Arc<AtomicUsize>,
    errors: Errors,
}

impl Clipboard {
    pub fn new(ability: OpenHarmonyApp, errors: Errors, repaint: Option<egui::Context>) -> Self {
        let probe = AsyncClipboard::new(ability.clone());
        if let Some(ctx) = &repaint {
            probe.set_repaint(ctx.clone());
        }
        let reads = Arc::new(ReadSlot::new(ability.clone(), repaint));
        let native_revision = Arc::new(NativeRevision::new(ability));
        Self { probe, reads, commands: Arc::default(), revision: Arc::default(), native_revision, pending: Arc::default(), errors }
    }

    /// The cached answer for `mimes`: `Some(found)` when a fresh read covered them, else `None`
    /// after starting one deduplicated background read.
    fn cached(&mut self, mimes: &[&str], limit: u64) -> Option<Result<Option<Flavor>, ClipboardError>> {
        let (error, hit) = {
            let mut state = self.reads.lock();
            let error = state.error.take();
            let hit = if let Some(ready) = state.ready.as_ref()
                && ready.at.elapsed() <= READY_TTL
                && ready.covers(mimes)
            {
                let contents = Arc::clone(&ready.contents);
                state.ready = None;
                state.arrived = false;
                Some(contents)
            } else if let Some(recent) = state.recent.as_ref()
                && recent.at.elapsed() <= REUSE
                && recent.covers(mimes)
            {
                Some(Arc::clone(&recent.contents))
            } else {
                None
            };
            (error, hit)
        };
        if let Some(error) = error {
            files::report(&self.errors, format!("Clipboard read failed: {error}"));
        }
        if let Some(contents) = hit {
            return Some(pick(&contents, mimes, limit));
        }
        let owned: Vec<String> = mimes.iter().map(|mime| (*mime).to_owned()).collect();
        self.reads.start_background(owned);
        None
    }

    fn later(&mut self, mimes: &[&str], limit: u64) -> TryLaterRead {
        // Check cache without starting a second read when we are about to run on a worker thread.
        let (error, hit) = {
            let mut state = self.reads.lock();
            let error = state.error.take();
            // The deferred read owns this paste; suppress late-read arrived flag.
            state.arrived = false;
            let hit = if let Some(ready) = state.ready.as_ref()
                && ready.at.elapsed() <= READY_TTL
                && ready.covers(mimes)
            {
                let contents = Arc::clone(&ready.contents);
                state.ready = None;
                Some(contents)
            } else if let Some(recent) = state.recent.as_ref()
                && recent.at.elapsed() <= REUSE
                && recent.covers(mimes)
            {
                Some(Arc::clone(&recent.contents))
            } else {
                None
            };
            (error, hit)
        };
        if let Some(error) = error {
            files::report(&self.errors, format!("Clipboard read failed: {error}"));
        }
        if let Some(contents) = hit {
            let found = pick(&contents, mimes, limit);
            return Box::new(move || found);
        }
        let reads = Arc::clone(&self.reads);
        let owned: Vec<String> = mimes.iter().map(|mime| (*mime).to_owned()).collect();
        Box::new(move || read_waiting(&reads, owned, limit))
    }
}

/// The first of `wanted` in `contents`, within `limit`. `image/*` takes any image and keeps its
/// real MIME type.
fn pick(contents: &[ClipboardMimeContent], wanted: &[&str], limit: u64) -> Result<Option<Flavor>, ClipboardError> {
    for &mime in wanted {
        if let Some(content) = contents.iter().find(|item| common::mime_matches(&item.mime, mime)) {
            if content.data.len() as u64 > limit {
                return Err(ClipboardError::TooLarge { limit });
            }
            let name = if mime == "image/*" { content.mime.clone() } else { mime.to_owned() };
            return Ok(Some(Flavor::new(name, content.data.clone())));
        }
    }
    Ok(None)
}

/// The deferred read: waits for any in-flight read and fetches sequentially on a worker thread
/// (VectorCraft's placing lane); on the UI thread it never waits and returns `Ok(None)` after
/// starting a background read.
fn read_waiting(reads: &Arc<ReadSlot>, mimes: Vec<String>, limit: u64) -> Result<Option<Flavor>, ClipboardError> {
    let wanted: Vec<&str> = mimes.iter().map(String::as_str).collect();
    if maybe_ui_thread() {
        let hit = {
            let state = reads.lock();
            state.recent.as_ref().filter(|r| r.at.elapsed() <= REUSE && r.covers(&wanted)).map(|r| Arc::clone(&r.contents))
        };
        if let Some(contents) = hit {
            return pick(&contents, &wanted, limit);
        }
        reads.start_background(mimes);
        return Ok(None);
    }

    let deadline = Instant::now() + LATER_READ_WAIT;
    // Wait until no earlier read (e.g. `read(&at_once)` on the same paste frame) is in flight, then
    // claim the slot so concurrent callers never fire overlapping permission/read requests.
    {
        let mut state = reads.lock();
        while state.in_flight {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(ClipboardError::Other("The pasteboard did not answer".into()));
            }
            let (guard, timeout) = reads.cond.wait_timeout(state, left).unwrap_or_else(PoisonError::into_inner);
            state = guard;
            if timeout.timed_out() && state.in_flight {
                return Err(ClipboardError::Other("The pasteboard did not answer".into()));
            }
        }
        // Reuse the just-finished read if it either matched a requested MIME or covered all of them.
        if let Some(recent) = state.recent.as_ref()
            && recent.at.elapsed() <= REUSE
        {
            match pick(&recent.contents, &wanted, limit) {
                Ok(None) if !recent.covers(&wanted) => {}
                other => return other,
            }
        }
        state.in_flight = true;
    }
    let mut guard = InFlightGuard(Some(Arc::clone(reads)));

    let (tx, rx) = mpsc::sync_channel(1);
    let ability = reads.ability.clone();
    let requested = mimes.clone();
    task::spawn(async move {
        let _ = tx.send(common::read_mime_async(&ability, requested, false).await);
    });
    let left = deadline.saturating_duration_since(Instant::now());
    // Worker thread only (checked above): the bridge answers on the free UI thread meanwhile.
    let outcome = match rx.recv_timeout(left) {
        Ok(Ok(snapshot)) => Ok(snapshot.contents),
        Ok(Err(error)) => Err(error),
        Err(_) => Err("The pasteboard did not answer".into()),
    };
    guard.0 = None;
    let picked = match &outcome {
        Ok(contents) => pick(contents, &wanted, limit),
        Err(error) => Err(ClipboardError::Other(error.clone())),
    };
    reads.finish_read(mimes, outcome, false);
    picked
}

impl ClipboardBackend for Clipboard {
    fn write(&mut self, flavours: &[Flavor]) -> Result<usize, ClipboardError> {
        // Best first, within the pasteboard's 16 MiB budget: a flavour that doesn't fit is left out.
        let (mut contents, mut total, mut first) = (Vec::new(), 0usize, None);
        for (at, flavour) in flavours.iter().enumerate() {
            if total.saturating_add(flavour.data.len()) > common::MAX_CLIPBOARD_BYTES {
                continue;
            }
            total += flavour.data.len();
            first.get_or_insert(at);
            contents.push(ClipboardMimeContent { mime: flavour.mime.to_string(), data: flavour.data.clone() });
        }
        if !flavours.is_empty() && contents.is_empty() {
            return Err(ClipboardError::TooLarge { limit: common::MAX_CLIPBOARD_BYTES as u64 });
        }
        self.probe.invalidate();
        self.reads.invalidate();
        self.native_revision.set(None);
        *self.revision.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let (ability, revision_slot, native_rev, errors, pending) = (
            self.reads.ability.clone(),
            Arc::clone(&self.revision),
            Arc::clone(&self.native_revision),
            self.errors.clone(),
            Arc::clone(&self.pending),
        );
        pending.fetch_add(1, Ordering::SeqCst);
        self.commands.push(async move {
            let result = async { ClipboardClient::new(&ability)?.write_mime(contents).await }.await;
            match result {
                Ok(()) => {
                    let revision = common::revision(&ability);
                    native_rev.set(revision);
                    *revision_slot.lock().unwrap_or_else(PoisonError::into_inner) = revision;
                }
                Err(error) => files::report(&errors, format!("Clipboard write failed: {error}")),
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
        self.cached(mimes, limit).unwrap_or(Ok(None))
    }

    fn read_later(&mut self, mimes: &[&str], limit: u64) -> Result<Option<LaterRead>, ClipboardError> {
        let read = self.later(mimes, limit);
        Ok(Some(Box::new(move || {
            read().unwrap_or_else(|error| {
                log::warn!("Clipboard read failed: {error}");
                None
            })
        })))
    }

    fn try_read_later(&mut self, mimes: &[&str], limit: u64) -> Result<Option<TryLaterRead>, ClipboardError> {
        Ok(Some(self.later(mimes, limit)))
    }

    fn read_image(&mut self, limit: u64) -> Result<Option<ClipboardImage>, ClipboardError> {
        Ok(self.read(&[RGBA8], limit)?.and_then(|flavor| flavor.rgba8_image()))
    }

    fn read_files(&mut self, limit: usize) -> Result<Option<Vec<std::path::PathBuf>>, ClipboardError> {
        let Some(uris) = self.read(&["text/uri-list"], 4 << 20)? else { return Ok(None) };
        let text = std::str::from_utf8(&uris.data).map_err(|e| ClipboardError::Other(e.to_string()))?;
        let paths: Vec<_> =
            text.lines().filter_map(|uri| winit::platform::ohos::drag_drop::file_path(uri.trim())).take(limit.saturating_add(1)).collect();
        if paths.len() > limit {
            return Err(ClipboardError::TooLarge { limit: limit as u64 });
        }
        Ok(Some(paths))
    }

    fn has(&mut self, mimes: &[&str]) -> bool {
        // Answered from the last background probe; metadata requires no paste permission.
        self.probe.has(mimes)
    }

    fn take_arrived(&mut self) -> bool {
        self.reads.take_arrived()
    }
}
