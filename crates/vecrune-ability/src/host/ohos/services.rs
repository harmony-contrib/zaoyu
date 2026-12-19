//! Inject OpenHarmony services without compiling any desktop platform module.

use openharmony_ability::OpenHarmonyApp;
use std::{path::Path, sync::Arc};
use vectorcraft_engine::cmd::recovery::FolderStore;
use vectorcraft_ui_egui::Services;

use super::{
    clipboard,
    files::{self, Errors, Grants},
};

pub fn build(ability: &OpenHarmonyApp, grants: &Arc<Grants>, directory: &Path, errors: &Errors, repaint: &egui::Context) -> Services {
    let writer: vectorcraft_ui_egui::background::SharedWriteFn = {
        let (ability, grants) = (ability.clone(), grants.clone());
        Arc::new(move |path, bytes| {
            files::authorize(&ability, &grants, path)?;
            vectorcraft_format::write_atomic(Path::new(path), bytes).map_err(|e| e.to_string())
        })
    };
    let stream: vectorcraft_ui_egui::background::SharedStreamFn = {
        let (ability, grants) = (ability.clone(), grants.clone());
        Arc::new(move |path, fill| {
            files::authorize(&ability, &grants, path)?;
            vectorcraft_format::write_atomic_with(Path::new(path), |file| fill(file)).map_err(|e| e.to_string())
        })
    };
    let probe_ability = ability.clone();
    let probe_errors = errors.clone();
    let probe_repaint = repaint.clone();
    Services {
        branding: Some(vectorcraft_ui_egui::Branding {
            name: "Vecrune",
            icon_png: include_bytes!("../../../../../branding/vecrune-128.png"),
            attribution: "Vecrune is an independent HarmonyOS adaptation of VectorCraft. MIT OR Apache-2.0. Upstream contributors retain their copyrights. Fonts: Source Sans 3, Inter, JetBrains Mono (OFL). Icons: Lucide (ISC).",
        }),
        read: Some(Box::new(files::read)),
        write: Some(Box::new({
            let writer = writer.clone();
            move |path, bytes| writer(path, bytes)
        })),
        write_shared: Some(writer),
        stream_shared: Some(stream),
        exists: Some(Arc::new(|path| Path::new(path).exists())),
        clipboard: Some(Box::new(clipboard::Clipboard::new(ability.clone(), errors.clone(), Some(repaint.clone())))),
        clipboard_probe: Some(Box::new(move || Box::new(clipboard::Clipboard::new(probe_ability, probe_errors, Some(probe_repaint))))),
        recovery_store: Some(Arc::new(FolderStore::new(directory.join("recovery")))),
        ..Default::default()
    }
}
