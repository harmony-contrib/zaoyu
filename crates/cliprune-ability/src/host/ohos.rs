//! OpenHarmony lifecycle host. Desktop entry points and platform modules stay independent.

mod clipboard;
mod files;
mod grant_store;
mod jobs;

use filmcraft_engine::{Session, autosave::AutosaveConfig};
use filmcraft_ui_egui::{FilmcraftApp, HostHooks};
use openharmony_ability::OpenHarmonyApp;
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock, mpsc},
    time::SystemTime,
};
use winit::platform::ohos::{events::PlatformEvent, plugins::files::FilesExt as _};

const ICON_PNG: &[u8] = include_bytes!("../../../../branding/cliprune-128.png");
const SPLASH_PNG: &[u8] = include_bytes!("../../../../entries/cliprune/src/main/resources/base/media/start_window_icon.png");
const SPLASH_BG: egui::Color32 = egui::Color32::from_rgb(0xC5, 0x77, 0x38);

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
    let spec = std::env::var("RUST_LOG").ok().filter(|spec| !spec.trim().is_empty());
    let filter = crate::host::logging::Filter::parse(spec.as_deref().unwrap_or(crate::host::logging::DEFAULT_FILTER));
    let max = filter.max();
    let logger = LOGGER.get_or_init(|| OhosLogger(crate::host::logging::AppLogger::new(filter, true)));
    log::set_logger(logger).ok()?;
    log::set_max_level(max);
    Some(&logger.0)
}

fn hooks(
    ability: &OpenHarmonyApp,
    grants: &Arc<files::Grants>,
    clipboard: &clipboard::MediaClipboard,
    ctx: &egui::Context,
    errors: &mpsc::Sender<String>,
) -> HostHooks {
    let (url_app, url_ctx, url_errors) = (ability.clone(), ctx.clone(), errors.clone());
    let (path_app, path_ctx, path_errors) = (ability.clone(), ctx.clone(), errors.clone());
    let language_app = ability.clone();
    let theme_app = ability.clone();
    HostHooks {
        branding: Some(filmcraft_ui_egui::Branding {
            name: "Cliprune",
            icon_png: ICON_PNG,
            attribution: "Cliprune is an independent HarmonyOS adaptation of FilmCraft. MIT OR Apache-2.0. Copyright 2026 ArtCraft Team and the FilmCraft contributors. Upstream contributor and model credits are retained.",
        }),
        run_dialog: Some(files::dialog_runner(ability.clone(), Arc::clone(grants), ctx.clone(), errors.clone())),
        open_url: Some(Box::new(move |url| {
            let errors = url_errors.clone();
            let ctx = url_ctx.clone();
            zaoyu_ohos_common::url::open_url_reporting(&url_app, url, move |error| {
                let _ = errors.send(format!("Open URL failed: {error}"));
                ctx.request_repaint();
            })
        })),
        open_path: Some(Box::new(move |path, reveal| {
            let app = path_app.clone();
            let path = path.to_owned();
            jobs::spawn(
                "open-path",
                async move {
                    if reveal {
                        let path = std::path::Path::new(&path);
                        let directory = if path.is_dir() { path } else { path.parent().ok_or("The file has no containing directory")? };
                        app.reveal_in_dir(directory.to_string_lossy().into_owned()).await
                    } else {
                        let uri =
                            winit::platform::ohos::drag_drop::file_uri(std::path::Path::new(&path)).ok_or("Cannot resolve file URI")?;
                        app.open_file(uri).await
                    }
                    .map_err(|error| error.to_string())
                },
                path_ctx.clone(),
                path_errors.clone(),
            );
            Ok(())
        })),
        clipboard_media: Some(clipboard.hook()),
        cursor_screen_position: Some(Box::new(|| {
            let (x, y) = winit::platform::ohos::drag_drop::last_position()?;
            let valid = |value: f64| value.is_finite() && value >= f64::from(i32::MIN) && value <= f64::from(i32::MAX);
            if valid(x) && valid(y) { Some((x as i32, y as i32)) } else { None }
        })),
        system_languages: Some(Box::new(move || zaoyu_ohos_common::config::system_languages(&language_app))),
        system_theme: Some(Box::new(move |_| zaoyu_ohos_common::config::system_egui_theme(&theme_app))),
        ..Default::default()
    }
}

