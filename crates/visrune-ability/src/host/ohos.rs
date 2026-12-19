//! OpenHarmony lifecycle, sandbox persistence and native egui hosting.

use super::logging;
use artcraft_native::{FileDialogKind, Services};
use openharmony_ability::OpenHarmonyApp;
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock, mpsc},
    time::SystemTime,
};
use winit::platform::ohos::events::PlatformEvent;
use zaoyu_ohos_common::grants::{DialogMode, DialogSpec, Grants, spawn_file_dialog};

const ICON_PNG: &[u8] = include_bytes!("../../../../branding/visrune-128.png");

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
            let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("visrune: {report}\n"));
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
            Ok(path) => log::info!("Visrune {}, log file {}", env!("CARGO_PKG_VERSION"), path.display()),
            Err(error) => log::warn!("Cannot open session log: {error}"),
        }
    }
    let grants = Arc::new(Grants::new(directory.clone()));
    if let Err(error) = grants.restore_async("visrune-grants") {
        log::warn!("Could not start background grant restore; restoring inline: {error}");
        grants.restore();
    }
    let events = winit::platform::ohos::events::subscribe();

    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Visrune")
            .with_app_id("com.richerfu.visrune")
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Visrune",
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
    zaoyu_ohos_common::fonts::preload_cjk_fonts();
    zaoyu_ohos_common::gpu::configure_native_options(&mut options);
    eframe::run_native(
        "Visrune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            let branding = artcraft_native::Branding {
                name: "Visrune",
                icon_png: ICON_PNG,
                attribution: "Visrune · 造隅。Based on ArtCraft Studio, copyright the original contributors. MIT OR Apache-2.0; see packaged licenses.",
            };
            let dialog_grants = Arc::clone(&grants);
            let dialog_ctx = cc.egui_ctx.clone();
            let services = Services {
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
                open_url: Some(Arc::new(move |url| zaoyu_ohos_common::url::open_url(&url_ability, url))),
            };
            let app = artcraft_native::ArtcraftApp::with_branding(cc, branding, &directory).with_services(services);
            zaoyu_ohos_common::fonts::install_cjk_fonts_async(cc.egui_ctx.clone());
            log::info!("Visrune OpenHarmony workbench ready");
            Ok(Box::new(App { app, grants, events }))
        }),
    )
    .map_err(|error| error.to_string())
}

struct App {
    app: artcraft_native::ArtcraftApp,
    grants: Arc<Grants>,
    events: mpsc::Receiver<PlatformEvent>,
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        for path in zaoyu_ohos_common::grants::drain_want_paths(&self.events, &self.grants) {
            raw.dropped_files.push(Arc::new(zaoyu_ohos_common::grants::DroppedPathFile(path)));
        }
        self.app.raw_input_hook(ctx, raw);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.app.save(storage);
    }

    fn on_exit(&mut self) {
        self.app.on_exit();
    }
}
