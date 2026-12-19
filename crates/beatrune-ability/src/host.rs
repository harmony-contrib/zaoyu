//! HarmonyOS lifecycle and services for the pinned LoopCraft beat-making workbench.
#![forbid(unsafe_code)]

use loopcraft_ui_egui::{Branding, FileDialogAnswer, FileDialogRequest, LoopcraftApp, Services};
use openharmony_ability::OpenHarmonyApp;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};
use winit::platform::ohos::{
    events::PlatformEvent,
    plugins::files::{FileDialogFilter, FileDialogOptions, FilesExt as _},
    task,
};
use zaoyu_ohos_common::{
    clipboard::ClipboardHelper,
    config::SystemTheme,
    grants::{Grants, save_filters, with_dir},
};

const ICON_PNG: &[u8] = include_bytes!("../../../branding/beatrune-128.png");

pub(super) fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    install_logger();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|error| format!("Cannot create Beatrune data directory: {error}"))?;
    loopcraft_engine::autosave::set_data_dir(directory.clone());

    let grants = Arc::new(Grants::new(directory.clone()));
    if let Err(error) = grants.restore_async("beatrune-grants") {
        log::warn!("Could not start background grant restore; restoring inline: {error}");
        grants.restore();
    }
    let system_cfg = zaoyu_ohos_common::config::read_system_config(&ability);
    let dialog_ability = ability.clone();
    let url_ability = ability.clone();
    let clip_helper = ClipboardHelper::new(ability.clone());
    let events = winit::platform::ohos::events::subscribe();

    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Beatrune")
            .with_app_id("com.richerfu.beatrune")
            .with_min_inner_size([960.0, 600.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Beatrune",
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
        "Beatrune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            let mut session = loopcraft_engine::Session::default();
            if directory.join("prefs.json").is_file() {
                session.apply_prefs(&loopcraft_engine::prefs::stored());
            } else if system_cfg.theme == Some(SystemTheme::Light) {
                session.view.theme = loopcraft_engine::Theme::Light;
            }
            let services = Services {
                branding: Some(Branding {
                    name: "Beatrune",
                    icon_png: ICON_PNG,
                    attribution: "Beatrune · 造隅。Based on LoopCraft, copyright the original contributors. MIT OR Apache-2.0; see packaged licenses.",
                }),
                file_dialog: Some(file_dialog_service(dialog_ability, Arc::clone(&grants), cc.egui_ctx.clone())),
                open_url: Some(Box::new(move |url| zaoyu_ohos_common::url::open_url(&url_ability, url))),
                reveal_file: None,
                copy_text: Some(Box::new(move |text| {
                    clip_helper.write_text(text.to_owned());
                    Ok(())
                })),
            };
            let app = LoopcraftApp::new_with_services(session, services).with_context(&cc.egui_ctx).with_recovery();
            zaoyu_ohos_common::fonts::install_cjk_fonts_async(cc.egui_ctx.clone());
            log::info!("Beatrune {} OpenHarmony workbench ready", env!("CARGO_PKG_VERSION"));
            Ok(Box::new(App { app, grants, events }))
        }),
    )
    .map_err(|error| format!("Beatrune event loop failed: {error}"))
}

fn open_filters(extensions: &[String], purpose: &str) -> Vec<FileDialogFilter> {
    let mut filters = Vec::new();
    if !extensions.is_empty() {
        let label = if purpose.contains("Audio") || purpose.contains("SoundFont") {
            "Audio & SoundFont"
        } else if purpose.contains("Midi") {
            "MIDI"
        } else {
            "Supported files"
        };
        filters.push(FileDialogFilter::new().name(label).pattern(extensions.join(";")));
    }
    filters.push(FileDialogFilter::new().name("All files").pattern("*"));
    filters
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
                    FileDialogRequest::Open { purpose, extensions } => {
                        let options = FileDialogOptions::new("open-file").filters(open_filters(&extensions, &purpose));
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        Ok(grants.persist(&response.files, false)?.into_iter().next())
                    }
                    FileDialogRequest::Save { default, .. } => {
                        let file_name =
                            default.file_name().map_or_else(|| "untitled.loopproj".into(), |file| file.to_string_lossy().into_owned());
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

fn install_logger() {
    let spec = std::env::var("RUST_LOG").ok().filter(|value| !value.trim().is_empty());
    let filter =
        ohos_hilog_binding::log::FilterBuilder::new().parse(spec.as_deref().unwrap_or("warn,loopcraft=info,beatrune_ability=info")).build();
    ohos_hilog_binding::log::init_once(
        ohos_hilog_binding::log::Config::default().with_tag("Beatrune").with_max_level(log::LevelFilter::Trace).with_filter(filter).format(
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
    app: LoopcraftApp,
    grants: Arc<Grants>,
    events: mpsc::Receiver<PlatformEvent>,
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, raw);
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

    fn on_exit(&mut self) {
        self.app.on_exit();
        log::logger().flush();
    }
}