fn local_offset(unix_seconds: i64) -> i32 {
    chrono::DateTime::from_timestamp(unix_seconds, 0).map_or(0, |time| time.with_timezone(&chrono::Local).offset().local_minus_utc())
}

/// Whether `path` is a folder this process can actually create files in.
fn writable_dir(path: &str) -> bool {
    static PROBE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let path = std::path::Path::new(path.trim());
    if !path.is_dir() {
        return false;
    }
    let seq = PROBE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let probe = path.join(format!(".cliprune-write-test-{}-{seq}", std::process::id()));
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

pub fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    let logger = install_logger();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let logs = directory.join(crate::host::logging::LOG_DIR);
    if let Some(logger) = logger {
        match logger.attach_dir(&logs) {
            Ok(path) => {
                log::info!("Cliprune {}, log file {}", env!("CARGO_PKG_VERSION"), path.display())
            }
            Err(error) => log::warn!("No log file: {error}"),
        }
    }
    filmcraft_ui_egui::crash::install(Some(logs));
    craft_font_catalog_cliprune::Catalog::global().set_app_dirs(vec![PathBuf::from("/system/fonts")]);
    craft_font_catalog_cliprune::Catalog::global().scan_in_background();
    // Share the error channel and repaint slot with background startup workers so neither font
    // scanning nor saved URI grant reactivation blocks before `eframe::run_native`.
    let (error_tx, errors) = mpsc::channel();
    let repaint_slot: Arc<std::sync::Mutex<Option<egui::Context>>> = Arc::new(std::sync::Mutex::new(None));
    let grants = Arc::new(files::Grants::new(directory.clone()));
    {
        let grants = Arc::clone(&grants);
        let bg_error_tx = error_tx.clone();
        let repaint_slot = Arc::clone(&repaint_slot);
        let spawned = std::thread::Builder::new().name("cliprune-grants".into()).spawn(move || {
            if let Err(error) = grants.restore() {
                log::warn!("Could not restore saved file grants: {error}");
                let _ = bg_error_tx.send(error);
            }
            if let Some(ctx) = repaint_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() {
                ctx.request_repaint();
            }
        });
        if let Err(error) = spawned {
            let message = format!("Could not start saved file grant restore: {error}");
            log::warn!("{message}");
            let _ = error_tx.send(message);
        }
    }
    // FilmCraft's text engine also needs these families for titles and captions.
    {
        let repaint_slot = Arc::clone(&repaint_slot);
        if let Err(error) = std::thread::Builder::new().name("cliprune-fonts".into()).spawn(move || {
            filmcraft_text::fonts::add_source(&filmcraft_text::fonts::DirectorySource { dirs: vec![PathBuf::from("/system/fonts")] });
            if let Some(ctx) = repaint_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() {
                ctx.request_repaint();
            }
        }) {
            log::warn!("Could not start Cliprune system font registration: {error}");
        }
    }
    // Subscribe before creating the surface so the launch Want is retained.
    let events = winit::platform::ohos::events::subscribe();
    // Align the Frame 1 splash motif with HarmonyOS's launch window and `EditorHostSurface`.
    zaoyu_ohos_common::splash::track_window(&ability);
    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Cliprune")
            .with_app_id("com.richerfu.cliprune")
            .with_min_inner_size([900.0, 560.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Cliprune",
    );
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
    zaoyu_ohos_common::fonts::preload_cjk_fonts();
    zaoyu_ohos_common::gpu::configure_native_options(&mut options);
    eframe::run_native(
        "Cliprune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            *repaint_slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cc.egui_ctx.clone());
            // Present the launch-matched splash as Frame 1 and run session creation, demo project
            // load, UI framework install and `set_wgpu` on Frame 2 so cold launch never hits
            // HarmonyOS `APP_START_SLOW`.
            let render_state = cc.wgpu_render_state.clone();
            let create = move |ctx: &egui::Context| -> Result<OhosApp, String> {
                filmcraft_ui_egui::framework::install(ctx, "com.richerfu.cliprune")
                    .map_err(|error| format!("Could not install the Cliprune UI: {error}"))?;
                zaoyu_ohos_common::fonts::install_cjk_fonts_async(ctx.clone());
                filmcraft_ui_egui::install_ime_reset_callbacks(ctx);
                let mut session = Session::default();
                let mut config = AutosaveConfig::new(&directory);
                config.local_offset = local_offset;
                let persistence_error =
                    session.start_autosave(config).err().map(|error| format!("Auto-save and recovery unavailable: {error}"));
                if session.prefs.general.at_startup == "openMostRecent" {
                    if let Some(path) =
                        session.prefs.general.recent_projects.iter().find(|path| std::path::Path::new(path).is_file()).cloned()
                        && let Err(error) = session.execute("file.open", serde_json::json!({"path": path}))
                    {
                        log::warn!("Cannot reopen recent project: {error}");
                    }
                } else if session.prefs.general.at_startup != "emptyProject"
                    && let Err(error) = session.execute("file.openDemoProject", serde_json::json!({}))
                {
                    log::warn!("Cannot open demo project: {error}");
                }
                let mut app = FilmcraftApp::new(session);
                // FilmCraft defaults the export folder to the OS home, which is not writable in the
                // HarmonyOS sandbox (and often does not exist): exports then fail silently. Use a
                // writable folder inside the app's data directory unless the saved one works.
                let exports = directory.join("exports");
                let _ = std::fs::create_dir_all(&exports);
                if !writable_dir(&app.ui.export.location) {
                    app.ui.export.location = exports.to_string_lossy().into_owned();
                }
                // Quick Export keeps a full file path; a stale one from the unwritable home must go too.
                let quick = app.ui.export.quick_path.trim().to_owned();
                let quick_dir = if quick.ends_with(['/', '\\']) {
                    quick.clone()
                } else {
                    std::path::Path::new(&quick).parent().map(|parent| parent.to_string_lossy().into_owned()).unwrap_or_default()
                };
                if quick.is_empty() || !writable_dir(&quick_dir) {
                    app.ui.export.quick_path = format!("{}/", exports.to_string_lossy());
                }
                log::info!("Cliprune export folder: {}", app.ui.export.location);
                let clipboard = clipboard::MediaClipboard::new(ability.clone(), Arc::clone(&grants), ctx.clone(), error_tx.clone());
                clipboard.probe();
                app.hooks = hooks(&ability, &grants, &clipboard, ctx, &error_tx);
                if let Some(error) = persistence_error {
                    app.ui.status = error;
                }
                if let Some(state) = render_state
                    && std::env::var_os("FILMCRAFT_CPU_COMPOSITE").is_none()
                {
                    app.set_wgpu(state);
                }
                log::info!("Cliprune OpenHarmony editor ready");
                Ok(OhosApp {
                    app,
                    grants,
                    clipboard,
                    events,
                    errors,
                    error_tx,
                    failure: None,
                    reported_jobs: Default::default(),
                    pending_paste: None,
                    saw_copy_input: false,
                    last_paste_insert: false,
                })
            };
            Ok(Box::new(StartupApp { create: Some(Box::new(create)), app: None, splash_painted: false, init_error: None }))
        }),
    )
    .map_err(|error| error.to_string())
}

