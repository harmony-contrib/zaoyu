//! Ability lifecycle, storage and native rendering for Pixrune.

use super::{display, files, logging, services};
use openharmony_ability::OpenHarmonyApp;
use photocraft_engine::Session;
use photocraft_ui_egui::PhotocraftApp;
use std::{path::PathBuf, sync::Arc, time::Duration};

const ICON_PNG: &[u8] = include_bytes!("../../../../../branding/pixrune-128.png");
const SPLASH_PNG: &[u8] = include_bytes!("../../../../../entries/pixrune/src/main/resources/base/media/start_window_icon.png");

pub(crate) fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    let logger = logging::install_logger();
    logging::install_panic_hook();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    if let Some(logger) = logger {
        match logger.attach_dir(&directory.join("logs")) {
            Ok(path) => log::info!("Pixrune {}, log file {}", env!("CARGO_PKG_VERSION"), path.display()),
            Err(error) => log::warn!("No log file: {error}"),
        }
    }
    let monitor = display::detect_async();
    let grants = Arc::new(files::Grants::new(directory.clone()));
    let restore = Arc::clone(&grants);
    let (fonts_tx, fonts_ready) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("pixrune-fonts".into())
        .spawn(move || {
            restore.restore();
            let result = std::panic::catch_unwind(photocraft_ui_egui::type_tool::families)
                .map(|_| ())
                .map_err(|_| "Unable to load installed fonts. Restart Pixrune to retry.".to_owned());
            let _ = fonts_tx.send(result);
        })
        .map_err(|error| error.to_string())?;
    let events = winit::platform::ohos::events::subscribe();
    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Pixrune")
            .with_app_id("com.richerfu.pixrune")
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Pixrune",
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
        "Pixrune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            PhotocraftApp::setup_context(&cc.egui_ctx, Default::default());
            zaoyu_ohos_common::fonts::install_cjk_fallback(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            let render_state = cc.wgpu_render_state.clone();
            let screen_pick = display::screen_color_service(cc);
            #[cfg(feature = "ohos-control")]
            let (automation, requests, server) = {
                let root = directory.join("validation");
                std::fs::create_dir_all(&root)?;
                let workspace = photocraft_automation::AuthorizedWorkspace::new(Some(&root), Some(&root))?;
                let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
                let port = listener.local_addr()?.port();
                let token = craft_pixrune::automation::security::generate_token()?;
                let host = craft_pixrune::ui::runtime::windows::WindowHost::of(&ctx);
                let (requests, server) = craft_pixrune::automation::server::serve(listener, token.clone(), host)?;
                super::control_endpoint::publish(&directory, port, &token)?;
                (Some(workspace), requests, server)
            };
            #[cfg(not(feature = "ohos-control"))]
            let automation = None;
            let create = move || {
                let cursor_pos: photocraft_ui_egui::CursorPosFn = Box::new(|ctx| {
                    if let Some((x, y)) = winit::platform::ohos::drag_drop::last_position() {
                        let scale = ctx.pixels_per_point();
                        if scale.is_finite() && scale > 0.0 {
                            return Some(egui::pos2(x as f32 / scale, y as f32 / scale));
                        }
                    }
                    ctx.input(|input| input.pointer.latest_pos())
                });
                let services = services::build(&ability, &grants, &ctx, events, Some(cursor_pos), screen_pick, automation);
                let mut app = PhotocraftApp::with_context(ctx.clone(), Session::new(), services);
                zaoyu_ohos_common::fonts::install_cjk_fallback(&ctx);
                app.background_jobs = true;
                if let Some(receiver) = monitor {
                    app.services.read_displays = Some(Arc::new(display::detect_async));
                    photocraft_ui_egui::monitor_status::pending(&mut app, receiver);
                }
                if let Some(state) = render_state {
                    app.perf.gpu_info.set_adapter(&state.adapter.get_info());
                    app.perf.gpu_info.set_available(&state.available_adapters);
                    photocraft_ui_egui::texel_guard::install(&ctx, &state.adapter.get_info());
                    if app.session.prefs().performance.effective_rendering_mode() != photocraft_engine::prefs::RenderingMode::Cpu {
                        app.set_wgpu(state);
                    } else {
                        app.watch_window_device(&state.device);
                    }
                }
                #[cfg(feature = "ohos-control")]
                {
                    app = app.with_control(requests);
                    app.services.agent_link = Some(craft_pixrune::automation::agents::AgentLink::from_launch(server));
                }
                log::info!("Pixrune OpenHarmony editor ready");
                app
            };
            Ok(Box::new(StartupApp { fonts_ready, create: Some(Box::new(create)), app: None, error: None }))
        }),
    )
    .map_err(|error| error.to_string())
}

/// Keep the Ability responsive while fonts and persisted file grants are loaded.
struct StartupApp {
    fonts_ready: std::sync::mpsc::Receiver<Result<(), String>>,
    create: Option<Box<dyn FnOnce() -> Box<PhotocraftApp>>>,
    app: Option<Box<PhotocraftApp>>,
    error: Option<String>,
}

impl eframe::App for StartupApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if let Some(app) = &mut self.app {
            app.save(storage);
        }
    }

    fn on_exit(&mut self) {
        if let Some(app) = &mut self.app {
            app.on_exit();
        }
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.app.is_none() && self.error.is_none() {
            match self.fonts_ready.try_recv() {
                Ok(Ok(())) => self.app = self.create.take().map(|create| create()),
                Ok(Err(error)) => self.error = Some(error),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.error = Some("Font loading stopped. Restart Pixrune to retry.".into())
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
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
            zaoyu_ohos_common::splash::paint_startup_splash(
                ui,
                SPLASH_PNG,
                "pixrune",
                egui::Color32::from_rgb(0x0C, 0x7E, 0x86),
                self.error.as_deref(),
            );
        }
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if let Some(app) = &mut self.app {
            app.raw_input_hook(ctx, input);
        }
    }
}
