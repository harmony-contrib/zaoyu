//! HarmonyOS lifecycle and persistence for the pinned TextureCraft editor.
#![forbid(unsafe_code)]

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, OnceLock, mpsc},
    time::Duration,
};
use texturecraft_ui_egui::{FileDialogKind, Services};
use winit::platform::ohos::events::PlatformEvent;
use zaoyu_ohos_common::grants::{DialogMode, DialogSpec, Grants, spawn_file_dialog};

const ICON_PNG: &[u8] = include_bytes!("../../../branding/texune-128.png");
const SPLASH_PNG: &[u8] = include_bytes!("../../../entries/texune/src/main/resources/base/media/start_window_icon.png");
const SPLASH_BG: egui::Color32 = egui::Color32::from_rgb(0x7C, 0x62, 0x4D);

struct StorageSnapshot(HashMap<String, String>);

impl StorageSnapshot {
    fn capture(storage: Option<&dyn eframe::Storage>, keys: &[&str]) -> Option<Self> {
        let storage = storage?;
        let mut values = HashMap::new();
        for &key in keys {
            if let Some(value) = storage.get_string(key) {
                values.insert(key.to_owned(), value);
            }
        }
        Some(Self(values))
    }
}

impl eframe::Storage for StorageSnapshot {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, _key: &str, _value: String) {}

    fn remove_string(&mut self, _key: &str) {}

    fn flush(&mut self) {}
}

pub(super) fn start(ability: openharmony_ability::OpenHarmonyApp) -> Result<(), String> {
    install_logger();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|error| format!("Cannot create Texune data directory: {error}"))?;

    // Immediate preference writes must survive a force-stop before eframe's next save.
    let _ = texturecraft_ui_egui::ui_state_store::FILE.set(directory.join("ui.json"));

    let grants = Arc::new(Grants::new(directory.clone()));
    if let Err(error) = grants.restore_async("texune-grants") {
        log::warn!("Could not start background grant restore; restoring inline: {error}");
        grants.restore();
    }
    let system_cfg = zaoyu_ohos_common::config::read_system_config(&ability);
    let dialog_ability = ability.clone();
    let url_ability = ability.clone();
    let events = winit::platform::ohos::events::subscribe();

    // Upstream `theme::install` (run inside `TextureCraftApp::new`) already appends the HarmonyOS
    // CJK fonts from its own process cache; warm that cache now so Frame 2 does not read
    // `/system/fonts` on the ArkTS UI thread, and skip the duplicate zaoyu-ohos-common copy.
    if let Err(error) = std::thread::Builder::new().name("texune-fonts".into()).spawn(|| {
        let _ = texturecraft_ui_egui::theme::font_definitions();
    }) {
        log::warn!("Could not start background font preload: {error}");
    }

    // The baked sample project takes seconds of CPU: open the window on the cheap closed
    // placeholder and switch to the sample when the worker delivers it.
    let session = texturecraft_engine::Session::closed().map_err(|error| format!("Cannot create Texune initial session: {error}"))?;
    let repaint: Arc<OnceLock<egui::Context>> = Arc::new(OnceLock::new());
    let sample = spawn_sample_session(Arc::clone(&repaint));

    // Align the Frame 1 splash motif with HarmonyOS's launch window and `EditorHostSurface`.
    zaoyu_ohos_common::splash::track_window(&ability);
    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Texune")
            .with_app_id("com.richerfu.texune")
            .with_min_inner_size([960.0, 600.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Texune",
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
        "Texune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            let _ = repaint.set(cc.egui_ctx.clone());
            // `TextureCraftApp::new` compiles the viewport shaders/pipelines (~1.1 s on Maleoon
            // 916). Present the launch-matched splash as Frame 1 and finish initialization on
            // Frame 2 so cold launch never hits HarmonyOS `APP_START_SLOW`.
            let storage = StorageSnapshot::capture(cc.storage, &["ui.json", "ui", "export_presets"]);
            let render_state = cc.wgpu_render_state.clone();
            let dialog_grants = Arc::clone(&grants);
            let dialog_ctx = cc.egui_ctx.clone();
            let system_lang = system_cfg.language;
            let create = move |ctx: &egui::Context| {
                let mut init_cc = eframe::CreationContext::_new_kittest(ctx.clone());
                init_cc.storage = storage.as_ref().map(|snapshot| snapshot as &dyn eframe::Storage);
                init_cc.wgpu_render_state = render_state;
                let services = Services {
                    branding: Some(texturecraft_ui_egui::Branding {
                        name: "Texune",
                        icon_png: ICON_PNG,
                        attribution: "Texune · 造隅。Based on TextureCraft, copyright the original contributors. MIT OR Apache-2.0; see packaged licenses.",
                    }),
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
                    open_url: Some(Box::new(move |url| zaoyu_ohos_common::url::open_url(&url_ability, url))),
                };
                let mut app = texturecraft_ui_egui::TextureCraftApp::new(&init_cc, session);
                app.services = services;
                if app.ui.prefs.language.is_empty()
                    && let Some(lang) = system_lang
                {
                    app.ui.prefs.language = lang;
                }
                app.ui.windows.start = app.ui.prefs.start_window;
                log::info!("Texune {} OpenHarmony workbench ready", env!("CARGO_PKG_VERSION"));
                App { app, grants, events, sample }
            };
            Ok(Box::new(StartupApp { create: Some(Box::new(create)), app: None, splash_painted: false }))
        }),
    )
    .map_err(|error| format!("Texune event loop failed: {error}"))
}

