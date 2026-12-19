//! OpenHarmony Ability lifecycle host, isolated from the desktop executable.

use super::{clipboard, files, logging, persistence};

use effectcraft_ui_egui::EffectcraftApp;
use openharmony_ability::OpenHarmonyApp;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError, mpsc},
    time::Duration,
};
use winit::platform::ohos::events::PlatformEvent;
use zaoyu_ohos_common::clipboard::{AsyncClipboard, ReadRequest};

const ICON_PNG: &[u8] = include_bytes!("../../../../../branding/motrune-128.png");
const SPLASH_PNG: &[u8] = include_bytes!("../../../../../entries/motrune/src/main/resources/base/media/start_window_icon.png");

pub fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    logging::install()?;
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|error| format!("Cannot create preferences directory {}: {error}", directory.display()))?;
    let directory = directory.canonicalize().map_err(|error| format!("Cannot resolve preferences directory: {error}"))?;
    logging::attach(&directory);
    log::info!("Motrune {} starting on OpenHarmony", env!("CARGO_PKG_VERSION"));

    let catalog = craft_font_catalog_motrune::Catalog::global();
    catalog.set_app_dirs(vec![PathBuf::from("/system/fonts")]);
    catalog.scan_in_background();
    let grants = Arc::new(files::Grants::new(directory.clone()));
    let (ready_tx, ready) = mpsc::channel();
    let repaint_slot: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));
    let startup_grants = Arc::clone(&grants);
    let startup_repaint = Arc::clone(&repaint_slot);
    std::thread::Builder::new()
        .name("motrune-ohos-startup".into())
        .spawn(move || {
            let result = effectcraft_engine::guard::guarded("OpenHarmony file grant loading", || {
                startup_grants.restore();
                Ok(())
            })
            .map_err(|error| error.to_string());
            let _ = ready_tx.send(result);
            if let Some(ctx) = startup_repaint.lock().unwrap_or_else(PoisonError::into_inner).clone() {
                ctx.request_repaint();
            }
        })
        .map_err(|error| format!("Cannot start file grant loader: {error}"))?;
    // Register /system/fonts and scan system fonts off the splash gate so startup never waits on
    // font directory enumeration.
    let font_repaint = Arc::clone(&repaint_slot);
    if let Err(error) = std::thread::Builder::new().name("motrune-fonts".into()).spawn(move || {
        let _ = effectcraft_engine::guard::guarded("OpenHarmony font loading", || {
            let fonts = &effectcraft_engine::text::fonts::DirectorySource { dirs: vec![PathBuf::from("/system/fonts")] };
            effectcraft_engine::text::fonts::add_source(fonts);
            effectcraft_engine::text::fonts::scan_system_in_background();
            Ok(())
        });
        if let Some(ctx) = font_repaint.lock().unwrap_or_else(PoisonError::into_inner).clone() {
            ctx.request_repaint();
        }
    }) {
        log::warn!("Cannot start Motrune font loader: {error}");
    }

    // Subscribe before creating the first rendering surface so launch Wants are retained.
    let events = winit::platform::ohos::events::subscribe();
    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Motrune")
            .with_app_id("com.richerfu.motrune")
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Motrune",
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
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        zaoyu_ohos_common::gpu::configure_gl_instance(setup);
        let descriptor = Arc::clone(&setup.device_descriptor);
        setup.device_descriptor = Arc::new(move |adapter| {
            let mut descriptor = descriptor(adapter);
            descriptor.required_limits = descriptor.required_limits.or_worse_values_from(&adapter.limits());
            descriptor.required_limits.max_texture_dimension_2d = adapter.limits().max_texture_dimension_2d.min(16384);
            descriptor
        });
    }
    eframe::run_native(
        "Motrune",
        options,
        Box::new(move |cc| {
            effectcraft_ui_egui::framework::install(&cc.egui_ctx)?;
            zaoyu_ohos_common::fonts::install_cjk_fonts_async(cc.egui_ctx.clone());
            EffectcraftApp::install_ime_reset_hooks(&cc.egui_ctx);
            cc.egui_ctx.set_embed_viewports(true);
            let gpu_failures = effectcraft_ui_egui::gpu_failure::GpuFailureBridge::new(&cc.egui_ctx);
            if let Some(state) = &cc.wgpu_render_state {
                log::info!("graphics: {:?}", state.adapter.get_info());
                let errors = gpu_failures.clone();
                state.device.on_uncaptured_error(Arc::new(move |error| {
                    let message = format!("uncaptured GPU error: {error}");
                    if errors.report(&message, false) {
                        log::error!("{message}");
                    }
                }));
                let lost = gpu_failures.clone();
                state.device.set_device_lost_callback(move |reason, message| {
                    lost.report(&format!("GPU device lost ({reason:?}): {message}"), true);
                });
            }
            let mut session = effectcraft_host::session();
            session.config = Some(Arc::new(persistence::Config::new(directory.clone())));
            session.services = Arc::new(files::GrantedFiles(Arc::clone(&grants)));
            session.models_dir = Some(directory.join("models"));
            session.autosave.background = true;
            session.check_footage_on_open = true;
            // Keep recovery independent of an external file's read-only URI grant.
            session.autosave_folder_override = Some(directory.join("Auto-Save"));
            session.load_settings();
            if session.prefs.disk.disk_cache_folder.is_empty() {
                session.prefs.disk.disk_cache_folder = directory.join("Cache").to_string_lossy().into_owned();
            }
            if session.prefs.disk.media_cache_folder.is_empty() {
                session.prefs.disk.media_cache_folder = directory.join("Media Cache").to_string_lossy().into_owned();
            }
            if session.prefs.disk.conformed_media_folder.is_empty() {
                session.prefs.disk.conformed_media_folder = directory.join("Conformed Audio").to_string_lossy().into_owned();
            }
            session.prefs_changed();
            let recovery = session.begin_recovery();
            let mut app = EffectcraftApp::new(session);
            app.hooks.branding = Some(effectcraft_ui_egui::Branding {
                name: "Motrune",
                icon_png: ICON_PNG,
                attribution: "Motrune · 造隅。Based on EffectCraft, copyright the original contributors. MIT OR Apache-2.0; see packaged licenses.",
            });
            app.set_gpu_failure_bridge(gpu_failures);
            app.ui.start_screen = app.session.prefs.startup.show_home_on_launch && !cfg!(feature = "ohos-control");
            if let Some(recovery) = recovery {
                app.offer_recovery(recovery);
            }
            let file_app = ability.clone();
            let file_grants = Arc::clone(&grants);
            let file_ctx = cc.egui_ctx.clone();
            app.hooks.file_dialog_async_with_options =
                Some(Box::new(move |request, done| files::dialog(file_app.clone(), Arc::clone(&file_grants), file_ctx.clone(), request, done)));
            *repaint_slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(cc.egui_ctx.clone());
            let clipboard = AsyncClipboard::new(ability.clone()).with_repaint(cc.egui_ctx.clone());
            app.hooks.clipboard_text = Some(clipboard::text_service(clipboard.clone()));
            app.hooks.system_theme = Some(Box::new(move |_| zaoyu_ohos_common::config::system_egui_theme(&ability)));
            // cpal 0.16 does not implement OHOS. The audio hooks stay unset, so preview
            // remains usable without trying to initialize a Linux/ALSA device.
            #[cfg(feature = "ohos-control")]
            let control = {
                let (control, requests) = crate::host::control_server::start(&directory, &cc.egui_ctx)?;
                app = app.with_control(requests);
                control
            };
            log::info!("Motrune OpenHarmony workbench ready");
            Ok(Box::new(Host {
                app,
                clipboard,
                pending_svg: None,
                events,
                grants,
                #[cfg(feature = "ohos-control")]
                control,
                ready: Some(ready),
                startup_error: None,
            }))
        }),
    )
    .map_err(|error| error.to_string())
}