type CreateApp = Box<dyn FnOnce(&egui::Context) -> Result<OhosApp, String>>;

struct StartupApp {
    create: Option<CreateApp>,
    app: Option<OhosApp>,
    splash_painted: bool,
    init_error: Option<String>,
}

impl eframe::App for StartupApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if let Some(app) = &mut self.app {
            app.raw_input_hook(ctx, input);
        }
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.app.is_none()
            && self.splash_painted
            && let Some(create) = self.create.take()
        {
            match create(ctx) {
                Ok(app) => {
                    self.app = Some(app);
                    ctx.request_repaint();
                }
                Err(error) => {
                    log::error!("{error}");
                    self.init_error = Some(error);
                }
            }
        }
        if let Some(app) = &mut self.app {
            app.logic(ctx, frame);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if let Some(app) = &mut self.app {
            app.ui(ui, frame);
        } else {
            zaoyu_ohos_common::splash::paint_startup_splash(ui, SPLASH_PNG, "cliprune", SPLASH_BG, self.init_error.as_deref());
            if !self.splash_painted {
                self.splash_painted = true;
                ui.ctx().request_repaint();
            }
        }
    }

    fn on_exit(&mut self) {
        if let Some(app) = &mut self.app {
            app.on_exit();
        }
    }
}

