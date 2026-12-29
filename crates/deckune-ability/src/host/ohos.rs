//! OpenHarmony lifecycle, preferences, logging and embedded egui host.

use deckcraft_ui_egui::SlideApp;
use openharmony_ability::OpenHarmonyApp;
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock, mpsc},
    time::SystemTime,
};
use winit::platform::ohos::events::PlatformEvent;

const ICON_PNG: &[u8] = include_bytes!("../../../../branding/deckune-128.png");

struct OhosLogger(crate::host::logging::AppLogger);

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
        let line = crate::host::logging::format_line(
            &crate::host::logging::timestamp(SystemTime::now()),
            record.level(),
            thread.name().unwrap_or("?"),
            record.target(),
            &record.args().to_string(),
        );
        let hilog_msg = line.trim_end_matches('\n').replace('\0', "");
        match record.level() {
            log::Level::Error => ohos_hilog_binding::error(hilog_msg),
            log::Level::Warn => ohos_hilog_binding::warn(hilog_msg),
            log::Level::Info => ohos_hilog_binding::info(hilog_msg),
            log::Level::Debug | log::Level::Trace => ohos_hilog_binding::debug(hilog_msg),
        }
    }

    fn flush(&self) {
        self.0.flush();
    }
}

fn install_logger() -> Option<&'static crate::host::logging::AppLogger> {
    static LOGGER: OnceLock<OhosLogger> = OnceLock::new();
    let spec = std::env::var("RUST_LOG").ok().filter(|s| !s.trim().is_empty());
    let filter = crate::host::logging::Filter::parse(spec.as_deref().unwrap_or(crate::host::logging::DEFAULT_FILTER));
    let max = filter.max();
    let logger = LOGGER.get_or_init(|| OhosLogger(crate::host::logging::AppLogger::new(filter, true)));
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
            let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("deckune: {report}\n"));
        }
    }));
}

pub fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    let logger = install_logger();
    install_panic_hook();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    if let Some(logger) = logger {
        match logger.attach_dir(&directory.join("logs")) {
            Ok(path) => {
                log::info!("Deckune {}, log file {}", env!("CARGO_PKG_VERSION"), path.display())
            }
            Err(error) => log::warn!("no log file: {error}"),
        }
    }
    let grants = Arc::new(crate::host::files::Grants::new(directory.clone()));
    if let Err(error) = grants.restore_async("deckune-grants") {
        log::warn!("Could not start background grant restore; restoring inline: {error}");
        grants.restore();
    }
    let pick_ability = ability.clone();
    let system_cfg = zaoyu_ohos_common::config::read_system_config(&ability);
    let events = winit::platform::ohos::events::subscribe();
    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Deckune")
            .with_app_id("com.richerfu.deckune")
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Deckune",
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
    // DeckCraft's `ui_fonts` (in `SlideApp::new_embedded`) adds the HarmonyOS fonts to its own
    // `FontDb` and UI stack; that is the single CJK path. Register them from a worker now so the
    // creator finds the faces already parsed and the files in the page cache.
    preload_document_fonts();
    zaoyu_ohos_common::gpu::configure_native_options(&mut options);
    eframe::run_native(
        "Deckune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            let initial_brightness = match system_cfg.theme {
                Some(zaoyu_ohos_common::config::SystemTheme::Light) => deckcraft_ui_egui::theme::Brightness::Light,
                _ => deckcraft_ui_egui::theme::Brightness::Dark,
            };
            let services = deckcraft_ui_egui::Services {
                branding: Some(deckcraft_ui_egui::Branding {
                    name: "Deckune",
                    icon_png: ICON_PNG,
                    attribution: "Deckune · 造隅。Based on DeckCraft, copyright the original contributors. MIT OR Apache-2.0; see packaged licenses.",
                }),
                initial_brightness: Some(initial_brightness),
                save_dialog: Some(crate::host::files::save_dialog_service(pick_ability, Arc::clone(&grants), cc.egui_ctx.clone())),
                read: Some(Box::new(|p: &str| std::fs::read(p).map_err(|e| e.to_string()))),
                write: Some(Box::new(|p: &str, b: &[u8]| std::fs::write(p, b).map_err(|e| e.to_string()))),
                ..Default::default()
            };
            let mut app = SlideApp::new_embedded(&cc.egui_ctx, &directory, services)?;
            if (app.ui.language.is_empty() || app.ui.language.eq_ignore_ascii_case("auto"))
                && let Some(lang) = system_cfg.language.as_deref().and_then(deckcraft_ui_egui::i18n::normalize_pref)
            {
                app.ui.language = lang.to_owned();
            }
            let recovery_dir = directory.join("recovery");
            app.session.recovery_dir = Some(recovery_dir.clone());
            let recovered = spawn_recovery(recovery_dir, cc.egui_ctx.clone());
            app.open_backstage(deckcraft_ui_egui::backstage::Page::Home);
            log::info!("Deckune OpenHarmony workbench ready");
            Ok(Box::new(App { app, grants, events, recovered }))
        }),
    )
    .map_err(|error| error.to_string())
}

