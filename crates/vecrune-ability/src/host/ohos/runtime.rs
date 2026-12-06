//! Vecrune startup and editor lifecycle.

use super::{files, logging, picker::Picker, screen, services};
use craft::{
    host::{AppInfo, target::ShellInfo},
    ui::{InstallSpec, shell::embed},
    window::system::SystemWindows,
};
use winit::platform::ohos::{plugins::url::UrlExt as _, task};

use openharmony_ability::OpenHarmonyApp;
use std::{
    path::PathBuf,
    sync::{Arc, PoisonError, mpsc::Receiver},
    time::{Duration, Instant},
};
use vectorcraft_engine::Session;
use vectorcraft_ui_egui::{UiState, VectorcraftApp};
use winit::platform::ohos::events::PlatformEvent;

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
    for priority in ["/system/fonts/HarmonyOS_Sans_SC.ttf", "/system/fonts/HarmonyOS_Sans_TC.ttf", "/system/fonts/HarmonyOS_Sans.ttf"] {
        if let Ok(bytes) = std::fs::read(priority)
            && bytes.len() <= 40 << 20
        {
            vectorcraft_text::FontDb::global().add_font(bytes);
        }
    }
    vectorcraft_text::FontDb::global().scan_in_background();
    let grants = Arc::new(files::Grants::new(directory.clone()));
    let restore = grants.clone();
    let restored =
        std::thread::Builder::new().name("vectorcraft-grants".into()).spawn(move || restore.restore()).map_err(|e| e.to_string())?;

    // Subscribe before eframe creates its first surface so the launch Want is retained.
    let events = winit::platform::ohos::events::subscribe();
    let mut options = eframe::NativeOptions {
        openharmony_app: Some(ability.clone()),
        persistence_path: Some(directory.join("ui.ron")),
        viewport: egui::ViewportBuilder::default()
            .with_title("Vecrune")
            .with_app_id("com.richerfu.vecrune")
            .with_inner_size([1280.0, 820.0])
            .with_drag_and_drop(true),
        renderer: eframe::Renderer::Wgpu,
        system_font_fallback: false,
        ..Default::default()
    };
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        setup.instance_descriptor.flags =
            setup.instance_descriptor.flags.difference(eframe::wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL).with_env();
        // PdfCraft also requests the supported surface size for high-density tablet windows.
        let device_descriptor = Arc::clone(&setup.device_descriptor);
        setup.device_descriptor = Arc::new(move |adapter| {
            let mut descriptor = device_descriptor(adapter);
            let supported = adapter.limits();
            descriptor.required_limits = descriptor.required_limits.or_worse_values_from(&supported);
            descriptor.required_limits.max_texture_dimension_2d = supported.max_texture_dimension_2d;
            descriptor
        });
        if std::env::var_os("WGPU_BACKEND").is_none() {
            setup.instance_descriptor.backends = eframe::wgpu::Backends::GL;
        }
    }
    // Activating saved policies must finish before recent files or a launch Want are opened.
    restored.join().map_err(|_| "Could not restore saved file permissions")?;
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
                        .icon_png(include_bytes!("../../../../../branding/vecrune-128.png"))
                        .i18n(vectorcraft_ui_egui::i18n::shared())
                        .build();
                let url_errors = errors.clone();
                let spec =
                    InstallSpec::new(ShellInfo::current(), Arc::new(SystemWindows)).app_id("com.richerfu.vecrune").open_links(move |url| {
                        let result = ability.open_url(url);
                        let errors = url_errors.clone();
                        task::spawn(async move {
                            if let Err(error) = result.await {
                                files::report(&errors, format!("Open URL failed: {error}"));
                            }
                        });
                        Ok(())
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
                Ok(Box::new(host))
            }),
        )
    })
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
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
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }

    fn on_exit(&mut self) {
        self.save();
        vectorcraft_ui_egui::background::wait_all(&mut self.app);
        log::logger().flush();
    }
}
