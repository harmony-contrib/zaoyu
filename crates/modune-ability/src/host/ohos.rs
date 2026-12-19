//! OpenHarmony lifecycle, sandbox persistence and native egui hosting.

use super::logging;
use craft_anything_ui_egui::{FileDialogAnswer, FileDialogFn, FileDialogRequest, Services};
use openharmony_ability::OpenHarmonyApp;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, mpsc},
    time::SystemTime,
};
use winit::platform::ohos::{
    events::PlatformEvent,
    plugins::files::{FileDialogFilter as OhosFilter, FileDialogOptions, FilesExt as _},
    task,
};
use zaoyu_ohos_common::grants::{Grants, save_filters};

const ICON_PNG: &[u8] = include_bytes!("../../../../branding/modune-128.png");

struct OhosLogger(logging::AppLogger);

impl log::Log for OhosLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        self.0.enabled(metadata)
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        self.0.log(record);
        let thread = std::thread::current();
        let line = logging::format_line(
            &logging::timestamp(SystemTime::now()),
            record.level(),
            thread.name().unwrap_or("?"),
            record.target(),
            &record.args().to_string(),
        );
        let message = line.trim_end_matches('\n').replace('\0', "");
        match record.level() {
            log::Level::Error => ohos_hilog_binding::error(message),
            log::Level::Warn => ohos_hilog_binding::warn(message),
            log::Level::Info => ohos_hilog_binding::info(message),
            log::Level::Debug | log::Level::Trace => ohos_hilog_binding::debug(message),
        }
    }

    fn flush(&self) {
        self.0.flush();
    }
}

fn install_logger() -> Option<&'static logging::AppLogger> {
    static LOGGER: OnceLock<OhosLogger> = OnceLock::new();
    let spec = std::env::var("RUST_LOG").ok().filter(|spec| !spec.trim().is_empty());
    let filter = logging::Filter::parse(spec.as_deref().unwrap_or(logging::DEFAULT_FILTER));
    let max = filter.max();
    let logger = LOGGER.get_or_init(|| OhosLogger(logging::AppLogger::new(filter, true)));
    log::set_logger(logger).ok()?;
    log::set_max_level(max);
    Some(&logger.0)
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let trace = std::backtrace::Backtrace::capture();
        let report = if trace.status() == std::backtrace::BacktraceStatus::Captured {
            format!("internal error: {info}\n{trace}")
        } else {
            format!("internal error: {info}")
        };
        if log::log_enabled!(log::Level::Error) {
            log::error!("{report}");
        } else {
            let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("modune: {report}\n"));
        }
    }));
}