struct OhosApp {
    app: FilmcraftApp,
    grants: Arc<files::Grants>,
    clipboard: clipboard::MediaClipboard,
    events: mpsc::Receiver<PlatformEvent>,
    errors: mpsc::Receiver<String>,
    error_tx: mpsc::Sender<String>,
    failure: Option<String>,
    reported_jobs: std::collections::VecDeque<u64>,
    pending_paste: Option<(bool, filmcraft_ui_egui::dock::PanelKind)>,
    saw_copy_input: bool,
    last_paste_insert: bool,
}

impl OhosApp {
    fn guarded(&mut self, action: impl FnOnce(&mut Self)) {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| action(self))).is_err() {
            let error =
                "An OpenHarmony operation stopped unexpectedly. Your session is still open; save your work and see Logs for details."
                    .to_owned();
            self.app.ui.status = error.clone();
            self.failure = Some(error);
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        for error in self.errors.try_iter().take(64) {
            self.app.ui.status = error;
        }
        for event in self.events.try_iter().take(64) {
            if let PlatformEvent::Want { uri, .. } = event
                && !uri.is_empty()
            {
                match self.grants.resolve_want(&uri) {
                    Ok(path) => {
                        let command = if path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("fcproj")) {
                            "file.open"
                        } else {
                            "file.import"
                        };
                        let path = path.to_string_lossy();
                        let params =
                            if command == "file.open" { serde_json::json!({"path": path}) } else { serde_json::json!({"paths": [path]}) };
                        // The normal UI command asks about unsaved work before replacing a project.
                        if let Err(error) = filmcraft_ui_egui::menus::invoke(&mut self.app, ctx, command, params) {
                            let _ = self.error_tx.send(error);
                        }
                    }
                    Err(error) => self.app.ui.status = error,
                }
            }
        }
        self.report_jobs();
        // Seamless paste replay contract: FilmCraft calls `clipboard_media` only from
        // `edit.paste`/`edit.pasteInsert` (Timeline/Project) and from Copy's
        // `remember_stale_clipboard_media`. Copy calls are suppressed in `after_pass`, so any
        // arrived read belongs to `pending_paste` and is replayed via `menus::invoke` with the
        // fetched media (or `None`, so internal clips still paste) held in `replay`.
        if let Some(media) = self.clipboard.take_arrived() {
            if let Some((insert, focused)) = self.pending_paste.take()
                && matches!(self.app.ui.focused, filmcraft_ui_egui::dock::PanelKind::Timeline | filmcraft_ui_egui::dock::PanelKind::Project)
                && self.app.ui.focused == focused
            {
                let command = if insert { "edit.pasteInsert" } else { "edit.paste" };
                self.clipboard.begin_replay(media);
                let result = filmcraft_ui_egui::menus::invoke(&mut self.app, ctx, command, serde_json::json!({}));
                self.clipboard.end_replay();
                if let Err(error) = result {
                    self.app.ui.status = error;
                }
            }
        } else if self.pending_paste.is_some() && !self.clipboard.is_reading() {
            self.pending_paste = None;
        }
    }

    fn after_pass(&mut self, ctx: &egui::Context, rev_before: u64) {
        if !self.clipboard.take_called() {
            return;
        }
        let was_copy =
            self.saw_copy_input || ctx.output(|output| output.commands.iter().any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(_))));
        if was_copy {
            // Never read the pasteboard (or trigger a READ_PASTEBOARD prompt) on Copy/Cut.
            self.clipboard.invalidate();
            return;
        }
        let focused = self.app.ui.focused;
        if matches!(focused, filmcraft_ui_egui::dock::PanelKind::Timeline | filmcraft_ui_egui::dock::PanelKind::Project)
            && self.app.session.revision == rev_before
        {
            self.pending_paste = Some((self.last_paste_insert, focused));
            self.clipboard.request();
        }
    }

    /// FilmCraft keeps a finished job's error in `job.result` but only shows it for preview
    /// renders, so a failed export looks like nothing happened. Surface it once per job.
    fn report_jobs(&mut self) {
        use std::sync::atomic::Ordering;
        const MAX_REPORTED_JOBS: usize = 256;
        for job in &self.app.session.jobs {
            if !job.progress.finished.load(Ordering::Relaxed) {
                continue;
            }
            let result = job.result.lock().unwrap_or_else(|error| error.into_inner()).clone();
            let Some(result) = result else { continue };
            if self.reported_jobs.contains(&job.id) {
                continue;
            }
            if self.reported_jobs.len() >= MAX_REPORTED_JOBS {
                self.reported_jobs.pop_front();
            }
            self.reported_jobs.push_back(job.id);
            match result {
                Ok(report) => {
                    if job.label.starts_with("Export") || job.label.starts_with("Quick Export") {
                        log::info!("{} wrote {} ({} bytes)", job.label, report.path, report.bytes);
                    }
                }
                Err(error) => {
                    log::error!("{} failed: {error}", job.label);
                    self.app.ui.status = format!("{} failed: {error}", job.label);
                }
            }
        }
    }
}

