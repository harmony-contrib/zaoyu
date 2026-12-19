//! Persistent OpenHarmony URI grants (`file-grants.json`), Want resolution, and async restore.

use crate::grant_io::{load_grant_uris, save_grant_uris};
use openharmony_ability::OpenHarmonyApp;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, mpsc},
};
use winit::platform::ohos::{
    events::PlatformEvent,
    file_access::{self, permissions},
    plugins::files::{FileDialogFilter, FileDialogOptions, FilesExt as _},
};

const SAVE_FOLDER_MODE: u32 = 1 | 2;
const GRANTS_FILE: &str = "file-grants.json";

/// Persistent URI grant store backed by `<app_dir>/file-grants.json`.
///
/// The JSON file is written (with `fsync`) by a dedicated background writer that coalesces bursts
/// of changes, so neither the ArkTS UI thread nor the shared `winit` bridge executor ever waits on
/// disk.
pub struct Grants {
    directory: PathBuf,
    uris: Mutex<BTreeMap<String, u32>>,
    writable: Mutex<Vec<PathBuf>>,
    saver: Mutex<Option<mpsc::Sender<BTreeMap<String, u32>>>>,
}

impl Grants {
    pub fn new(directory: PathBuf) -> Self {
        Self { writable: Mutex::new(vec![directory.clone()]), directory, uris: Mutex::new(BTreeMap::new()), saver: Mutex::new(None) }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Reactivate saved grants before recent files can be opened.
    pub fn restore(&self) {
        let saved = load_grant_uris(&self.directory.join(GRANTS_FILE));
        for (uri, mode) in saved {
            let policy = permissions::PolicyInfo { uri: uri.clone(), operation_mode: mode };
            match permissions::activate_permission(&[policy]) {
                Ok(()) => self.track(&uri, mode),
                _ => log::warn!("A saved file grant is no longer available; select the file again"),
            }
        }
    }

    /// Reactivate saved grants on a named background worker so startup never blocks the UI thread.
    /// The returned receiver yields `()` once the restore finished; poll it with `try_recv`.
    pub fn restore_async(self: &Arc<Self>, thread_name: &str) -> Result<mpsc::Receiver<()>, String> {
        let (tx, rx) = mpsc::channel();
        let grants = Arc::clone(self);
        std::thread::Builder::new()
            .name(thread_name.to_owned())
            .spawn(move || {
                grants.restore();
                let _ = tx.send(());
            })
            .map_err(|error| error.to_string())?;
        Ok(rx)
    }

    /// Fire-and-forget [`restore_async`](Self::restore_async) for hosts that do not need the
    /// completion signal. Falls back to an inline restore only if no thread can be started.
    pub fn restore_in_background(self: &Arc<Self>, thread_name: &str) {
        if let Err(error) = self.restore_async(thread_name) {
            log::warn!("Could not start background grant restore; restoring inline: {error}");
            self.restore();
        }
    }

    /// Queue the current grant map for the background writer (coalesced, atomic, fsync'd).
    fn save_in_background(&self) {
        let snapshot = self.uris.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let mut saver = self.saver.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(tx) = saver.as_ref() {
            match tx.send(snapshot) {
                Ok(()) => {}
                Err(mpsc::SendError(snapshot)) => {
                    *saver = None;
                    self.spawn_saver(&mut saver, snapshot);
                }
            }
        } else {
            self.spawn_saver(&mut saver, snapshot);
        }
    }

    fn spawn_saver(&self, slot: &mut Option<mpsc::Sender<BTreeMap<String, u32>>>, first: BTreeMap<String, u32>) {
        let (tx, rx) = mpsc::channel::<BTreeMap<String, u32>>();
        let path = self.directory.join(GRANTS_FILE);
        let spawned = std::thread::Builder::new().name("zaoyu-grants-save".into()).spawn(move || {
            // Exits when the owning `Grants` (and thus the sender) is dropped.
            while let Ok(mut latest) = rx.recv() {
                while let Ok(newer) = rx.try_recv() {
                    latest = newer;
                }
                if let Err(error) = save_grant_uris(&path, &latest) {
                    log::warn!("Could not save file grants: {error}");
                }
            }
        });
        match spawned {
            Ok(_) => {
                if tx.send(first).is_ok() {
                    *slot = Some(tx);
                }
            }
            Err(error) => {
                log::warn!("Could not start the grant writer; saving inline: {error}");
                if let Err(error) = save_grant_uris(&self.directory.join(GRANTS_FILE), &first) {
                    log::warn!("Could not save file grants: {error}");
                }
            }
        }
    }

    fn track(&self, uri: &str, mode: u32) {
        self.uris.lock().unwrap_or_else(PoisonError::into_inner).entry(uri.to_owned()).and_modify(|old| *old |= mode).or_insert(mode);
        if mode == SAVE_FOLDER_MODE
            && let Some(path) = winit::platform::ohos::drag_drop::file_path(uri).filter(|p| p.is_dir())
        {
            let mut writable = self.writable.lock().unwrap_or_else(PoisonError::into_inner);
            if !writable.contains(&path) {
                writable.push(path);
            }
        }
    }

    /// Persist and resolve user-picked URIs. Returns early when `uris` is empty without rewriting disk state.
    /// The grant file itself is written by the background writer; only the native permission
    /// persistence runs on the caller.
    pub fn persist(&self, uris: &[String], write: bool) -> Result<Vec<PathBuf>, String> {
        if uris.is_empty() {
            return Ok(Vec::new());
        }
        let paths = uris
            .iter()
            .map(|uri| winit::platform::ohos::drag_drop::file_path(uri).ok_or_else(|| "Cannot resolve selected URI".to_owned()))
            .collect::<Result<Vec<_>, _>>()?;
        // Avoid redundant file policies inside an explicitly selected writable folder.
        let individual: Vec<String> =
            uris.iter().zip(&paths).filter(|(_, path)| !self.can_save(path)).map(|(uri, _)| uri.clone()).collect();
        file_access::persist_paths(&individual, write)?;
        let mode = if write { SAVE_FOLDER_MODE } else { 1 };
        for uri in &individual {
            self.track(uri, mode);
        }
        if !individual.is_empty() {
            self.save_in_background();
        }
        Ok(paths)
    }

    /// Persist an incoming OpenHarmony `Want` file URI (when allowed) and resolve its sandbox path.
    /// Falls back to direct temporary URI path resolution when persistence is unavailable.
    pub fn resolve_want(&self, uri: &str) -> Option<PathBuf> {
        if uri.trim().is_empty() {
            return None;
        }
        match self.persist(&[uri.to_owned()], false) {
            Ok(paths) => paths.into_iter().next(),
            Err(error) => {
                log::warn!("Could not persist incoming Want file grant: {error}");
                winit::platform::ohos::drag_drop::file_path(uri)
            }
        }
    }

    pub fn can_save(&self, path: &Path) -> bool {
        if path.components().any(|component| matches!(component, std::path::Component::ParentDir)) {
            return false;
        }
        path.parent()
            .is_some_and(|parent| self.writable.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|dir| parent.starts_with(dir)))
    }

