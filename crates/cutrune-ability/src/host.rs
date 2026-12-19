//! HarmonyOS lifecycle and services for the pinned StencilCraft cutting workbench.
#![forbid(unsafe_code)]

use openharmony_ability::OpenHarmonyApp;
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
};
use stencilcraft::{Branding, ClipboardHooks, FileDialogAnswer, FileDialogRequest, FileFilter, Services, StencilApp};
use winit::platform::ohos::{
    events::PlatformEvent,
    plugins::files::{FileDialogFilter, FileDialogOptions, FilesExt as _},
    task,
};
use zaoyu_ohos_common::{
    clipboard::ClipboardHelper,
    config::SystemTheme,
    grants::{Grants, save_filters},
};

const ICON_PNG: &[u8] = include_bytes!("../../../branding/cutrune-128.png");

pub(super) fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    install_logger();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|error| format!("Cannot create Cutrune data directory: {error}"))?;
    let had_saved_settings = directory.join("settings.json").is_file();

    let grants = Arc::new(Grants::new(directory.clone()));
    if let Err(error) = grants.restore_async("cutrune-grants") {
        log::warn!("Could not start background grant restore; restoring inline: {error}");
        grants.restore();
    }
    let system_cfg = zaoyu_ohos_common::config::read_system_config(&ability);
    let dialog_ability = ability.clone();
    let url_ability = ability.clone();
    let clip_read = ClipboardHelper::new(ability.clone());
    let clip_write = ClipboardHelper::new(ability.clone());
    let events = winit::platform::ohos::events::subscribe();

    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Cutrune")
            .with_app_id("com.richerfu.cutrune")
            .with_min_inner_size([960.0, 600.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Cutrune",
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
        "Cutrune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            let services = Services {
                branding: Some(Branding {
                    name: "Cutrune",
                    icon_png: ICON_PNG,
                    attribution: "Cutrune · 造隅。Based on StencilCraft, copyright the original contributors. MIT OR Apache-2.0; see packaged licenses.",
                }),
                data_dir: Some(directory.clone()),
                file_dialog: Some(file_dialog_service(dialog_ability, Arc::clone(&grants), cc.egui_ctx.clone())),
                clipboard: Some(ClipboardHooks {
                    get_text: Box::new(move || clip_read.read_text_blocking()),
                    set_text: Box::new(move |text| clip_write.write_text(text.to_owned())),
                }),
                open_url: Some(Box::new(move |url| zaoyu_ohos_common::url::open_url(&url_ability, url))),
                at_exit: Some(Box::new(|| log::logger().flush())),
            };
            let mut app = StencilApp::new_embedded(cc, services).map_err(Box::<dyn std::error::Error + Send + Sync>::from)?;
            if !had_saved_settings {
                if let Some(theme) = system_cfg.theme {
                    let dark = theme == SystemTheme::Dark;
                    app.prefs.dark_theme = dark;
                    app.theme = if dark {
                        stencilcraft_ui_egui::ColorTheme::Dark
                    } else {
                        stencilcraft_ui_egui::ColorTheme::Light
                    };
                }
                if app.prefs.language.eq_ignore_ascii_case("auto")
                    && let Some(lang) = system_cfg.language
                {
                    app.prefs.language = lang;
                    app.sync_language(&cc.egui_ctx);
                }
            }
            zaoyu_ohos_common::fonts::install_cjk_fallback(&cc.egui_ctx);
            log::info!("Cutrune {} OpenHarmony workbench ready", env!("CARGO_PKG_VERSION"));
            Ok(Box::new(App { app, grants, events }))
        }),
    )
    .map_err(|error| format!("Cutrune event loop failed: {error}"))
}

fn map_filters(filters: &[FileFilter]) -> Vec<FileDialogFilter> {
    let mut mapped: Vec<FileDialogFilter> = filters
        .iter()
        .filter(|filter| !filter.extensions.is_empty())
        .map(|filter| FileDialogFilter::new().name(filter.name.clone()).pattern(filter.extensions.join(";")))
        .collect();
    mapped.push(FileDialogFilter::new().name("All files").pattern("*"));
    mapped
}

fn file_dialog_service(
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
                    FileDialogRequest::OpenFile { filters } => {
                        let options = FileDialogOptions::new("open-file").filters(map_filters(&filters));
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        Ok(grants.persist(&response.files, false)?.into_iter().next())
                    }
                    FileDialogRequest::SaveFile { suggested_name, filters } => {
                        let file_name = if suggested_name.trim().is_empty() { "design.stencilcraft".to_owned() } else { suggested_name };
                        let dialog_filters = if filters.is_empty() { save_filters(&file_name) } else { map_filters(&filters) };
                        let options = FileDialogOptions::new("save-file").filters(dialog_filters).suggested_name(file_name);
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        let Some(uri) = response.files.first() else { return Ok(None) };
                        let path = winit::platform::ohos::drag_drop::file_path(uri).ok_or("Cannot resolve selected save URI")?;
                        if !grants.authorize_save(&app, &path).await? {
                            return Ok(None);
                        }
                        Ok(Some(path))
                    }
                    FileDialogRequest::PickFolder => {
                        let options = FileDialogOptions::new("open-folder");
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

fn install_logger() {
    let spec = std::env::var("RUST_LOG").ok().filter(|value| !value.trim().is_empty());
    let filter = ohos_hilog_binding::log::FilterBuilder::new()
        .parse(spec.as_deref().unwrap_or("warn,stencilcraft=info,cutrune_ability=info"))
        .build();
    ohos_hilog_binding::log::init_once(
        ohos_hilog_binding::log::Config::default().with_tag("Cutrune").with_max_level(log::LevelFilter::Trace).with_filter(filter).format(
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
    app: StencilApp,
    grants: Arc<Grants>,
    events: mpsc::Receiver<PlatformEvent>,
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.app.save(storage);
    }

    fn on_exit(&mut self) {
        self.app.on_exit();
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, raw);
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        self.app.clear_color(visuals)
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        for path in zaoyu_ohos_common::grants::drain_want_paths(&self.events, &self.grants) {
            self.app.open_file(&path);
        }
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
    }
}
