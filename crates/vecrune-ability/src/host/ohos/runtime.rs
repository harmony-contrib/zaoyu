//! Vecrune startup and editor lifecycle.

use super::{files, logging, picker::Picker, screen, services};
use craft::{
    host::{AppInfo, target::ShellInfo},
    ui::{InstallSpec, shell::embed},
    window::system::SystemWindows,
};
use openharmony_ability::OpenHarmonyApp;
use std::{
    path::PathBuf,
    sync::{
        Arc, PoisonError,
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};
use vectorcraft_engine::Session;
use vectorcraft_ui_egui::{UiState, VectorcraftApp};
use winit::platform::ohos::events::PlatformEvent;

const ICON_PNG: &[u8] = include_bytes!("../../../../../branding/vecrune-128.png");
const SPLASH_PNG: &[u8] = include_bytes!("../../../../../entries/vecrune/src/main/resources/base/media/start_window_icon.png");

pub(in crate::host) fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    let logger = logging::install_logger();
    logging::install_panic_hook();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    if let Some(logger) = logger {
        match logger.attach_dir(&directory.join("logs")) {
            Ok(path) => log::info!("Vecrune {}, log file {}", env!("CARGO_PKG_VERSION"), path.display()),
            Err(error) => log::warn!("No log file: {error}"),
        }
    }

    let catalog = craft_font_catalog_vecrune::Catalog::global();
    catalog.set_app_dirs(vec![PathBuf::from("/system/fonts")]);
    catalog.scan_in_background();
    for (_, bytes) in zaoyu_ohos_common::fonts::load_priority_cjk_bytes() {
        vectorcraft_text::FontDb::global().add_font(bytes);
    }
    vectorcraft_text::FontDb::global().scan_in_background();
    let grants = Arc::new(files::Grants::new(directory.clone()));
    let (ready_tx, ready) = mpsc::channel();
    let restore = Arc::clone(&grants);
    std::thread::Builder::new()
        .name("vectorcraft-grants".into())
        .spawn(move || {
            restore.restore();
            let _ = ready_tx.send(());
        })
        .map_err(|e| e.to_string())?;

    // Subscribe before eframe creates its first surface so the launch Want is retained.
    let events = winit::platform::ohos::events::subscribe();
    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default().with_title("Vecrune").with_app_id("com.richerfu.vecrune").with_drag_and_drop(true),
        ICON_PNG,
        "Vecrune",
    );
    // Lets the startup splash align its motif with the HarmonyOS launch window.
    zaoyu_ohos_common::splash::track_window(&ability);
    let mut options = eframe::NativeOptions {
        openharmony_app: Some(ability.clone()),
        persistence_path: Some(directory.join("ui.ron")),
        // HarmonyOS owns root window size/placement; never replay saved desktop geometry.
        persist_window: false,
        viewport,
        renderer: eframe::Renderer::Wgpu,
        system_font_fallback: false,
        ..Default::default()
    };
    zaoyu_ohos_common::gpu::configure_native_options(&mut options);
    vectorcraft_engine::guard::catch_panic(|| {
        eframe::run_native(
            "Vecrune",
            options,
            Box::new(move |cc| {
                cc.egui_ctx.set_embed_viewports(true);
                let ctx = &cc.egui_ctx;
                let errors = files::Errors::default();
                let mut app = VectorcraftApp::new(Session::new(), services::build(&ability, &grants, &directory, &errors));
                let (sampler, picker) = screen::service(cc.winit_window().cloned(), cc.egui_ctx.clone());
                app.services.screen_color = Some(sampler);
                let framework =
                    craft::host::Host::builder(AppInfo { id: "com.richerfu.vecrune", name: "Vecrune", version: env!("CARGO_PKG_VERSION") })
                        .files(Arc::new(Picker::new(ability.clone(), grants.clone(), ctx.clone())))
                        .icon_png(ICON_PNG)
                        .i18n(vectorcraft_ui_egui::i18n::shared())
                        .build();
                let url_errors = errors.clone();
                let url_ctx = ctx.clone();
                let spec =
                    InstallSpec::new(ShellInfo::current(), Arc::new(SystemWindows)).app_id("com.richerfu.vecrune").open_links(move |url| {
                        let errors = url_errors.clone();
                        let ctx = url_ctx.clone();
                        zaoyu_ohos_common::url::open_url_reporting(&ability, url, move |error| {
                            files::report(&errors, format!("Open URL failed: {error}"));
                            ctx.request_repaint();
                        })
                    });
                let mut host = Host {
                    #[cfg(feature = "ohos-control")]
                    control: None,
                    app,
                    directory,
                    events,
                    grants,
                    picker,
                    errors,
                    saved_ui: Vec::new(),
                    saved_prefs: Vec::new(),
                    last_save: Instant::now(),
                    keep_ui: false,
                };
                host.restore();
                let fonts = vectorcraft_ui_egui::configure_ui_fonts(ctx, host.app.ui_language(), None);
                embed::install(ctx, spec, &fonts)?;
                zaoyu_ohos_common::fonts::install_cjk_fallback(ctx);
                egui_extras::install_image_loaders(ctx);
                framework.clone().install(ctx);
                host.app.host = Arc::new(framework);
                host.app.adopt_context(ctx);
                #[cfg(feature = "ohos-control")]
                {
                    let token = craft::automation::security::generate_token()?;
                    let (requests, listener) =
                        craft::automation::server::listen(7878, token.clone(), craft::ui::runtime::windows::WindowHost::of(ctx))?;
                    host.control = Some(listener);
                    host.app = host.app.with_control(requests);
                    super::control_endpoint::publish(&host.directory, 7878, &token)?;
                }
                log::info!("Vecrune OpenHarmony editor ready");
                Ok(Box::new(StartupHost { ready, host, restored: false }))
            }),
        )
    })
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

