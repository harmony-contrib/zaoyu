//! OpenHarmony file picker and persistent URI grants (`file-grants.json`).
//!
//! CADCraft's pickers are synchronous, but the OpenHarmony dialog's answer arrives on the same UI
//! thread that would wait for it: blocking there freezes the app. They return `None` at once and
//! queue the command that consumes the picked path on the engine's control channel.

use cadcraft_ui_egui::{ControlRequest, PickRequest};
use openharmony_ability::OpenHarmonyApp;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex, PoisonError},
};
use winit::platform::ohos::{
    file_access::{self, permissions},
    plugins::files::{FileDialogFilter, FileDialogOptions, FilesExt as _},
    task,
};

// A directory read/write grant covers creating and replacing its children.
const SAVE_FOLDER_MODE: u32 = 1 | 2;

pub struct Grants {
    directory: PathBuf,
    uris: Mutex<BTreeMap<String, u32>>,
    writable: Mutex<Vec<PathBuf>>,
}

impl Grants {
    pub fn new(directory: PathBuf) -> Self {
        Self { writable: Mutex::new(vec![directory.clone()]), directory, uris: Mutex::new(BTreeMap::new()) }
    }

    /// Reactivate saved grants before recent files can be opened.
    pub fn restore(&self) {
        let saved = std::fs::read(self.directory.join("file-grants.json"));
        let saved: BTreeMap<String, u32> = match saved {
            Ok(bytes) if bytes.len() <= 1024 * 1024 => serde_json::from_slice(&bytes).unwrap_or_default(),
            _ => return,
        };
        for (uri, mode) in saved {
            if !matches!(mode, 1 | 3) {
                continue;
            }
            let policy = permissions::PolicyInfo { uri: uri.clone(), operation_mode: mode };
            match permissions::activate_permission(&[policy]) {
                Ok(failed) if failed.is_empty() => self.track(&uri, mode),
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
        write_atomic(&self.directory.join("file-grants.json"), &bytes)?;
        Ok(paths)
    }

    pub fn can_save(&self, path: &Path) -> bool {
        path.parent()
            .is_some_and(|parent| self.writable.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|dir| parent.starts_with(dir)))
    }

    /// The OS picker is the user's explicit authorization for this directory.
    /// Cancellation leaves the original document and destination untouched.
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

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, bytes).map_err(|error| error.to_string())?;
    std::fs::rename(&temp, path).map_err(|error| error.to_string())
}

const IMPORT_EXTS: &[&str] = &["dxf", "dwg", "dwt", "svg", "png", "pdf", "lin"];

fn save_filters(name: &str) -> Vec<FileDialogFilter> {
    let mut filters = Vec::new();
    if let Some(ext) = Path::new(name).extension().and_then(|ext| ext.to_str()).filter(|ext| !ext.is_empty()) {
        filters.push(FileDialogFilter::new().name(format!("*.{ext}")).pattern(ext));
    }
    filters.push(FileDialogFilter::new().name("All files").pattern("*"));
    filters
}

fn with_dir(options: FileDialogOptions, dir: &str) -> FileDialogOptions {
    match winit::platform::ohos::drag_drop::file_uri(Path::new(dir)) {
        Some(uri) if !dir.is_empty() => options.default_location(uri),
        _ => options,
    }
}