type CreateApp = Box<dyn FnOnce(&egui::Context) -> App>;

struct StartupApp {
    create: Option<CreateApp>,
    app: Option<App>,
    splash_painted: bool,
}

impl eframe::App for StartupApp {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Some(app) = &mut self.app {
            app.logic(ctx, frame);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if let Some(app) = &mut self.app {
            app.ui(ui, frame);
        } else {
            zaoyu_ohos_common::splash::paint_startup_splash(ui, SPLASH_PNG, "texune", SPLASH_BG, None);
            if !self.splash_painted {
                self.splash_painted = true;
                ui.ctx().request_repaint();
            }
        }
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        // Install the runtime between passes, before its first input and plugin hooks.
        if self.app.is_none()
            && self.splash_painted
            && let Some(create) = self.create.take()
        {
            self.app = Some(create(ctx));
            ctx.request_repaint();
        }
        if let Some(app) = &mut self.app {
            app.raw_input_hook(ctx, input);
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if let Some(app) = &mut self.app {
            app.save(storage);
        }
    }

    fn auto_save_interval(&self) -> Duration {
        self.app.as_ref().map_or_else(|| Duration::from_secs(30), |app| app.auto_save_interval())
    }
}

type SampleSession = Result<texturecraft_engine::Session, String>;

/// Bake the sample project on a worker thread. The result is polled with `try_recv` from
/// [`App::logic`]; `repaint` wakes the UI once the creator has published its context.
fn spawn_sample_session(repaint: Arc<OnceLock<egui::Context>>) -> Option<mpsc::Receiver<SampleSession>> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new().name("texune-sample".into()).spawn(move || {
        let started = std::time::Instant::now();
        let session = texturecraft_engine::sample_session(256, 64)
            .or_else(|_| {
                texturecraft_engine::Session::new_project(
                    "Untitled",
                    texturecraft_engine::geom::primitives::material_ball(),
                    "builtin:material_ball",
                    None,
                    256,
                )
            })
            .map_err(|error| error.to_string());
        log::info!("Texune sample project prepared in {:?}", started.elapsed());
        if tx.send(session).is_ok()
            && let Some(ctx) = repaint.get()
        {
            ctx.request_repaint();
        }
    });
    match spawned {
        Ok(_) => Some(rx),
        Err(error) => {
            log::warn!("Could not start the sample project worker; starting without a project: {error}");
            None
        }
    }
}

fn install_logger() {
    let spec = std::env::var("RUST_LOG").ok().filter(|value| !value.trim().is_empty());
    let filter = ohos_hilog_binding::log::FilterBuilder::new()
        .parse(spec.as_deref().unwrap_or("warn,texturecraft=info,texune_ability=info"))
        .build();
    ohos_hilog_binding::log::init_once(
        ohos_hilog_binding::log::Config::default().with_tag("Texune").with_max_level(log::LevelFilter::Trace).with_filter(filter).format(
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
    app: texturecraft_ui_egui::TextureCraftApp,
    grants: Arc<Grants>,
    events: mpsc::Receiver<PlatformEvent>,
    sample: Option<mpsc::Receiver<SampleSession>>,
}

impl App {
    /// Adopt the background sample project unless the user already opened or created one.
    fn poll_sample(&mut self) {
        let Some(rx) = self.sample.as_ref() else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("the sample project worker stopped".to_owned()),
        };
        self.sample = None;
        match result {
            Ok(session) if !self.app.session.project_open => self.app.session.switch_to(session),
            Ok(_) => log::info!("A project is already open; discarding the background sample project"),
            Err(error) if !self.app.session.project_open => {
                self.app.ui.windows.start = true;
                self.app.toast(format!("Cannot create Texune sample project: {error}"), true);
            }
            Err(error) => log::warn!("Cannot create Texune sample project: {error}"),
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        for path in zaoyu_ohos_common::grants::drain_want_paths(&self.events, &self.grants) {
            self.app.ui.windows.start = false;
            texturecraft_ui_egui::windows::open_path(&mut self.app, &path.to_string_lossy());
        }
        if self.app.take_sample_request() && !self.app.session.project_open && self.sample.is_none() {
            let repaint = Arc::new(OnceLock::new());
            let _ = repaint.set(ctx.clone());
            self.sample = spawn_sample_session(repaint);
            if self.sample.is_none() {
                self.app.ui.windows.start = true;
                self.app.toast("Could not start the sample project worker", true);
            }
        }
        self.poll_sample();
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        texturecraft_ui_egui::framework::before_ui(ui.ctx(), &*frame);
        self.app.ui(ui, frame);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, input);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.app.save(storage);
    }

    fn auto_save_interval(&self) -> std::time::Duration {
        self.app.auto_save_interval()
    }
}