/// Wait for background file-grant restoration without blocking the first painted frame.
struct StartupHost {
    ready: Receiver<()>,
    host: Host,
    restored: bool,
}

impl eframe::App for StartupHost {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if !self.restored {
            match self.ready.try_recv() {
                Ok(()) | Err(mpsc::TryRecvError::Disconnected) => self.restored = true,
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(50));
                    return;
                }
            }
        }
        self.host.logic(ctx, frame);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if self.restored {
            self.host.raw_input_hook(ctx, input);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.restored {
            self.host.ui(ui, frame);
        } else {
            zaoyu_ohos_common::splash::paint_startup_splash(ui, SPLASH_PNG, "vecrune", egui::Color32::from_rgb(0x4F, 0x66, 0x8F), None);
        }
    }

    fn on_exit(&mut self) {
        self.host.on_exit();
    }
}

struct Host {
    #[cfg(feature = "ohos-control")]
    control: Option<craft::automation::server::Listening>,
    app: VectorcraftApp,
    directory: PathBuf,
    events: Receiver<PlatformEvent>,
    grants: Arc<files::Grants>,
    picker: screen::Picker,
    errors: files::Errors,
    saved_ui: Vec<u8>,
    saved_prefs: Vec<u8>,
    last_save: Instant,
    keep_ui: bool,
}

impl Host {
    fn restore(&mut self) {
        let path = self.directory.join("ui.json");
        if let Ok(bytes) = files::read_limited(&path, 16 * 1024 * 1024) {
            let read = UiState::read_preferences(&bytes);
            if read.as_ref().is_none_or(|read| !read.intact || read.converted) {
                // Keep an unreadable/newer layout before writing this version's preferences.
                if let Err(error) = vectorcraft_format::write_atomic(&self.directory.join("ui.before-migration.json"), &bytes) {
                    self.keep_ui = true;
                    log::warn!("Could not keep the previous UI preferences: {error}");
                }
            }
            if let Some(read) = read {
                self.app.ui = read.ui.sanitized();
            }
        }
        if let Ok(bytes) = files::read_limited(&self.directory.join("prefs.json"), 16 * 1024 * 1024) {
            match serde_json::from_slice(&bytes) {
                Ok(prefs) => self.app.ui.engine_prefs = prefs,
                Err(error) => log::warn!("Could not read engine preferences: {error}"),
            }
        }
        vectorcraft_ui_egui::prefs_dialog::restore(&mut self.app);
    }

    fn save(&mut self) {
        let mut ui = self.app.ui.clone();
        ui.engine_prefs = self.app.session.prefs.to_json();
        for (name, value, saved, keep) in [
            ("prefs.json", serde_json::to_vec_pretty(&ui.engine_prefs), &mut self.saved_prefs, false),
            ("ui.json", serde_json::to_vec_pretty(&ui), &mut self.saved_ui, self.keep_ui),
        ] {
            if keep {
                continue;
            }
            match value {
                Ok(bytes) if bytes != *saved => match vectorcraft_format::write_atomic(&self.directory.join(name), &bytes) {
                    Ok(()) => *saved = bytes,
                    Err(error) => log::warn!("Could not save {name}: {error}"),
                },
                Err(error) => log::warn!("Could not encode {name}: {error}"),
                _ => {}
            }
        }
        self.last_save = Instant::now();
    }
}

impl eframe::App for Host {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.app.file_dialog_open() {
            for event in self.events.try_iter() {
                if let PlatformEvent::Want { uri, .. } = event
                    && !uri.is_empty()
                    && let Some(path) = files::resolve_want(&self.grants, &uri)
                    && let Err(error) = vectorcraft_ui_egui::io::open_reporting(&mut self.app, &path.to_string_lossy())
                {
                    files::report(&self.errors, error);
                }
            }
        }
        for error in std::mem::take(&mut *self.errors.lock().unwrap_or_else(PoisonError::into_inner)) {
            vectorcraft_ui_egui::dialogs::confirm::tell(&mut self.app, "OpenHarmony service failed", &error);
            self.app.status(error);
        }
        self.app.tick(ctx);
        embed::logic(ctx, || self.app.close_decision());
        if self.app.ui.status == "quit" {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.app.raw_input(ctx, input);
        embed::before_input(ctx, |out| self.app.frame_input(out));
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        embed::before_ui(ui.ctx(), frame);
        self.app.ui(ui);
        self.picker.show(ui.ctx());
        if self.app.take_prefs_changed() || self.last_save.elapsed() >= Duration::from_secs(2) {
            self.save();
        }
    }

    fn on_exit(&mut self) {
        self.save();
        vectorcraft_ui_egui::background::wait_all(&mut self.app);
        log::logger().flush();
    }
}