/// Merge the picked path into the request's parameters under its key.
fn with_path(request: &PickRequest, path: &str) -> serde_json::Value {
    let mut params = match request.params.clone() {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    params.insert(request.path_key.to_owned(), serde_json::Value::String(path.to_owned()));
    serde_json::Value::Object(params)
}

/// Queue the command that consumes a picked path on the engine's control channel.
fn execute(control: &mpsc::Sender<ControlRequest>, request: &PickRequest, path: &str) {
    let params = with_path(request, path);
    let (request, _) = ControlRequest::new("engine.execute", serde_json::json!({ "command": request.command, "params": params }));
    let _ = control.send(request);
}

/// Starts the system open dialog and returns at once: the dialog's callback needs the same UI
/// thread that would otherwise wait for it, so blocking here freezes the app. When the user picks
/// a file, the command that consumes it is queued on the engine's control channel.
pub fn pick_open(
    ability: &OpenHarmonyApp,
    grants: &Arc<Grants>,
    control: mpsc::Sender<ControlRequest>,
    ctx: egui::Context,
    request: &PickRequest,
) -> Option<String> {
    let app = ability.clone();
    let grants = Arc::clone(grants);
    let request = request.clone();
    task::spawn(async move {
        let result: Result<Option<String>, String> = async {
            let options = FileDialogOptions::new("open-file").filters(vec![
                FileDialogFilter::new().name("Drawings").pattern(IMPORT_EXTS.join(";")),
                FileDialogFilter::new().name("All files").pattern("*"),
            ]);
            let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
            let paths = grants.persist(&response.files, false)?;
            Ok(paths.into_iter().next().map(|path| path.to_string_lossy().into_owned()))
        }
        .await;
        match result {
            Ok(Some(path)) => execute(&control, &request, &path),
            Ok(None) => {}
            Err(error) => log::warn!("Dimrune OpenHarmony open dialog failed: {error}"),
        }
        ctx.request_repaint();
    });
    None
}

pub fn pick_save(
    ability: &OpenHarmonyApp,
    grants: &Arc<Grants>,
    control: mpsc::Sender<ControlRequest>,
    ctx: egui::Context,
    request: &PickRequest,
) -> Option<String> {
    let app = ability.clone();
    let grants = Arc::clone(grants);
    let request = request.clone();
    let suggested = request.suggested.clone();
    task::spawn(async move {
        let result: Result<Option<String>, String> = async {
            let file_name = Path::new(&suggested)
                .file_name()
                .map_or_else(|| "Drawing.dxf".into(), |file| file.to_string_lossy().into_owned());
            let options = FileDialogOptions::new("save-file").filters(save_filters(&suggested)).suggested_name(file_name);
            let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
            let Some(uri) = response.files.first() else { return Ok(None) };
            let path = winit::platform::ohos::drag_drop::file_path(uri).ok_or("Cannot resolve selected save URI")?;
            if !grants.authorize_save(&app, &path).await? {
                return Ok(None);
            }
            Ok(Some(path.to_string_lossy().into_owned()))
        }
        .await;
        match result {
            Ok(Some(path)) => execute(&control, &request, &path),
            Ok(None) => {}
            Err(error) => log::warn!("Dimrune OpenHarmony save dialog failed: {error}"),
        }
        ctx.request_repaint();
    });
    None
}

pub fn pick_lisp(
    ability: &OpenHarmonyApp,
    grants: &Arc<Grants>,
    control: mpsc::Sender<ControlRequest>,
    ctx: egui::Context,
    dir: &str,
) -> Option<String> {
    let app = ability.clone();
    let grants = Arc::clone(grants);
    let dir = dir.to_owned();
    task::spawn(async move {
        let result: Result<Option<String>, String> = async {
            let options = with_dir(
                FileDialogOptions::new("open-file").filters(vec![
                    FileDialogFilter::new().name("Lisp scripts").pattern("lsp"),
                    FileDialogFilter::new().name("All files").pattern("*"),
                ]),
                &dir,
            );
            let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
            let paths = grants.persist(&response.files, false)?;
            Ok(paths.into_iter().next().map(|path| path.to_string_lossy().into_owned()))
        }
        .await;
        match result {
            Ok(Some(path)) => execute(&control, &PickRequest::new("appload"), &path),
            Ok(None) => {}
            Err(error) => log::warn!("Dimrune OpenHarmony lisp dialog failed: {error}"),
        }
        ctx.request_repaint();
    });
    None
}