    /// Ensure the containing folder of `path` is writable (atomic sibling saves need directory write permission).
    /// Returns `Ok(false)` when the user cancels the folder grant dialog.
    pub async fn authorize_save(&self, app: &OpenHarmonyApp, path: &Path) -> Result<bool, String> {
        if self.can_save(path) {
            return Ok(true);
        }
        let parent = path.parent().ok_or("The save path has no containing folder")?;
        let uri = winit::platform::ohos::drag_drop::file_uri(parent).ok_or("Cannot resolve the save folder URI")?;
        let response =
            app.show_file_dialog(FileDialogOptions::new("open-folder").default_location(uri)).await.map_err(|e| e.to_string())?;
        let Some(selected) = response.files.first() else { return Ok(false) };
        if winit::platform::ohos::drag_drop::file_path(selected).as_deref() != Some(parent) {
            return Err(format!("Select {} to save this file safely, or use Save As to choose another location", parent.display()));
        }
        self.persist(&response.files, true)?;
        Ok(true)
    }
}

/// Drain queued `PlatformEvent::Want` file URIs and resolve each through `grants`.
pub fn drain_want_paths(events: &mpsc::Receiver<PlatformEvent>, grants: &Grants) -> Vec<PathBuf> {
    events
        .try_iter()
        .filter_map(|event| match event {
            PlatformEvent::Want { uri, .. } if !uri.is_empty() => grants.resolve_want(&uri),
            _ => None,
        })
        .collect()
}

/// Resolve a `Want` URI using an arbitrary grant resolver, falling back to `drag_drop::file_path`.
pub fn resolve_want_with(uri: &str, persist: impl FnOnce(&[String], bool) -> Result<Vec<PathBuf>, String>) -> Option<PathBuf> {
    if uri.trim().is_empty() {
        return None;
    }
    match persist(&[uri.to_owned()], false) {
        Ok(paths) => paths.into_iter().next(),
        Err(error) => {
            log::warn!("Could not persist incoming Want file grant: {error}");
            winit::platform::ohos::drag_drop::file_path(uri)
        }
    }
}

