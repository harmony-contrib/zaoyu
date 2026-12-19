//! Ability lifecycle, sandbox storage and platform services, following PhotoCraft and PdfCraft.

use super::{files, preferences};

use designcraft_engine::Session;
use designcraft_ui_egui::{DesignApp, Services};
use openharmony_ability::OpenHarmonyApp;
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock, mpsc},
    time::SystemTime,
};
use winit::platform::ohos::{events::PlatformEvent, task};

const ICON_PNG: &[u8] = include_bytes!("../../../../../branding/layrune-128.png");
const SPLASH_PNG: &[u8] = include_bytes!("../../../../../entries/layrune/src/main/resources/base/media/start_window_icon.png");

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

struct Paste {
    command: String,
    params: serde_json::Value,
    document: Option<u64>,
    focus: Option<egui::Id>,
    text: Result<Option<String>, String>,
}

struct App {
    app: DesignApp,
    grants: Arc<files::Grants>,
    events: mpsc::Receiver<PlatformEvent>,
    pastes: mpsc::Receiver<Paste>,
    preferences: preferences::Preferences,
}

impl eframe::App for App {
    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        if let Err(error) = self.preferences.save(&self.app) {
            log::error!("Could not save preferences: {error}");
        }
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let paths = self
            .events
            .try_iter()
            .filter_map(|event| match event {
                PlatformEvent::Want { uri, .. } if !uri.is_empty() => {
                    self.grants.resolve_want(&uri).map(|p| p.to_string_lossy().into_owned())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        self.app.open_documents_later(paths);
        for paste in self.pastes.try_iter() {
            if paste.document != self.app.session.active().map(|d| d.uid) || paste.focus != ctx.memory(|memory| memory.focused()) {
                continue;
            }
            match paste.text {
                Ok(text) => {
                    let mut params = paste.params;
                    if let (Some(text), Some(object)) = (text, params.as_object_mut()) {
                        object.insert("text".into(), text.into());
                    }
                    let hook = self.app.services.ohos_paste.take();
                    if let Err(error) = self.app.run(&paste.command, params) {
                        self.app.status(error);
                    }
                    self.app.services.ohos_paste = hook;
                }
                Err(error) => self.app.status(error),
            }
        }
        self.app.logic(ctx);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, input);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui);
        self.app.show_file_dialogs(Some(&*frame));
    }

    fn on_exit(&mut self) {
        if let Err(error) = self.app.finish_confirmed_quit() {
            log::error!("Could not finish quit: {error}");
        }
        if !self.app.session.documents().is_empty()
            && let Err(error) = self.app.run("file.recovery.save", serde_json::json!({}))
        {
            log::error!("Could not preserve documents on exit: {error}");
        }
        if let Err(error) = self.preferences.save(&self.app) {
            log::error!("Could not save preferences: {error}");
        }
    }
}

/// Total bytes of system font files copied into the document font database.
const SYSTEM_FONT_BUDGET: usize = 64 << 20;
/// Largest single system font file considered (bigger files are skipped, not truncated).
const SYSTEM_FONT_MAX_FILE: u64 = 24 << 20;
/// Most system font files copied into the document font database.
const SYSTEM_FONT_MAX_FILES: usize = 96;
const HARMONYOS_SANS: &str = "/system/fonts/HarmonyOS_Sans.ttf";