const OHOS_DOCUMENT_FONTS: [(&str, &str); 3] = [
    ("HarmonyOS Sans SC", "/system/fonts/HarmonyOS_Sans_SC.ttf"),
    ("HarmonyOS Sans TC", "/system/fonts/HarmonyOS_Sans_TC.ttf"),
    ("HarmonyOS Sans", "/system/fonts/HarmonyOS_Sans.ttf"),
];

/// Register the HarmonyOS faces DeckCraft's `uifonts::ohos_fonts` loads, from a worker thread and
/// with the same 40 MiB bound. `FontDb` skips faces it already has, so the creator's own pass then
/// only re-reads cached files and keeps no second copy.
fn preload_document_fonts() {
    let spawned = std::thread::Builder::new().name("deckune-fonts".into()).spawn(|| {
        use std::io::Read as _;
        const LIMIT: u64 = 40 << 20;
        let started = std::time::Instant::now();
        let db = deckcraft_fonts::FontDb::global();
        for (family, path) in OHOS_DOCUMENT_FONTS {
            let Ok(file) = std::fs::File::open(path) else { continue };
            let mut bytes = Vec::new();
            if file.take(LIMIT + 1).read_to_end(&mut bytes).is_err() || bytes.is_empty() || bytes.len() as u64 > LIMIT {
                continue;
            }
            db.add_font(bytes);
            let _ = db.face(family, "Regular");
        }
        log::info!("Preloaded HarmonyOS document fonts in {:?}", started.elapsed());
    });
    if let Err(error) = spawned {
        log::warn!("Could not start background font preload: {error}");
    }
}

type Recovered = Result<Vec<deckcraft_engine::DocState>, String>;

/// Read and parse last session's recovery snapshots on a worker; [`App::logic`] adds them.
fn spawn_recovery(dir: PathBuf, ctx: egui::Context) -> Option<mpsc::Receiver<Recovered>> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new().name("deckune-recovery".into()).spawn(move || {
        let mut scratch = deckcraft_engine::Session::default();
        let result =
            deckcraft_engine::recovery::open(&mut scratch, &dir).map(|_| scratch.documents().to_vec()).map_err(|error| error.to_string());
        if tx.send(result).is_ok() {
            ctx.request_repaint();
        }
    });
    match spawned {
        Ok(_) => Some(rx),
        Err(error) => {
            log::warn!("could not start presentation recovery: {error}");
            None
        }
    }
}

struct App {
    app: SlideApp,
    grants: Arc<crate::host::files::Grants>,
    events: mpsc::Receiver<PlatformEvent>,
    recovered: Option<mpsc::Receiver<Recovered>>,
}

impl App {
    fn poll_recovery(&mut self) {
        let Some(rx) = &self.recovered else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("recovery worker stopped".to_owned()),
        };
        self.recovered = None;
        match result {
            Ok(documents) => {
                let mut count = 0usize;
                for document in documents {
                    if !self.app.session.documents().iter().any(|open| open.uid == document.uid) {
                        self.app.session.add_document(document);
                        count += 1;
                    }
                }
                if count > 0 {
                    self.app.set_status(format!("Recovered {count} unsaved presentation(s) from the last session"));
                }
            }
            Err(error) => log::warn!("could not restore presentations: {error}"),
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_recovery();
        let paths: Vec<String> = zaoyu_ohos_common::grants::drain_want_paths(&self.events, &self.grants)
            .into_iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        if !paths.is_empty() {
            let errors = self.app.open_from_system(&paths);
            for (path, error) in errors {
                log::warn!("Could not open Want file {path}: {error}");
                self.app.set_status(format!("Could not open {path}: {error}"));
            }
        }
        self.app.logic(ctx);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        // A drop grants temporary access. Retain read access for Recent before the
        // editor consumes the files, just as for a file opened via a Want.
        for file in &input.dropped_files {
            if let Some(uri) = winit::platform::ohos::drag_drop::file_uri(file.path())
                && let Err(error) = self.grants.persist(&[uri], false)
            {
                log::warn!("Could not retain read access to dropped presentation: {error}");
            }
        }
        self.app.raw_input_hook(ctx, input);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.ui(ui);
    }

    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        if let Err(error) = self.app.flush_settings() {
            log::warn!("Could not save Deckune settings: {error}");
        }
    }

    fn on_exit(&mut self) {
        self.app.leave();
    }
}
