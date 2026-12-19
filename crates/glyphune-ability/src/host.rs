//! HarmonyOS lifecycle and services for the pinned FontCraft font manager & glyph inspector.
#![forbid(unsafe_code)]

mod clipboard;
mod files;
#[path = "../../shared/ohos_files.rs"]
mod picker;

use fontcraft::craft as framework;
use fontcraft::craft::platform::clipboard::Clipboard;
use fontcraft::craft::theme::Mode;
use fontcraft::craft::ui::shell::embed;
use fontcraft::{Branding, FontCraft, Services};
use openharmony_ability::OpenHarmonyApp;
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
};
use winit::platform::ohos::events::PlatformEvent;
use zaoyu_ohos_common::config::SystemTheme;

const ICON_PNG: &[u8] = include_bytes!("../../../branding/glyphune-128.png");

pub(super) fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    install_logger();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|error| format!("Cannot create Glyphune data directory: {error}"))?;

    let grants = Arc::new(files::Grants::new(directory.clone()));
    grants.restore_in_background("glyphune-grants");
    let system_cfg = zaoyu_ohos_common::config::read_system_config(&ability);
    let file_ability = ability.clone();
    let clip_ability = ability.clone();
    let url_ability = ability.clone();
    let events = winit::platform::ohos::events::subscribe();

    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Glyphune")
            .with_app_id("com.richerfu.glyphune")
            .with_min_inner_size([800.0, 520.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Glyphune",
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
        "Glyphune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            let initial_theme = system_cfg.theme.map(|theme| match theme {
                SystemTheme::Dark => Mode::Dark,
                SystemTheme::Light => Mode::Light,
            });
            let services = Services {
                branding: Some(Branding {
                    name: "Glyphune",
                    icon_png: ICON_PNG,
                    attribution: "Glyphune · 造隅。Based on FontCraft, copyright the original contributors. MIT OR Apache-2.0; see packaged licenses.",
                }),
                app_id: Some("com.richerfu.glyphune"),
                data_dir: Some(directory.clone()),
                files: Some(Arc::new(picker::Picker::new(file_ability, Arc::clone(&grants), cc.egui_ctx.clone()))),
                clipboard: Some(Clipboard::new(clipboard::OhosClipboard::new(clip_ability, cc.egui_ctx.clone()))),
                open_url: Some(Arc::new(move |url| zaoyu_ohos_common::url::open_url(&url_ability, url))),
                revealer: None,
                initial_language: system_cfg.language.clone(),
                initial_theme,
            };
            let app = FontCraft::install_and_new(&cc.egui_ctx, services)
                .map_err(|error| Box::<dyn std::error::Error + Send + Sync>::from(error.to_string()))?;
            // FontCraft registers its own HarmonyOS system font fallback (`HarmonyFonts`) on OHOS.
            log::info!("Glyphune {} OpenHarmony workbench ready", env!("CARGO_PKG_VERSION"));
            Ok(Box::new(App { app, grants, events, pending_drops: Vec::new(), saw_close_requested: false }))
        }),
    )
    .map_err(|error| format!("Glyphune event loop failed: {error}"))
}

fn install_logger() {
    let spec = std::env::var("RUST_LOG").ok().filter(|value| !value.trim().is_empty());
    let filter = ohos_hilog_binding::log::FilterBuilder::new()
        .parse(spec.as_deref().unwrap_or("warn,fontcraft=info,craft_font=info,glyphune_ability=info"))
        .build();
    ohos_hilog_binding::log::init_once(
        ohos_hilog_binding::log::Config::default().with_tag("Glyphune").with_max_level(log::LevelFilter::Trace).with_filter(filter).format(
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
    app: FontCraft,
    grants: Arc<files::Grants>,
    events: mpsc::Receiver<PlatformEvent>,
    pending_drops: Vec<PathBuf>,
    /// True once `FontCraft::logic` ran with a root close request (`embed::logic` already invokes `close_requested`).
    saw_close_requested: bool,
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        for dropped in &raw.dropped_files {
            let path = dropped.path();
            if !path.as_os_str().is_empty() {
                self.pending_drops.push(path.to_path_buf());
            }
        }
        self.app.raw_input_hook(ctx, raw);
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        for path in zaoyu_ohos_common::grants::drain_want_paths(&self.events, &self.grants) {
            self.app.open_file(path);
        }
        for path in self.pending_drops.drain(..) {
            self.app.open_file(path);
        }
        if ctx.input(|input| input.viewport().close_requested()) {
            self.saw_close_requested = true;
        }
        self.app.logic(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        embed::before_ui(ui.ctx(), frame);
        self.app.ui(ui);
    }

    fn on_exit(&mut self) {
        // `FontCraft::logic` already calls `close_requested()` via `embed::logic` on viewport close.
        if !self.saw_close_requested {
            let _ = self.app.close_requested();
        }
        log::logger().flush();
    }
}