struct Host {
    #[cfg(feature = "ohos-control")]
    control: crate::host::control_server::Control,
    app: EffectcraftApp,
    clipboard: AsyncClipboard,
    pending_svg: Option<String>,
    events: mpsc::Receiver<PlatformEvent>,
    grants: Arc<files::Grants>,
    ready: Option<mpsc::Receiver<Result<(), String>>>,
    startup_error: Option<String>,
}

impl Host {
    fn loading(&mut self, ctx: &egui::Context) -> bool {
        if let Some(ready) = &self.ready {
            match ready.try_recv() {
                Ok(Ok(())) => self.ready = None,
                Ok(Err(error)) => {
                    self.startup_error = Some(error);
                    self.ready = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.startup_error = Some("Startup loading stopped. Restart Motrune to retry.".into());
                    self.ready = None;
                }
                Err(mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
            }
        }
        self.ready.is_some() || self.startup_error.is_some()
    }
}

impl eframe::App for Host {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if !self.loading(ctx) {
            #[cfg(feature = "ohos-control")]
            self.control.forward();
            if let Some(svg) = self.pending_svg.take()
                && let Err(error) = effectcraft_ui_egui::menus::invoke(&mut self.app, ctx, "edit.pasteSvg", serde_json::json!({"svg": svg}))
            {
                self.app.ui.status = error;
            }
            self.app.logic(ctx, frame);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.loading(ui.ctx()) {
            zaoyu_ohos_common::splash::paint_startup_splash(
                ui,
                SPLASH_PNG,
                "motrune",
                egui::Color32::from_rgb(0x53, 0x53, 0x98),
                self.startup_error.as_deref(),
            );
        } else {
            self.app.ui(ui, frame);
        }
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if input.events.iter().any(|event| matches!(event, egui::Event::Copy | egui::Event::Cut)) {
            self.clipboard.invalidate();
        }
        if self.ready.is_none() && self.startup_error.is_none() && self.app.is_ready() {
            // Seamless paste replay contract: EffectCraft calls `clipboard_text` only from
            // `edit.paste` (when no `Event::Paste` text was carried) and `native_menu` text-field
            // paste. On arrival, push `Event::Paste(text)` when a text field/edit is active, or
            // invoke `edit.pasteSvg` for SVG markup so internal layer pastes never run twice.
            if self.clipboard.take_arrived()
                && let Some(text) = self.clipboard.snapshot(ReadRequest::Content).and_then(|snapshot| snapshot.text())
            {
                if ctx.text_edit_focused() || self.app.session.state.text_edit.is_some() {
                    input.events.push(egui::Event::Paste(text));
                } else if effectcraft_engine::vector::is_svg_text(&text) {
                    self.pending_svg = Some(text);
                }
            }
            for event in self.events.try_iter() {
                if let PlatformEvent::Want { uri, .. } = event
                    && !uri.is_empty()
                    && let Some(path) = self.grants.resolve_want(&uri)
                {
                    input.dropped_files.push(Arc::new(OpenedFile(path)));
                    self.app.ui.start_screen = false;
                }
            }
        }
        self.app.raw_input_hook(ctx, input);
    }

    fn on_exit(&mut self) {
        self.app.session.save_prefs();
        self.app.on_exit();
        log::logger().flush();
    }
}

#[derive(Debug)]
struct OpenedFile(PathBuf);

impl egui::DroppedFile for OpenedFile {
    fn path(&self) -> &std::path::Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        effectcraft_engine::Services::read_file(&effectcraft_engine::FsServices, &self.0.to_string_lossy())
            .map_err(|error| error.to_string())
    }
}
