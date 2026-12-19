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

fn hooks(ability: &OpenHarmonyApp, grants: &Arc<files::Grants>, ctx: &egui::Context, errors: &mpsc::Sender<String>) -> HostHooks {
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
        clipboard_media: Some(clipboard::service(ability.clone(), Arc::clone(grants), ctx.clone(), errors.clone())),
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
    // FilmCraft's text engine also needs these families for titles and captions.
    filmcraft_text::fonts::add_source(&filmcraft_text::fonts::DirectorySource { dirs: vec![PathBuf::from("/system/fonts")] });
    let grants = Arc::new(files::Grants::new(directory.clone()));
    let startup_error = grants.restore().err();
    // Subscribe before creating the surface so the launch Want is retained.
    let events = winit::platform::ohos::events::subscribe();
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
    zaoyu_ohos_common::gpu::configure_native_options(&mut options);
    eframe::run_native(
        "Cliprune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            filmcraft_ui_egui::framework::install(&cc.egui_ctx, "com.richerfu.cliprune")
                .map_err(|error| format!("Could not install the Cliprune UI: {error}"))?;
            zaoyu_ohos_common::fonts::install_cjk_fallback(&cc.egui_ctx);
            filmcraft_ui_egui::install_ime_reset_callbacks(&cc.egui_ctx);
            let mut session = Session::default();
            let mut config = AutosaveConfig::new(&directory);
            config.local_offset = local_offset;
            let persistence_error =
                session.start_autosave(config).err().map(|error| format!("Auto-save and recovery unavailable: {error}"));
            if session.prefs.general.at_startup == "openMostRecent" {
                if let Some(path) = session.prefs.general.recent_projects.iter().find(|path| std::path::Path::new(path).is_file()).cloned()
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
            let (error_tx, errors) = mpsc::channel();
            app.hooks = hooks(&ability, &grants, &cc.egui_ctx, &error_tx);
            if let Some(error) = persistence_error.or(startup_error) {
                app.ui.status = error;
            }
            if let Some(state) = cc.wgpu_render_state.clone()
                && std::env::var_os("FILMCRAFT_CPU_COMPOSITE").is_none()
            {
                app.set_wgpu(state);
            }
            log::info!("Cliprune OpenHarmony editor ready");
            Ok(Box::new(OhosApp { app, grants, events, errors, error_tx, failure: None, reported_jobs: Default::default() }))
        }),
    )
    .map_err(|error| error.to_string())
}

struct OhosApp {
    app: FilmcraftApp,
    grants: Arc<files::Grants>,
    events: mpsc::Receiver<PlatformEvent>,
    errors: mpsc::Receiver<String>,
    error_tx: mpsc::Sender<String>,
    failure: Option<String>,
    reported_jobs: std::collections::VecDeque<u64>,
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
        self.guarded(|host| host.app.raw_input_hook(ctx, input));
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.guarded(|host| {
            host.poll(ctx);
            host.app.logic(ctx, frame);
        });
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.guarded(|host| {
            host.poll(ui.ctx());
            host.app.ui(ui, frame);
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