pub(super) fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    let logger = install_logger();
    install_panic_hook();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("Cannot create application data directory {}: {error}", directory.display()))?;
    if let Some(logger) = logger {
        match logger.attach_dir(&directory.join("logs")) {
            Ok(path) => log::info!("Modune {}, log file {}", env!("CARGO_PKG_VERSION"), path.display()),
            Err(error) => log::warn!("Cannot open session log: {error}"),
        }
    }
    let grants = Arc::new(Grants::new(directory.clone()));
    if let Err(error) = grants.restore_async("modune-grants") {
        log::warn!("Could not start background grant restore; restoring inline: {error}");
        grants.restore();
    }
    let events = winit::platform::ohos::events::subscribe();

    // Settings::save writes to Settings::path(). Pin it in-process to the same application data
    // directory the session uses so saves never fall back to a sandboxed user config dir with EPERM.
    craft_anything_engine::settings::set_config_dir(Some(directory.clone()));
    let mut session = craft_anything_engine::Session::isolated(&directory);
    let plugins = craft_anything_engine::plugins::install(&mut session);
    let mut layer_tools = craft_anything_ai::tools();
    layer_tools.extend(craft_anything_setup::tools::specs());
    let engine = craft_anything_engine::Engine::shared_with(session, layer_tools, plugins);
    let hub = Arc::new(craft_anything_ai::AiHub::new(engine.clone()));

    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Modune")
            .with_app_id("com.richerfu.modune")
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Modune",
    );
    let dialog_ability = ability.clone();
    let url_ability = ability.clone();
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
    // Upstream `CraftApp::setup_context` runs `theme::install_fonts`, which loads HarmonyOS CJK
    // fonts into Proportional/Monospace/medium/semibold; skip the duplicate zaoyu-ohos-common copy.
    zaoyu_ohos_common::gpu::configure_native_options(&mut options);
    eframe::run_native(
        "Modune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            craft_anything_ui_egui::CraftApp::setup_context(&cc.egui_ctx);
            let mut app = craft_anything_ui_egui::CraftApp::new(engine, hub).with_services(Services {
                file_dialog: Some(file_dialog_service(dialog_ability, Arc::clone(&grants), cc.egui_ctx.clone())),
                open_url: Some(Box::new(move |url| {
                    if let Err(error) = zaoyu_ohos_common::url::open_url(&url_ability, url) {
                        log::warn!("{error}");
                    }
                })),
            });
            app.branding = Some(craft_anything_ui_egui::Branding {
                name: "Modune",
                icon_png: ICON_PNG,
                attribution: "Modune · 造隅。Based on Craft Anything, copyright the original contributors. MIT OR Apache-2.0; see packaged licenses.",
            });
            app.load_prefs(cc.storage);
            log::info!("Modune OpenHarmony workbench ready");
            Ok(Box::new(App { app, grants, events }))
        }),
    )
    .map_err(|error| error.to_string())
}

fn map_filters(filters: &[craft_anything_ui_egui::FileDialogFilter]) -> Vec<OhosFilter> {
    let mut mapped: Vec<OhosFilter> = filters
        .iter()
        .filter(|filter| !filter.extensions.is_empty())
        .map(|filter| OhosFilter::new().name(filter.name.clone()).pattern(filter.extensions.join(";")))
        .collect();
    mapped.push(OhosFilter::new().name("All files").pattern("*"));
    mapped
}

fn file_dialog_service(ability: OpenHarmonyApp, grants: Arc<Grants>, ctx: egui::Context) -> FileDialogFn {
    Box::new(move |request| {
        let (tx, rx) = mpsc::channel();
        let app = ability.clone();
        let grants = Arc::clone(&grants);
        let ctx = ctx.clone();
        task::spawn(async move {
            let answer: FileDialogAnswer = async {
                match request {
                    FileDialogRequest::OpenFile { filters, multiple, .. } => {
                        let mut options = FileDialogOptions::new("open-file").allow_many(multiple);
                        if !filters.is_empty() {
                            options = options.filters(map_filters(&filters));
                        }
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        grants.persist(&response.files, false)
                    }
                    FileDialogRequest::OpenFolder { .. } => {
                        let options = FileDialogOptions::new("open-folder");
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        grants.persist(&response.files, true)
                    }
                    FileDialogRequest::SaveFile { suggested_name, filters, .. } => {
                        let file_name = Path::new(&suggested_name)
                            .file_name()
                            .map_or_else(|| "export.txt".into(), |name| name.to_string_lossy().into_owned());
                        let ohos_filters = if filters.is_empty() { save_filters(&file_name) } else { map_filters(&filters) };
                        let options = FileDialogOptions::new("save-file").filters(ohos_filters).suggested_name(file_name);
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        grants.persist(&response.files, true)
                    }
                }
            }
            .await;
            let _ = tx.send(answer);
            ctx.request_repaint();
        });
        rx
    })
}

struct App {
    app: craft_anything_ui_egui::CraftApp,
    grants: Arc<Grants>,
    events: mpsc::Receiver<PlatformEvent>,
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        for path in zaoyu_ohos_common::grants::drain_want_paths(&self.events, &self.grants) {
            self.app.open_path(path);
        }
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, raw);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.app.save(storage);
    }

    fn on_exit(&mut self) {
        self.app.on_exit();
    }
}
