//! OpenHarmony file picker and persistent URI grants (`file-grants.json`).
//!
//! DeckCraft's `pick_open` / `pick_save` are synchronous: the UI thread waits for the answer.
//! Every outcome, including a failed dialog, must answer the channel or the UI thread hangs.

use openharmony_ability::OpenHarmonyApp;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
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

fn open_filters(purpose: &str) -> Vec<FileDialogFilter> {
    let (name, extensions): (&str, &[&str]) = match purpose {
        "audio" => ("Audio", &["mp3", "wav", "ogg", "m4a", "aac", "flac"]),
        "picture" => ("Pictures", &["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"]),
        _ => ("Presentations", &["deckcraft", "pptx", "potx", "ppsx", "pdf", "odp"]),
    };
    vec![
        FileDialogFilter::new().name(name).pattern(extensions.join(";")),
        FileDialogFilter::new().name("All files").pattern("*"),
    ]
}

fn save_filters(name: &str) -> Vec<FileDialogFilter> {
    let mut filters = Vec::new();
    if let Some(ext) = Path::new(name).extension().and_then(|ext| ext.to_str()).filter(|ext| !ext.is_empty()) {
        filters.push(FileDialogFilter::new().name(format!("*.{ext}")).pattern(ext));
    }
    filters.push(FileDialogFilter::new().name("All files").pattern("*"));
    filters
}

/// Starts the system open dialog and returns at once. The egui event loop runs on the ArkTS
/// main thread, so waiting here for the dialog (whose bridge callback also needs that thread)
/// deadlocks and the freeze detector kills the app. The chosen file arrives through the inbox,
/// tagged with the request `id` from `begin_external_file`.
pub fn open_async(
    ability: OpenHarmonyApp,
    grants: Arc<Grants>,
    inbox: deckcraft_ui_egui::Inbox,
    ctx: egui::Context,
    purpose: String,
    id: u64,
) {
    task::spawn(async move {
        let result: Result<Option<(String, Vec<u8>)>, String> = async {
            let options = FileDialogOptions::new("open-file").filters(open_filters(&purpose));
            let response = ability.show_file_dialog(options).await.map_err(|error| error.to_string())?;
            let paths = grants.persist(&response.files, false)?;
            let Some(path) = paths.first() else { return Ok(None) };
            let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
            let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            Ok(Some((name, bytes)))
        }
        .await;
        let event = match result {
            Ok(Some((name, bytes))) => deckcraft_ui_egui::InboxEvent::File(deckcraft_ui_egui::InboxFile { id, name, bytes }),
            Ok(None) => deckcraft_ui_egui::InboxEvent::Cancelled { id },
            Err(error) => {
                log::warn!("Deckune OpenHarmony open dialog failed: {error}");
                deckcraft_ui_egui::InboxEvent::Cancelled { id }
            }
        };
        inbox.lock().unwrap_or_else(PoisonError::into_inner).push(event);
        ctx.request_repaint();
    });
}

/// The command that writes the chosen path. The save picker's suggested name carries the
/// intent: `Save As` suggests `.{deckcraft,pptx}`, the exports suggest their own extension.
fn save_command(extension: &str) -> (&'static str, Option<&'static str>) {
    match extension {
        "pdf" => ("file.export", Some("pdf")),
        "png" => ("file.export", Some("png")),
        "jpg" | "jpeg" => ("file.export", Some("jpeg")),
        "txt" | "outline" => ("file.export", Some("outline")),
        "rtf" => ("file.export", Some("rtf")),
        "gif" => ("file.export", Some("gif")),
        _ => ("file.saveAs", None),
    }
}

/// Starts the system save dialog and returns at once, for the same reason as [`open_async`].
/// When the user picks a destination, the command that would have consumed the path is queued
/// on the engine's control channel.
pub fn pick_save(
    ability: &OpenHarmonyApp,
    grants: &Arc<Grants>,
    control: std::sync::mpsc::Sender<deckcraft_ui_egui::ControlRequest>,
    ctx: egui::Context,
    suggested: &str,
) -> Option<String> {
    let app = ability.clone();
    let grants = Arc::clone(grants);
    let suggested = suggested.to_owned();
    let extension = Path::new(&suggested)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "deckcraft".into());
    let (command, format) = save_command(&extension);
    task::spawn(async move {
        let result: Result<Option<String>, String> = async {
            let file_name = Path::new(&suggested)
                .file_name()
                .map_or_else(|| "Presentation.deckcraft".into(), |file| file.to_string_lossy().into_owned());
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
            Ok(Some(path)) => {
                let params = match format {
                    Some(format) => serde_json::json!({"path": path, "format": format, "all": false}),
                    None => serde_json::json!({"path": path}),
                };
                let (request, _) = deckcraft_ui_egui::ControlRequest::new(
                    "engine.execute",
                    serde_json::json!({"command": command, "params": params}),
                );
                let _ = control.send(request);
            }
            Ok(None) => {}
            Err(error) => log::warn!("Deckune OpenHarmony save dialog failed: {error}"),
        }
        ctx.request_repaint();
    });
    None
}
