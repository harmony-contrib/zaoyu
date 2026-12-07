//! OpenHarmony non-blocking save dialogs backed by shared persistent URI grants.

use deckcraft_ui_egui::{SaveDialogAnswer, SaveDialogFn};
use openharmony_ability::OpenHarmonyApp;
use std::{
    path::Path,
    sync::{Arc, mpsc},
};
use winit::platform::ohos::{
    plugins::files::{FileDialogOptions, FilesExt as _},
    task,
};
pub use zaoyu_ohos_common::grants::Grants;
use zaoyu_ohos_common::grants::save_filters;

/// Asynchronous save dialog service polled by `SlideApp::logic` without blocking the UI thread.
pub fn save_dialog_service(ability: OpenHarmonyApp, grants: Arc<Grants>, ctx: egui::Context) -> SaveDialogFn {
    Box::new(move |suggested: &str| {
        let (tx, rx) = mpsc::channel();
        let app = ability.clone();
        let grants = Arc::clone(&grants);
        let ctx = ctx.clone();
        let suggested = suggested.to_owned();
        task::spawn(async move {
            let result: SaveDialogAnswer = async {
                let file_name = Path::new(&suggested)
                    .file_name()
                    .map_or_else(|| "Presentation.deckcraft".into(), |file| file.to_string_lossy().into_owned());
                let options = FileDialogOptions::new("save-file").filters(save_filters(&suggested)).suggested_name(file_name);
                let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                let paths = grants.persist(&response.files, true)?;
                Ok(paths.into_iter().next().map(|path| path.to_string_lossy().into_owned()))
            }
            .await;
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        rx
    })
}