/// The document font database predates craft-font-catalog; populate it from the shared catalogue
/// on a worker thread, leaving the engine and desktop discovery unchanged. The window opens
/// immediately; the returned receiver yields once the fonts are in, and `repaint` wakes the UI.
///
/// The copy is bounded ([`SYSTEM_FONT_BUDGET`], [`SYSTEM_FONT_MAX_FILE`], [`SYSTEM_FONT_MAX_FILES`])
/// with HarmonyOS families first, so the scan neither stalls startup nor spikes RSS.
fn load_fonts(repaint: Arc<OnceLock<egui::Context>>) -> Result<mpsc::Receiver<()>, String> {
    let catalog = craft_font_catalog_layrune::Catalog::global();
    catalog.set_app_dirs(vec![PathBuf::from("/system/fonts")]);
    catalog.scan_in_background();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("layrune-ohos-fonts".into())
        .spawn(move || {
            let started = std::time::Instant::now();
            let db = designcraft_fonts::FontDb::global();
            let mut seen = std::collections::HashSet::new();
            let mut total = 0usize;
            // HarmonyOS CJK faces come from the shared process cache (already read for the UI).
            for font in zaoyu_ohos_common::fonts::load_priority_cjk_bytes() {
                if let Some(&(_, path)) = zaoyu_ohos_common::fonts::PRIORITY_CJK_FONTS.iter().find(|(name, _)| *name == font.name) {
                    seen.insert(PathBuf::from(path));
                }
                total = total.saturating_add(font.bytes.len());
                db.add_font(font.bytes.to_vec());
            }
            let latin = PathBuf::from(HARMONYOS_SANS);
            if !seen.contains(&latin)
                && std::fs::metadata(&latin).is_ok_and(|m| m.len() <= SYSTEM_FONT_MAX_FILE)
                && let Ok(bytes) = std::fs::read(&latin)
                && total.saturating_add(bytes.len()) <= SYSTEM_FONT_BUDGET
            {
                total = total.saturating_add(bytes.len());
                db.add_font(bytes);
                seen.insert(latin);
            }
            let faces = catalog.faces();
            let mut ordered: Vec<_> = faces.iter().filter(|face| face.path.is_some()).collect();
            // HarmonyOS families first, then smaller files, so the budget covers the most families.
            ordered.sort_by_key(|face| {
                let harmony =
                    face.path.as_deref().and_then(|p| p.file_name()).is_some_and(|n| n.to_string_lossy().starts_with("HarmonyOS"));
                (!harmony, face.file_bytes.unwrap_or(u64::MAX))
            });
            for face in ordered {
                if seen.len() >= SYSTEM_FONT_MAX_FILES || total >= SYSTEM_FONT_BUDGET {
                    break;
                }
                let Some(path) = &face.path else { continue };
                let Some(size) = face.file_bytes.or_else(|| std::fs::metadata(path).ok().map(|m| m.len())) else { continue };
                let fits = usize::try_from(size).is_ok_and(|size| total.saturating_add(size) <= SYSTEM_FONT_BUDGET);
                if size > SYSTEM_FONT_MAX_FILE || !fits || !seen.insert(path.clone()) {
                    continue;
                }
                let Ok(data) = catalog.load(face) else { continue };
                if total.saturating_add(data.bytes.len()) > SYSTEM_FONT_BUDGET {
                    continue;
                }
                total = total.saturating_add(data.bytes.len());
                db.add_font(data.bytes.to_vec());
            }
            log::info!("Loaded {} system font file(s), {} MiB, in {:?}", seen.len(), total >> 20, started.elapsed());
            if tx.send(()).is_ok()
                && let Some(ctx) = repaint.get()
            {
                ctx.request_repaint();
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(rx)
}

pub fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    let logger = install_logger();
    std::panic::set_hook(Box::new(|info| log::error!("internal error: {info}\n{}", std::backtrace::Backtrace::capture())));
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    if let Some(logger) = logger {
        match logger.attach_dir(&directory.join("logs")) {
            Ok(path) => log::info!("Layrune {}, log file {}", env!("CARGO_PKG_VERSION"), path.display()),
            Err(error) => log::warn!("No log file: {error}"),
        }
    }
    zaoyu_ohos_common::fonts::preload_cjk_fonts();
    let repaint: Arc<OnceLock<egui::Context>> = Arc::new(OnceLock::new());
    let fonts = load_fonts(Arc::clone(&repaint))?;
    let grants = Arc::new(files::Grants::new(directory.clone()));
    let startup_grants = grants.clone();
    let grants_repaint = Arc::clone(&repaint);
    let (ready_tx, ready) = mpsc::channel();
    std::thread::Builder::new()
        .name("layrune-grants".into())
        .spawn(move || {
            startup_grants.restore();
            if ready_tx.send(()).is_ok()
                && let Some(ctx) = grants_repaint.get()
            {
                ctx.request_repaint();
            }
        })
        .map_err(|e| e.to_string())?;
    let events = winit::platform::ohos::events::subscribe();
    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Layrune")
            .with_app_id("com.richerfu.layrune")
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Layrune",
    );
    // Lets the startup splash align its motif with the HarmonyOS launch window.
    zaoyu_ohos_common::splash::track_window(&ability);
    let mut options = eframe::NativeOptions {
        openharmony_app: Some(ability.clone()),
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
        "Layrune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            let _ = repaint.set(cc.egui_ctx.clone());
            let ctx = cc.egui_ctx.clone();
            let (paste_tx, pastes) = mpsc::channel();
            let clipboard_app = ability.clone();
            let clipboard_ctx = ctx.clone();
            let clipboard_commands = task::CommandQueue::default();
            let writable = grants.clone();
            let can_save = grants.clone();
            let services = Services {
                branding: Some(designcraft_ui_egui::Branding {
                    name: "Layrune",
                    icon_png: ICON_PNG,
                    attribution: "Layrune · 造隅。Based on DesignCraft, copyright the original contributors. MIT OR Apache-2.0; see packaged licenses.",
                }),
                read: Some(Box::new(|path| files::read_bounded(std::path::Path::new(path), 512 << 20))),
                write: Some(Box::new(move |path, bytes| {
                    let path = std::path::Path::new(path);
                    if !writable.can_save(path) {
                        return Err("Authorize the containing folder with Save As before saving this file".into());
                    }
                    designcraft_engine::atomic::write_atomic(path, bytes).map_err(|e| e.to_string())
                })),
                ohos_dialog: Some(files::dialog_service(ability, grants.clone(), ctx.clone())),
                ohos_can_save: Some(Box::new(move |path| can_save.can_save(path))),
                ohos_paste: Some(Box::new(move |command, params, document| {
                    let (app, ctx, tx) = (clipboard_app.clone(), clipboard_ctx.clone(), paste_tx.clone());
                    let focus = ctx.memory(|memory| memory.focused());
                    clipboard_commands.push(async move {
                        let text = zaoyu_ohos_common::clipboard::read_text_async(&app).await;
                        let _ = tx.send(Paste { command, params, document, focus, text });
                        ctx.request_repaint();
                    });
                })),
                ..Default::default()
            };
            let mut session = Session::new();
            session.recovery_dir = Some(designcraft_engine::recovery::run_dir(&directory.join("Recovery")).map_err(std::io::Error::other)?);
            let mut app = DesignApp::new(session, services);
            app.install_framework(&cc.egui_ctx);
            zaoyu_ohos_common::fonts::install_cjk_fonts_async(cc.egui_ctx.clone());
            let preferences = preferences::Preferences::load(&directory, &mut app);
            #[cfg(feature = "ohos-control")]
            {
                let receiver = crate::host::control_server::start(7878, ctx);
                if matches!(receiver.try_recv(), Err(mpsc::TryRecvError::Disconnected)) {
                    return Err(std::io::Error::other("Could not start the OHOS control server on port 7878").into());
                }
                app = app.with_control(receiver);
                designcraft_engine::atomic::write_atomic(&directory.join("control.json"), br#"{"port":7878}"#).map_err(std::io::Error::other)?;
            }
            Ok(Box::new(StartupApp {
                ready,
                fonts: Some(fonts),
                app: Some(App { app, grants, events, pastes, preferences }),
                restored: false,
                recovered: false,
            }))
        }),
    )
    .map_err(|e| e.to_string())
}

