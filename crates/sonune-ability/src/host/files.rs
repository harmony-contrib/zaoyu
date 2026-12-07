//! OpenHarmony non-blocking file picker service backed by shared persistent URI grants.

use openharmony_ability::OpenHarmonyApp;
use soundcraft_ui_egui::{FileDialogAnswer, FileDialogRequest};
use std::{
    path::Path,
    sync::{Arc, mpsc},
};
use winit::platform::ohos::{
    plugins::files::{FileDialogFilter, FileDialogOptions, FilesExt as _},
    task,
};
pub use zaoyu_ohos_common::grants::Grants;
use zaoyu_ohos_common::grants::{save_filters, with_dir};

const SESSION_EXTS: &[&str] = &["scraft", "scraftz"];

fn filters(exts: &[&str], purpose: &str) -> Vec<FileDialogFilter> {
    let mut filters = Vec::new();
    if !exts.is_empty() {
        filters.push(FileDialogFilter::new().name("Supported files").pattern(exts.join(";")));
    } else if purpose.starts_with("session.") {
        filters.push(FileDialogFilter::new().name("Sessions").pattern(SESSION_EXTS.join(";")));
    } else if purpose.contains("sampler") || purpose.contains("import") {
        filters.push(FileDialogFilter::new().name("Audio").pattern("wav;wave;bwf;aif;aiff;flac;mp3;ogg"));
    }
    filters.push(FileDialogFilter::new().name("All files").pattern("*"));
    filters
}

/// Asynchronous file dialog service polled by `SoundApp::logic` without blocking the UI thread.
pub fn file_dialog_service(
    ability: OpenHarmonyApp,
    grants: Arc<Grants>,
    ctx: egui::Context,
) -> Box<dyn Fn(FileDialogRequest) -> mpsc::Receiver<FileDialogAnswer>> {
    Box::new(move |request| {
        let (tx, rx) = mpsc::channel();
        let app = ability.clone();
        let grants = Arc::clone(&grants);
        let ctx = ctx.clone();
        task::spawn(async move {
            let result: FileDialogAnswer = async {
                match request {
                    FileDialogRequest::Open { purpose, extensions } => {
                        let exts: Vec<&str> = extensions.iter().map(String::as_str).collect();
                        let options = FileDialogOptions::new("open-file").filters(filters(&exts, &purpose));
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        Ok(grants.persist(&response.files, false)?.into_iter().next())
                    }
                    FileDialogRequest::Save { default, .. } => {
                        let file_name =
                            default.file_name().map_or_else(|| "Untitled.scraft".into(), |file| file.to_string_lossy().into_owned());
                        let options = with_dir(
                            FileDialogOptions::new("save-file").filters(save_filters(&file_name)).suggested_name(file_name),
                            default.parent().unwrap_or(Path::new("")),
                        );
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        let Some(uri) = response.files.first() else { return Ok(None) };
                        let path = winit::platform::ohos::drag_drop::file_path(uri).ok_or("Cannot resolve selected save URI")?;
                        if !grants.authorize_save(&app, &path).await? {
                            return Ok(None);
                        }
                        Ok(Some(path))
                    }
                    FileDialogRequest::Folder { default } => {
                        let options = with_dir(FileDialogOptions::new("open-folder"), &default);
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        Ok(grants.persist(&response.files, true)?.into_iter().next())
                    }
                }
            }
            .await;
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        rx
    })
}
