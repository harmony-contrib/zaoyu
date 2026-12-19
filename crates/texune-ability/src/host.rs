//! HarmonyOS lifecycle and persistence for the pinned TextureCraft editor.
#![forbid(unsafe_code)]

use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
};
use texturecraft_ui_egui::{FileDialogKind, Services};
use winit::platform::ohos::events::PlatformEvent;
use zaoyu_ohos_common::grants::{DialogMode, DialogSpec, Grants, spawn_file_dialog};

const ICON_PNG: &[u8] = include_bytes!("../../../branding/texune-128.png");

pub(super) fn start(ability: openharmony_ability::OpenHarmonyApp) -> Result<(), String> {
    install_logger();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|error| format!("Cannot create Texune data directory: {error}"))?;

    let grants = Arc::new(Grants::new(directory.clone()));
    if let Err(error) = grants.restore_async("texune-grants") {
        log::warn!("Could not start background grant restore; restoring inline: {error}");
        grants.restore();
    }
    let system_cfg = zaoyu_ohos_common::config::read_system_config(&ability);
    let dialog_ability = ability.clone();
    let url_ability = ability.clone();
    let events = winit::platform::ohos::events::subscribe();

    let session = texturecraft_engine::sample_session(256, 64)
        .or_else(|_| {
            texturecraft_engine::Session::new_project(
                "Untitled",
                texturecraft_engine::geom::primitives::material_ball(),
                "builtin:material_ball",
                None,
                256,
            )
        })
        .map_err(|error| format!("Cannot create Texune initial session: {error}"))?;

    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Texune")
            .with_app_id("com.richerfu.texune")
            .with_min_inner_size([960.0, 600.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Texune",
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
    zaoyu_ohos_common::gpu::configure_native_options(&mut options);
    eframe::run_native(
        "Texune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            let dialog_grants = Arc::clone(&grants);
            let dialog_ctx = cc.egui_ctx.clone();
            let services = Services {
                branding: Some(texturecraft_ui_egui::Branding {
                    name: "Texune",
                    icon_png: ICON_PNG,
                    attribution: "Texune · 造隅。Based on TextureCraft, copyright the original contributors. MIT OR Apache-2.0; see packaged licenses.",
                }),
                file_dialog: Some(Box::new(move |request| {
                    let mode = match request.kind {
                        FileDialogKind::Open => DialogMode::Open,
                        FileDialogKind::OpenMany => DialogMode::OpenMany,
                        FileDialogKind::Save => DialogMode::Save,
                        FileDialogKind::Folder => DialogMode::Folder,
                    };
                    let filters = request.filters.into_iter().map(|filter| (filter.name, filter.extensions)).collect();
                    spawn_file_dialog(
                        dialog_ability.clone(),
                        Arc::clone(&dialog_grants),
                        dialog_ctx.clone(),
                        DialogSpec { mode, filters, directory: request.directory, file_name: request.file_name },
                    )
                })),
                open_url: Some(Box::new(move |url| zaoyu_ohos_common::url::open_url(&url_ability, url))),
            };
            let mut app = texturecraft_ui_egui::TextureCraftApp::new(cc, session);
            app.services = services;
            zaoyu_ohos_common::fonts::install_cjk_fallback(&cc.egui_ctx);
            if app.ui.prefs.language.is_empty()
                && let Some(lang) = system_cfg.language
            {
                app.ui.prefs.language = lang;
            }
            app.ui.windows.start = app.ui.prefs.start_window;
            log::info!("Texune {} OpenHarmony workbench ready", env!("CARGO_PKG_VERSION"));
            Ok(Box::new(App { app, grants, events }))
        }),
    )
    .map_err(|error| format!("Texune event loop failed: {error}"))
}

fn install_logger() {
    let spec = std::env::var("RUST_LOG").ok().filter(|value| !value.trim().is_empty());
    let filter = ohos_hilog_binding::log::FilterBuilder::new()
        .parse(spec.as_deref().unwrap_or("warn,texturecraft=info,texune_ability=info"))
        .build();
    ohos_hilog_binding::log::init_once(
        ohos_hilog_binding::log::Config::default().with_tag("Texune").with_max_level(log::LevelFilter::Trace).with_filter(filter).format(
            |formatter, record| {
                write!(
                    formatter,
                    "{} {} {}: {}",
                    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ"),
                    record.level(),
                    record.target(),
                    record.args()
                )
            },
        ),
    );
}

struct App {
    app: texturecraft_ui_egui::TextureCraftApp,
    grants: Arc<Grants>,
    events: mpsc::Receiver<PlatformEvent>,
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        for path in zaoyu_ohos_common::grants::drain_want_paths(&self.events, &self.grants) {
            self.app.ui.windows.start = false;
            texturecraft_ui_egui::windows::open_path(&mut self.app, &path.to_string_lossy());
        }
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        texturecraft_ui_egui::framework::before_ui(ui.ctx(), &*frame);
        self.app.ui(ui, frame);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, input);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.app.save(storage);
    }

    fn auto_save_interval(&self) -> std::time::Duration {
        self.app.auto_save_interval()
    }
}