/// Restore grants before opening recovery/recent documents without blocking the first frame.
///
/// Only the (short) grant restore keeps the splash up. Recovered documents open once the system
/// fonts are in the document font database too, so their text lays out with the right faces; the
/// editor is interactive meanwhile.
struct StartupApp {
    ready: mpsc::Receiver<()>,
    fonts: Option<mpsc::Receiver<()>>,
    app: Option<App>,
    restored: bool,
    recovered: bool,
}

impl StartupApp {
    /// Whether the background system font load finished (or stopped). Never blocks.
    fn fonts_ready(&mut self) -> bool {
        let Some(fonts) = &self.fonts else { return true };
        match fonts.try_recv() {
            Ok(()) => {}
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                log::error!("System font loading stopped; bundled document fonts remain available");
            }
        }
        self.fonts = None;
        true
    }
}

impl eframe::App for StartupApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if let Some(app) = &mut self.app {
            app.save(storage);
        }
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if !self.restored {
            match self.ready.try_recv() {
                Ok(()) => self.restored = true,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.restored = true;
                    if let Some(app) = &mut self.app {
                        app.app.status("File grant restoration stopped; select files again");
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    return;
                }
            }
        }
        if !self.recovered && self.fonts_ready() {
            self.recovered = true;
            if let Some(app) = &mut self.app
                && let Err(error) = app.app.run("file.recovery.open", serde_json::json!({}))
            {
                app.app.status(error);
            }
        }
        if let Some(app) = &mut self.app {
            app.logic(ctx, frame);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.restored {
            if let Some(app) = &mut self.app {
                app.ui(ui, frame);
            }
        } else {
            zaoyu_ohos_common::splash::paint_startup_splash(ui, SPLASH_PNG, "layrune", egui::Color32::from_rgb(0x62, 0x70, 0x8C), None);
        }
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if self.restored
            && let Some(app) = &mut self.app
        {
            app.raw_input_hook(ctx, input);
        }
    }

    fn on_exit(&mut self) {
        if let Some(app) = &mut self.app {
            app.on_exit();
        }
    }
}
