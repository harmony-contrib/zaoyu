//! HarmonyOS lifecycle and services for the pinned WordCraft editor.
#![forbid(unsafe_code)]

mod files;
mod logging;
#[path = "../../shared/ohos_files.rs"]
mod picker;
mod preferences;

use craft_quilrune as framework;
use craft_quilrune::platform::open::{FileIntake, IntakeSender};
use craft_quilrune::ui::shell::embed;
use openharmony_ability::OpenHarmonyApp;
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
};
use winit::platform::ohos::events::PlatformEvent;
use wordcraft_ui_egui::{Branding, Services, UiState, WordApp};

const ICON_PNG: &[u8] = include_bytes!("../../../branding/quilrune-128.png");

pub(super) fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    logging::install();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    if let Err(error) = std::fs::create_dir_all(directory.join("Templates")) {
        log::warn!("could not create templates directory: {error}");
    }
    let fonts_repaint: Arc<std::sync::OnceLock<egui::Context>> = Arc::new(std::sync::OnceLock::new());
    spawn_user_fonts(directory.join("fonts"), Arc::clone(&fonts_repaint));

    let grants = Arc::new(files::Grants::new(directory.clone()));
    if let Err(error) = grants.restore_async("quilrune-grants") {
        log::warn!("Could not start background grant restore; restoring inline: {error}");
        grants.restore();
    }
    let file_ability = ability.clone();
    let system_cfg = zaoyu_ohos_common::config::read_system_config(&ability);
    let events = winit::platform::ohos::events::subscribe();

    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Quilrune")
            .with_app_id("com.richerfu.quilrune")
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Quilrune",
    );
    let mut options = eframe::NativeOptions {
        openharmony_app: Some(ability),
        // With several keys queued during document layout the ArkUI pre/post
        // callbacks can pair the wrong key with an IME commit. Use one native stream.
        event_loop_builder: Some(Box::new(|builder| {
            use winit::platform::ohos::EventLoopBuilderExtOpenHarmony as _;
            builder.with_raw_keyboard_input(true);
        })),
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
        "Quilrune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            let _ = fonts_repaint.set(cc.egui_ctx.clone());
            zaoyu_ohos_common::fonts::install_cjk_fonts_async(cc.egui_ctx.clone());
            let wake_ctx = cc.egui_ctx.clone();
            let (intake, intake_tx) = FileIntake::new(craft_quilrune::host::Wake::new(move || wake_ctx.request_repaint()));
            let services = Services {
                branding: Some(Branding {
                    name: "Quilrune",
                    icon_png: ICON_PNG,
                    attribution: "Quilrune · 造隅。Based on WordCraft, copyright the original contributors. MIT OR Apache-2.0; see packaged licenses.",
                }),
                templates_dir: Some(directory.join("Templates")),
                intake: Some(intake),
                ..Default::default()
            };
            let mut session = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
            let ctx = cc.egui_ctx.clone();
            if let Err(error) = session.enable_recovery(directory.join("recovery"), Arc::new(move || ctx.request_repaint())) {
                log::warn!("local recovery unavailable: {error}");
            }
            let lang = system_cfg
                .language
                .as_deref()
                .and_then(wordcraft_ui_egui::i18n::lang_from_tag)
                .unwrap_or_else(wordcraft_ui_egui::i18n::system_lang);
            wordcraft_ui_egui::i18n::apply_language(lang);
            let host = Arc::new(
                craft_quilrune::host::Host::builder(wordcraft_ui_egui::APP)
                    .files(Arc::new(picker::Picker::new(file_ability, Arc::clone(&grants), cc.egui_ctx.clone())))
                    .i18n(wordcraft_ui_egui::i18n::catalogs())
                    .lang(lang.craft_lang())
                    .build(),
            );
            let mut app = WordApp::new(session, services).with_host(host);
            app.ui.theme = match system_cfg.theme {
                Some(zaoyu_ohos_common::config::SystemTheme::Light) => wordcraft_ui_egui::theme::Appearance::Light,
                _ => wordcraft_ui_egui::theme::Appearance::Dark,
            };
            if let Some(bytes) = preferences::read(&directory) {
                if let Some(ui) = UiState::from_json(&bytes) {
                    app.apply_prefs(ui);
                } else {
                    log::warn!("could not restore ui.json: invalid preferences");
                }
            }
            app.start_screen();
            log::info!("Quilrune {} OpenHarmony workbench ready", env!("CARGO_PKG_VERSION"));
            Ok(Box::new(App { app, directory, grants, events, intake_tx }))
        }),
    )
    .map_err(|error| error.to_string())
}

/// Load the user's installed fonts on a worker so startup never waits on reading/decoding them.
/// `FontDb` bumps its generation when faces arrive, so text laid out earlier resolves again; the
/// repaint makes that visible as soon as the creator published its context.
fn spawn_user_fonts(dir: PathBuf, repaint: Arc<std::sync::OnceLock<egui::Context>>) {
    let spawned = std::thread::Builder::new().name("quilrune-user-fonts".into()).spawn(move || {
        let (loaded, skipped) = wordcraft_fonts::FontDb::global().load_user_fonts(&dir);
        log::info!("user fonts: {} loaded, {} skipped", loaded.len(), skipped.len());
        if !loaded.is_empty()
            && let Some(ctx) = repaint.get()
        {
            ctx.request_repaint();
        }
    });
    if let Err(error) = spawned {
        log::warn!("Could not start the user font loader: {error}");
    }
}

struct App {
    app: WordApp,
    directory: PathBuf,
    grants: Arc<files::Grants>,
    events: mpsc::Receiver<PlatformEvent>,
    intake_tx: IntakeSender,
}

impl App {
    fn save_preferences(&self) {
        match serde_json::to_vec_pretty(&self.app.prefs()) {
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
        let opened = zaoyu_ohos_common::grants::drain_want_paths(&self.events, &self.grants);
        if !opened.is_empty() {
            self.intake_tx.open(opened);
        }
        self.app.logic(ctx);
        if self.app.quit_requested && !self.app.printing.busy() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        embed::logic(ctx, || self.app.close_decision());
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        embed::before_ui(ui.ctx(), frame);
        self.app.ui(ui);
    }

    fn on_exit(&mut self) {
        self.app.session.finish_recovery();
        self.save_preferences();
        log::logger().flush();
    }

    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        self.save_preferences();
    }
}
