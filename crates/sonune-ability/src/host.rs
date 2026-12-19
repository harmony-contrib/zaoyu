//! HarmonyOS lifecycle and services for the pinned SoundCraft editor.
#![forbid(unsafe_code)]

mod files;
mod logging;
mod preferences;

use openharmony_ability::OpenHarmonyApp;
use soundcraft_ui_egui::{Branding, Services, SoundApp, UiState, docking};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
};
use winit::platform::ohos::events::PlatformEvent;

const ICON_PNG: &[u8] = include_bytes!("../../../branding/sonune-128.png");

pub(super) fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    logging::install();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    for name in ["Autosave", "Presets"] {
        if let Err(error) = std::fs::create_dir_all(directory.join(name)) {
            log::warn!("could not create {name} directory: {error}");
        }
    }

    let grants = Arc::new(files::Grants::new(directory.clone()));
    if let Err(error) = grants.restore_async("sonune-grants") {
        log::warn!("Could not start background grant restore; restoring inline: {error}");
        grants.restore();
    }
    let pick_ability = ability.clone();
    let system_cfg = zaoyu_ohos_common::config::read_system_config(&ability);
    let events = winit::platform::ohos::events::subscribe();

    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Sonune")
            .with_app_id("com.richerfu.sonune")
            .with_min_inner_size([960.0, 600.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Sonune",
    );
    let mut options = eframe::NativeOptions {
        openharmony_app: Some(ability),
        viewport,
        persistence_path: Some(directory.join("ui.ron")),
        // HarmonyOS owns root window size/placement; never replay saved desktop geometry.
        persist_window: false,
        system_font_fallback: false,
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    zaoyu_ohos_common::fonts::preload_cjk_fonts();
    zaoyu_ohos_common::gpu::configure_native_options(&mut options);
    eframe::run_native(
        "Sonune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            soundcraft_ui_egui::framework::install(&cc.egui_ctx, false)?;
            zaoyu_ohos_common::fonts::install_cjk_fonts_async(cc.egui_ctx.clone());
            let services = Services {
                branding: Some(Branding {
                    name: "Sonune",
                    icon_png: ICON_PNG,
                    attribution: "Sonune · 造隅。Based on SoundCraft, copyright the original contributors. MIT OR Apache-2.0; see packaged licenses.",
                }),
                file_dialog: Some(files::file_dialog_service(pick_ability, Arc::clone(&grants), cc.egui_ctx.clone())),
                ..Default::default()
            };
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, services);
            app.ui.theme = match system_cfg.theme {
                Some(zaoyu_ohos_common::config::SystemTheme::Light) => soundcraft_ui_egui::theme::ThemeMode::Light,
                _ => soundcraft_ui_egui::theme::ThemeMode::Dark,
            };
            if let Some(lang) = system_cfg.language.as_deref().and_then(soundcraft_ui_egui::localization::Language::parse) {
                app.ui.language = lang;
            }
            app.autosave_dir = Some(directory.join("Autosave"));
            app.preset_dir = Some(directory.join("Presets"));
            app.leftovers = soundcraft_engine::autosave::leftovers(&directory.join("Autosave"));
            load_preferences(&mut app, &directory);
            log::info!("Sonune {} OpenHarmony workbench ready", env!("CARGO_PKG_VERSION"));
            Ok(Box::new(App { app, directory, grants, events }))
        }),
    )
    .map_err(|error| error.to_string())
}

fn load_preferences(app: &mut SoundApp, directory: &std::path::Path) {
    let Some(bytes) = preferences::read(directory) else { return };
    let restored = (|| -> Result<UiState, String> {
        let mut saved = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
        docking::reset_old_layouts(&mut saved);
        let mut ui: UiState = serde_json::from_value(saved).map_err(|error| error.to_string())?;
        docking::validate(&ui.docking)?;
        docking::validate_mix(&ui.mix_docking)?;
        ui.plugin_windows.clear();
        ui.status.clear();
        if !ui.ui_scale.is_finite() || ui.ui_scale <= 0.0 {
            ui.ui_scale = 1.0;
        }
        Ok(ui)
    })();
    match restored {
        Ok(ui) => {
            app.extra.ui_scale = ui.ui_scale;
            app.ui = ui;
        }
        Err(error) => log::warn!("could not restore ui.json: {error}"),
    }
}

struct App {
    app: SoundApp,
    directory: PathBuf,
    grants: Arc<files::Grants>,
    events: mpsc::Receiver<PlatformEvent>,
}

impl App {
    fn save_preferences(&self) {
        let mut ui = self.app.ui.clone();
        ui.plugin_windows.clear();
        ui.status.clear();
        ui.ui_scale = self.app.extra.ui_scale;
        ui.docking_version = docking::LAYOUT_VERSION;
        match serde_json::to_vec_pretty(&ui) {
            Ok(bytes) => {
                if let Err(error) = preferences::write(&self.directory, &bytes) {
                    log::warn!("could not save ui.json: {error}");
                }
            }
            Err(error) => log::warn!("could not serialize preferences: {error}"),
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.app.guarded(|app| app.logic(ctx));
        if self.app.quit_requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if self.app.take_recent_changed() {
            self.save_preferences();
        }
        self.app.close_path(ctx);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        for path in zaoyu_ohos_common::grants::drain_want_paths(&self.events, &self.grants) {
            raw.dropped_files.push(Arc::new(zaoyu_ohos_common::grants::DroppedPathFile(path)));
        }
        self.app.raw_input_hook(ctx, raw);
        self.app.before_input(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        soundcraft_ui_egui::framework::before_ui(ui.ctx(), &*frame);
        self.app.guarded(|app| app.ui(ui));
    }

    fn on_exit(&mut self) {
        self.app.close_autosave();
        self.save_preferences();
        self.app.player = None;
        soundcraft_engine::shutdown_plugin_hosts();
        log::logger().flush();
    }

    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        self.save_preferences();
    }
}
