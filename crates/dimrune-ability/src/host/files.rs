//! OpenHarmony non-blocking file dialogs backed by shared persistent URI grants (`file-grants.json`).

use cadcraft_ui_egui::{FileDialogAnswer, FileDialogRequest};
use openharmony_ability::OpenHarmonyApp;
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

const IMPORT_EXTS: &[&str] = &["dwg", "dxf", "dwt", "svg", "svgz", "pdf", "png", "lin"];

/// Asynchronous file dialog service polled by `CadApp::logic` without blocking the UI thread.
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
                    FileDialogRequest::Open => {
                        let options = FileDialogOptions::new("open-file").filters(vec![
                            FileDialogFilter::new().name("Drawings").pattern(IMPORT_EXTS.join(";")),
                            FileDialogFilter::new().name("All files").pattern("*"),
                        ]);
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        let paths = grants.persist(&response.files, false)?;
                        Ok(paths.into_iter().next().map(|path| path.to_string_lossy().into_owned()))
                    }
                    FileDialogRequest::Save { suggested } => {
                        let file_name = Path::new(&suggested)
                            .file_name()
                            .map_or_else(|| "Drawing.dxf".into(), |file| file.to_string_lossy().into_owned());
                        let options = FileDialogOptions::new("save-file").filters(save_filters(&suggested)).suggested_name(file_name);
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        let paths = grants.persist(&response.files, true)?;
                        Ok(paths.into_iter().next().map(|path| path.to_string_lossy().into_owned()))
                    }
                    FileDialogRequest::Lisp { dir } => {
                        let options = with_dir(
                            FileDialogOptions::new("open-file").filters(vec![
                                FileDialogFilter::new().name("AutoLISP").pattern("lsp"),
                                FileDialogFilter::new().name("All files").pattern("*"),
                            ]),
                            Path::new(&dir),
                        );
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        let paths = grants.persist(&response.files, false)?;
                        Ok(paths.into_iter().next().map(|path| path.to_string_lossy().into_owned()))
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