impl eframe::App for OhosApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.guarded(|host| {
            host.clipboard.end_replay();
            host.saw_copy_input = false;
            let mut hold_paste = false;
            let media_focused =
                matches!(host.app.ui.focused, filmcraft_ui_egui::dock::PanelKind::Timeline | filmcraft_ui_egui::dock::PanelKind::Project);
            let should_hold = !ctx.text_edit_focused()
                && media_focused
                && host.clipboard.has_media_hint()
                && !host.app.session.state.clipboard.is_empty();
            let shift_held = ctx.input(|state| state.modifiers.shift);
            for event in &input.events {
                match event {
                    egui::Event::WindowFocused(true) => host.clipboard.probe(),
                    egui::Event::Copy | egui::Event::Cut => {
                        host.saw_copy_input = true;
                        host.clipboard.invalidate();
                    }
                    egui::Event::Paste(_) => {
                        host.last_paste_insert = shift_held;
                        if should_hold {
                            hold_paste = true;
                        }
                    }
                    egui::Event::Key { key: egui::Key::V, pressed: true, modifiers, .. } if modifiers.command => {
                        host.last_paste_insert = modifiers.shift || shift_held;
                        if should_hold {
                            hold_paste = true;
                        }
                    }
                    _ => {}
                }
            }
            if hold_paste {
                input.events.retain(|event| {
                    !matches!(event, egui::Event::Paste(_))
                        && !matches!(event, egui::Event::Key { key: egui::Key::V, modifiers, .. } if modifiers.command)
                });
                host.pending_paste = Some((host.last_paste_insert, host.app.ui.focused));
                host.clipboard.request();
            }
            host.app.raw_input_hook(ctx, input);
        });
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.guarded(|host| {
            host.poll(ctx);
            let rev_before = host.app.session.revision;
            host.app.logic(ctx, frame);
            host.after_pass(ctx, rev_before);
        });
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.guarded(|host| {
            let ctx = ui.ctx().clone();
            host.poll(&ctx);
            let rev_before = host.app.session.revision;
            host.app.ui(ui, frame);
            host.after_pass(&ctx, rev_before);
            host.saw_copy_input = false;
        });
        if let Some(error) = self.failure.clone() {
            egui::Window::new("Cliprune error").collapsible(false).show(ui.ctx(), |ui| {
                ui.label(error);
                if ui.button("Continue").clicked() {
                    self.failure = None;
                }
            });
        }
    }

    fn on_exit(&mut self) {
        self.guarded(|host| host.app.on_exit());
    }
}
