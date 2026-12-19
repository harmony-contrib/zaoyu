//! OpenHarmony file picker, save filters, and persistent URI grants (`file-grants.json`).
//!
//! Atomic replacement needs the containing directory: a single-file grant cannot create a sibling
//! temporary file.

use openharmony_ability::OpenHarmonyApp;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, mpsc},
};
use winit::platform::ohos::{
    file_access::{self, permissions},
    plugins::files::{FileDialogOptions, FilesExt as _},
    task,
};

// A directory read/write grant covers creating and replacing its children.
const SAVE_FOLDER_MODE: u32 = 1 | 2;

/// Result of an asynchronous folder-authorization dialog started by [`authorize_write`].
pub enum AuthOutcome {
    Authorized(PathBuf),
    Cancelled(PathBuf),
    Failed(String),
}

pub struct Grants {
    directory: PathBuf,
    uris: Mutex<BTreeMap<String, u32>>,
    writable: Mutex<Vec<PathBuf>>,
    pending_auth: Mutex<BTreeSet<PathBuf>>,
    auth_tx: Mutex<Option<mpsc::Sender<AuthOutcome>>>,
    repaint: Mutex<Option<egui::Context>>,
}

impl Grants {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            writable: Mutex::new(vec![directory.clone()]),
            directory,
            uris: Mutex::new(BTreeMap::new()),
            pending_auth: Mutex::new(BTreeSet::new()),
            auth_tx: Mutex::new(None),
            repaint: Mutex::new(None),
        }
    }

    /// Deliver asynchronous save-authorization results to the host via `try_recv` and wake egui.
    pub fn attach_ui(&self, tx: mpsc::Sender<AuthOutcome>, ctx: egui::Context) {
        *self.auth_tx.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx);
        *self.repaint.lock().unwrap_or_else(PoisonError::into_inner) = Some(ctx);
    }

    /// Called on the startup worker, before recent files can be opened.
    pub fn restore(&self) {
        let saved = read_limited(&self.directory.join("file-grants.json"), 1024 * 1024);
        let saved: BTreeMap<String, u32> = match saved {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            _ => return,
        };
        for (uri, mode) in saved {
            if !matches!(mode, 1 | 3) {
                continue;
            }
            let policy = permissions::PolicyInfo { uri: uri.clone(), operation_mode: mode };
            match permissions::activate_permission(&[policy]) {
                Ok(()) => self.track(&uri, mode),
                _ => log::warn!("A saved file grant is no longer available; select the file again"),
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

    pub fn persist(&self, uris: &[String], write: bool) -> Result<Vec<PathBuf>, String> {
        if uris.len() > 256 || uris.iter().any(|uri| uri.len() > 16 * 1024) {
            return Err("The file selection exceeds the URI limit".into());
        }
        let paths = uris
            .iter()
            .map(|uri| winit::platform::ohos::drag_drop::file_path(uri).ok_or_else(|| "Cannot resolve selected URI".to_owned()))
            .collect::<Result<Vec<_>, _>>()?;
        // Avoid redundant file policies inside an explicitly selected writable folder.
        let individual: Vec<String> =
            uris.iter().zip(&paths).filter(|(_, path)| !self.can_save(path)).map(|(uri, _)| uri.clone()).collect();
        file_access::persist_paths(&individual, write)?;
        for uri in &individual {
            let mode = if write { SAVE_FOLDER_MODE } else { 1 };
            self.track(uri, mode);
        }
        let uris = self.uris.lock().unwrap_or_else(PoisonError::into_inner);
        let bytes = serde_json::to_vec(&*uris).map_err(|e| e.to_string())?;
        vectorcraft_format::write_atomic(&self.directory.join("file-grants.json"), &bytes).map_err(|e| e.to_string())?;
        Ok(paths)
    }

    pub fn can_save(&self, path: &Path) -> bool {
        super::policy::can_save(path, &self.writable.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The OS picker is the user's explicit authorization for this directory.
    /// Cancellation leaves the original document and destination untouched.
    pub async fn authorize_save(&self, app: &OpenHarmonyApp, path: &Path) -> Result<bool, String> {
        if self.can_save(path) {
            return Ok(true);
        }
        let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let parent = target.parent().ok_or("The save path has no containing folder")?;
        let uri = winit::platform::ohos::drag_drop::file_uri(parent).ok_or("Cannot resolve the save folder URI")?;
        let response =
            app.show_file_dialog(FileDialogOptions::new("open-folder").default_location(uri)).await.map_err(|e| e.to_string())?;
        let Some(selected) = response.files.first() else { return Ok(false) };
        if winit::platform::ohos::drag_drop::file_path(selected).and_then(|path| std::fs::canonicalize(path).ok()).as_deref()
            != std::fs::canonicalize(parent).ok().as_deref()
        {
            return Err(format!("Select {} to save this file safely, or use Save As to choose another location", parent.display()));
        }
        self.persist(&response.files, true)?;
        Ok(self.can_save(path))
    }
}

/// Bounded reads also cover files received from another application in a Want.
pub fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() > limit {
        return Err(format!("{} exceeds the file size limit", path.display()));
    }
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(format!("{} exceeds the file size limit", path.display()));
    }
    Ok(bytes)
}

pub fn read(path: &str) -> Result<Vec<u8>, String> {
    read_limited(Path::new(path), 512 * 1024 * 1024)
}

pub type Errors = Arc<Mutex<Vec<String>>>;

pub fn report(errors: &Errors, error: String) {
    log::error!("{error}");
    let mut errors = errors.lock().unwrap_or_else(PoisonError::into_inner);
    // Keep a burst of failed external requests from growing the host's queue without bound.
    if errors.len() < 32 {
        errors.push(error);
    }
}

pub fn authorize(ability: &OpenHarmonyApp, grants: &Arc<Grants>, path: &str) -> Result<(), String> {
    authorize_write(ability, grants, Path::new(path))
}

pub fn resolve_want(grants: &Grants, uri: &str) -> Option<PathBuf> {
    match grants.persist(&[uri.to_owned()], false) {
        Ok(paths) => paths.into_iter().next(),
        Err(error) => {
            // A launch Want can carry a temporary grant even when persistence is unavailable.
            log::warn!("Could not persist the incoming file grant: {error}");
            winit::platform::ohos::drag_drop::file_path(uri)
        }
    }
}

pub(super) fn read_picked(path: &Path) -> Result<Vec<u8>, String> {
    read_limited(path, 512 << 20)
}
pub(super) fn write_picked(path: &Path, bytes: &[u8]) -> Result<(), String> {
    vectorcraft_format::write_atomic(path, bytes).map_err(|e| e.to_string())
}
/// Non-blocking save authorization: returns `Ok(())` when the folder is already writable,
/// otherwise spawns the OS folder picker once per parent folder and reports its outcome through
/// [`Grants::attach_ui`] (polled with `try_recv` + `request_repaint`).
pub(super) fn authorize_write(ability: &OpenHarmonyApp, grants: &Arc<Grants>, path: &Path) -> Result<(), String> {
    if grants.can_save(path) {
        return Ok(());
    }
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let parent = target.parent().ok_or("The save path has no containing folder")?.to_path_buf();
    let should_spawn = grants.pending_auth.lock().unwrap_or_else(PoisonError::into_inner).insert(parent.clone());
    if should_spawn {
        let ability = ability.clone();
        let grants = Arc::clone(grants);
        let target_path = path.to_path_buf();
        let key = parent.clone();
        task::spawn(async move {
            let outcome = match grants.authorize_save(&ability, &target_path).await {
                Ok(true) => AuthOutcome::Authorized(key.clone()),
                Ok(false) => AuthOutcome::Cancelled(key.clone()),
                Err(error) => AuthOutcome::Failed(error),
            };
            grants.pending_auth.lock().unwrap_or_else(PoisonError::into_inner).remove(&key);
            if let Some(tx) = grants.auth_tx.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
                let _ = tx.send(outcome);
            }
            let ctx = grants.repaint.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        });
    }
    Err(format!("Allow access to {} in the dialog, then save again", parent.display()))
}