/// Build file-type filters prioritizing the extension of `name`, plus an all-files catch-all.
pub fn save_filters(name: &str) -> Vec<FileDialogFilter> {
    let mut filters = Vec::new();
    if let Some(ext) = Path::new(name).extension().and_then(|ext| ext.to_str()).filter(|ext| !ext.is_empty()) {
        filters.push(FileDialogFilter::new().name(format!("*.{ext}")).pattern(ext));
    }
    filters.push(FileDialogFilter::new().name("All files").pattern("*"));
    filters
}

/// Attach `dir` as `default_location` on `options` when its URI can be resolved.
pub fn with_dir(options: FileDialogOptions, dir: &Path) -> FileDialogOptions {
    if dir.as_os_str().is_empty() {
        return options;
    }
    match winit::platform::ohos::drag_drop::file_uri(dir) {
        Some(uri) => options.default_location(uri),
        None => options,
    }
}

/// Bounded file read helper (returns an error if the file exceeds `limit` bytes).
pub fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    if file.metadata().map_err(|error| error.to_string())?.len() > limit {
        return Err(format!("{} exceeds the file size limit", path.display()));
    }
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes).map_err(|error| error.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(format!("{} exceeds the file size limit", path.display()));
    }
    Ok(bytes)
}

/// File path delivered from an OpenHarmony `Want` wrapped as an `egui::DroppedFile`.
#[derive(Debug)]
pub struct DroppedPathFile(pub PathBuf);

impl egui::DroppedFile for DroppedPathFile {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        read_bounded(&self.0, 512 * 1024 * 1024)
    }
}

/// OpenHarmony file dialog mode for [`spawn_file_dialog`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogMode {
    Open,
    OpenMany,
    Save,
    Folder,
}

/// Request specification for [`spawn_file_dialog`].
pub struct DialogSpec {
    pub mode: DialogMode,
    pub filters: Vec<(String, Vec<String>)>,
    pub directory: Option<PathBuf>,
    pub file_name: Option<String>,
}

/// Spawn a non-blocking OpenHarmony file dialog via `FilesPlugin`, persist URI grants,
/// wake egui via `ctx.request_repaint()`, and return `Ok(Vec::new())` when cancelled.
pub fn spawn_file_dialog(
    ability: OpenHarmonyApp,
    grants: Arc<Grants>,
    ctx: egui::Context,
    spec: DialogSpec,
) -> mpsc::Receiver<Result<Vec<PathBuf>, String>> {
    use winit::platform::ohos::task;

    let (tx, rx) = mpsc::channel();
    task::spawn(async move {
        let answer: Result<Vec<PathBuf>, String> = async {
            let mode_str = match spec.mode {
                DialogMode::Open | DialogMode::OpenMany => "open-file",
                DialogMode::Save => "save-file",
                DialogMode::Folder => "open-folder",
            };
            let mut options = FileDialogOptions::new(mode_str).allow_many(spec.mode == DialogMode::OpenMany);
            if let Some(dir) = spec.directory.as_deref() {
                options = with_dir(options, dir);
            }
            if spec.mode != DialogMode::Folder {
                let mut filters: Vec<FileDialogFilter> = spec
                    .filters
                    .into_iter()
                    .filter(|(_, exts)| !exts.is_empty())
                    .map(|(name, exts)| FileDialogFilter::new().name(name).pattern(exts.join(";")))
                    .collect();
                if spec.mode == DialogMode::Save {
                    let suggested = spec
                        .file_name
                        .as_deref()
                        .and_then(|name| Path::new(name).file_name())
                        .map(|name| name.to_string_lossy().into_owned())
                        .filter(|name| !name.is_empty());
                    if let Some(name) = suggested {
                        if filters.is_empty() {
                            filters = save_filters(&name);
                        } else {
                            filters.push(FileDialogFilter::new().name("All files").pattern("*"));
                        }
                        options = options.suggested_name(name);
                    } else if !filters.is_empty() {
                        filters.push(FileDialogFilter::new().name("All files").pattern("*"));
                    }
                } else if !filters.is_empty() {
                    filters.push(FileDialogFilter::new().name("All files").pattern("*"));
                }
                if !filters.is_empty() {
                    options = options.filters(filters);
                }
            }
            let response = ability.show_file_dialog(options).await.map_err(|error| error.to_string())?;
            let writable = matches!(spec.mode, DialogMode::Save | DialogMode::Folder);
            grants.persist(&response.files, writable)
        }
        .await;
        let _ = tx.send(answer);
        ctx.request_repaint();
    });
    rx
}
