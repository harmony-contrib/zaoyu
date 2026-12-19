//! OpenHarmony Ability lifecycle host and platform integrations for Pagrune.

use super::files;
use openharmony_ability::OpenHarmonyApp;
use pdfcraft_ui_egui::{Clip, OhosClipboardHooks, OsEvent, PdfCraftApp};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime},
};

const ICON_PNG: &[u8] = include_bytes!("../../../../../branding/pagrune-128.png");
const SPLASH_PNG: &[u8] = include_bytes!("../../../../../entries/pagrune/src/main/resources/base/media/start_window_icon.png");
use winit::platform::ohos::{
    events::PlatformEvent, plugins::clipboard::ClipboardClient, plugins::permission::PermissionExt as _, task::CommandQueue,
};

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
            let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("pagrune: {report}\n"));
        }
    }));
}

fn clipboard_revision(app: &OpenHarmonyApp) -> Option<u32> {
    ClipboardClient::new(app).ok()?.revision().ok()
}

fn decode_image_rgba(bytes: &[u8]) -> Option<Clip> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = reader.info().size();
    let (width, height) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?);
    let expected = width.checked_mul(height)?.checked_mul(4)?;
    if width == 0 || height == 0 || width > 16384 || height > 16384 || expected > 64 * 1024 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let slice = buf.get(..info.buffer_size())?;
    let rgba = match info.color_type {
        png::ColorType::Rgba => slice.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(expected);
            for &[r, g, b] in slice.as_chunks::<3>().0 {
                out.extend_from_slice(&[r, g, b, 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(expected);
            for &[g, a] in slice.as_chunks::<2>().0 {
                out.extend_from_slice(&[g, g, g, a]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(expected);
            for &g in slice {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::Indexed => return None,
    };
    (rgba.len() == expected).then_some(Clip::Image { width, height, rgba })
}

/// Minimum interval between background pasteboard change-counter checks.
const REV_POLL_INTERVAL: Duration = Duration::from_millis(750);
/// Minimum interval after a completed read attempt before starting another one on a miss.
const READ_BACKOFF: Duration = Duration::from_millis(500);
/// Backoff after a failed pasteboard read so repeated `has()` calls cannot flood the queue.
const ERROR_BACKOFF: Duration = Duration::from_secs(2);

#[derive(Default)]
struct ClipboardCache {
    /// Last revision observed from a background worker call.
    current_rev: Option<u32>,
    /// When the last background revision check started or finished.
    rev_checked_at: Option<Instant>,
    /// Cached clipboard answer for `cached_rev`.
    entry: Option<(Option<u32>, Option<Clip>)>,
    /// Earliest time another background read may be started after a miss or error.
    next_read_at: Option<Instant>,
}

fn clips_equal(a: Option<&Clip>, b: Option<&Clip>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(Clip::Text(x)), Some(Clip::Text(y))) => x == y,
        (Some(Clip::Image { width: w1, height: h1, rgba: r1 }), Some(Clip::Image { width: w2, height: h2, rgba: r2 })) => {
            w1 == w2 && h1 == h2 && r1 == r2
        }
        _ => false,
    }
}

fn wake_repaint(repaint: &Mutex<Option<egui::Context>>) {
    let ctx = repaint.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(ctx) = ctx {
        ctx.request_repaint();
    }
}

fn install_clipboard_hooks(ability: &OpenHarmonyApp) -> Arc<Mutex<Option<egui::Context>>> {
    let cache = Arc::new(Mutex::new(ClipboardCache::default()));
    let commands = Arc::new(CommandQueue::default());
    let in_flight = Arc::new(AtomicBool::new(false));
    let rev_in_flight = Arc::new(AtomicBool::new(false));
    let repaint: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));

    let read = {
        let app = ability.clone();
        let cache = Arc::clone(&cache);
        let commands = Arc::clone(&commands);
        let in_flight = Arc::clone(&in_flight);
        let rev_in_flight = Arc::clone(&rev_in_flight);
        let repaint = Arc::clone(&repaint);
        Box::new(move || {
            let now = Instant::now();
            let (cached_answer, should_refresh_rev, should_read) = {
                let state = cache.lock().unwrap_or_else(PoisonError::into_inner);
                let hit = state.entry.as_ref().and_then(|(stored_rev, clip)| (*stored_rev == state.current_rev).then(|| clip.clone()));
                let stale_rev = state.rev_checked_at.is_none_or(|at| now.saturating_duration_since(at) >= REV_POLL_INTERVAL);
                let backoff_ok = state.next_read_at.is_none_or(|at| now >= at);
                (hit, stale_rev, hit_is_none(&state) && backoff_ok)
            };

            if should_refresh_rev && !rev_in_flight.swap(true, Ordering::AcqRel) {
                let app = app.clone();
                let cache = Arc::clone(&cache);
                let rev_in_flight = Arc::clone(&rev_in_flight);
                let repaint = Arc::clone(&repaint);
                commands.push(async move {
                    let rev = clipboard_revision(&app);
                    let changed = {
                        let mut state = cache.lock().unwrap_or_else(PoisonError::into_inner);
                        let changed = state.current_rev != rev;
                        state.current_rev = rev;
                        state.rev_checked_at = Some(Instant::now());
                        changed
                    };
                    rev_in_flight.store(false, Ordering::Release);
                    if changed {
                        wake_repaint(&repaint);
                    }
                });
            }

            if let Some(clip) = cached_answer {
                return clip;
            }
            if !should_read || in_flight.swap(true, Ordering::AcqRel) {
                return None;
            }

            let app = app.clone();
            let cache = Arc::clone(&cache);
            let in_flight = Arc::clone(&in_flight);
            let repaint = Arc::clone(&repaint);
            commands.push(async move {
                let rev_before = clipboard_revision(&app);
                let result: Result<Option<Clip>, winit::platform::ohos::ability::napi_ohos::Error> = async {
                    let _ = app.request_permission("ohos.permission.READ_PASTEBOARD").await?;
                    let client = ClipboardClient::new(&app)?;
                    if let Ok(contents) = client.read_content().await {
                        let png_bytes = contents.png.or_else(|| {
                            contents.uris.iter().filter_map(|uri| winit::platform::ohos::drag_drop::file_path(uri)).find_map(|path| {
                                let len = std::fs::metadata(&path).ok()?.len();
                                if len == 0 || len > zaoyu_ohos_common::clipboard::MAX_IMAGE_FILE_BYTES {
                                    return None;
                                }
                                std::fs::read(path).ok()
                            })
                        });
                        if let Some(bytes) = png_bytes
                            && let Some(clip) = decode_image_rgba(&bytes)
                        {
                            return Ok(Some(clip));
                        }
                    }
                    let text = client.read_text().await?.filter(|t| !t.trim().is_empty()).map(Clip::Text);
                    Ok(text)
                }
                .await;
                let rev_after = clipboard_revision(&app);
                let should_wake = {
                    let mut state = cache.lock().unwrap_or_else(PoisonError::into_inner);
                    state.rev_checked_at = Some(Instant::now());
                    if rev_after.is_some() {
                        state.current_rev = rev_after;
                    }
                    match result {
                        Ok(clip) => {
                            let stable = rev_before.is_some() && rev_before == rev_after;
                            let changed = state.entry.as_ref().is_none_or(|(_, prev)| !clips_equal(prev.as_ref(), clip.as_ref()));
                            if stable || rev_after.is_none() {
                                state.entry = Some((rev_after, clip));
                            }
                            state.next_read_at = Some(Instant::now() + READ_BACKOFF);
                            changed
                        }
                        Err(e) => {
                            log::warn!("OHOS pasteboard read failed: {e}");
                            state.next_read_at = Some(Instant::now() + ERROR_BACKOFF);
                            false
                        }
                    }
                };
                in_flight.store(false, Ordering::Release);
                if should_wake {
                    wake_repaint(&repaint);
                }
            });
            None
        })
    };

    let set_image = {
        let app = ability.clone();
        let cache = Arc::clone(&cache);
        let commands = Arc::clone(&commands);
        let repaint = Arc::clone(&repaint);
        Box::new(move |width: usize, height: usize, rgba: &[u8]| -> Result<(), String> {
            let (w, h) = (u32::try_from(width).map_err(|e| e.to_string())?, u32::try_from(height).map_err(|e| e.to_string())?);
            let rgba_vec = rgba.to_vec();
            let cached_clip = Clip::Image { width, height, rgba: rgba_vec.clone() };
            let app = app.clone();
            let cache = Arc::clone(&cache);
            let repaint = Arc::clone(&repaint);
            commands.push(async move {
                let res = async { ClipboardClient::new(&app)?.write_image(&rgba_vec, w, h).await }.await;
                match res {
                    Ok(()) => {
                        let rev = clipboard_revision(&app);
                        {
                            let mut state = cache.lock().unwrap_or_else(PoisonError::into_inner);
                            state.current_rev = rev;
                            state.rev_checked_at = Some(Instant::now());
                            state.entry = Some((rev, Some(cached_clip)));
                            state.next_read_at = Some(Instant::now() + READ_BACKOFF);
                        }
                        wake_repaint(&repaint);
                    }
                    Err(e) => log::warn!("OHOS image pasteboard write failed: {e}"),
                }
            });
            Ok(())
        })
    };

    pdfcraft_ui_egui::set_ohos_clipboard_hooks(OhosClipboardHooks { read, set_image });
    repaint
}

fn hit_is_none(state: &ClipboardCache) -> bool {
    !state.entry.as_ref().is_some_and(|(stored_rev, _)| *stored_rev == state.current_rev)
}

fn surface_texture_limits(mut required: eframe::wgpu::Limits, supported: &eframe::wgpu::Limits) -> eframe::wgpu::Limits {
    required = required.or_worse_values_from(supported);
    required.max_texture_dimension_2d = supported.max_texture_dimension_2d;
    required
}

pub(crate) fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    let logger = install_logger();
    install_panic_hook();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    if let Some(logger) = logger {
        match logger.attach_dir(&directory.join("logs")) {
            Ok(path) => log::info!("Pagrune {}, log file {}", pdfcraft_engine::build_info::version(), path.display()),
            Err(e) => log::warn!("no log file: {e}"),
        }
    }

    let grants = Arc::new(files::Grants::new(directory.clone()));
    let (ready_tx, ready) = mpsc::channel();
    let startup_grants = Arc::clone(&grants);
    std::thread::Builder::new()
        .name("pagrune-grants".into())
        .spawn(move || {
            startup_grants.restore();
            let _ = ready_tx.send(());
        })
        .map_err(|error| error.to_string())?;

    {
        let grants = Arc::clone(&grants);
        let app = ability.clone();
        pdfcraft_ui_egui::set_ohos_dialog_handler(Arc::new(move |req| files::handle_dialog(&grants, &app, req)));
    }
    pdfcraft_ui_egui::set_ohos_drag_pointer(|ctx: &egui::Context| {
        if let Some((x, y)) = winit::platform::ohos::drag_drop::last_position() {
            let ppp = ctx.pixels_per_point();
            if ppp.is_finite() && ppp > 0.0 {
                return Some(egui::pos2(x as f32 / ppp, y as f32 / ppp));
            }
        }
        ctx.input(|i| i.pointer.latest_pos())
    });
    let clipboard_repaint = install_clipboard_hooks(&ability);

    let system_cfg = zaoyu_ohos_common::config::read_system_config(&ability);
    let events = winit::platform::ohos::events::subscribe();
    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Pagrune")
            .with_app_id("com.richerfu.pagrune")
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Pagrune",
    );
    // Lets the startup splash align its motif with the HarmonyOS launch window.
    zaoyu_ohos_common::splash::track_window(&ability);
    let mut options = eframe::NativeOptions {
        openharmony_app: Some(ability.clone()),
        viewport,
        persistence_path: Some(directory.join("app.ron")),
        // HarmonyOS owns root window size/placement; never replay saved desktop geometry.
        persist_window: false,
        system_font_fallback: false,
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        zaoyu_ohos_common::gpu::configure_gl_instance(setup);
        let device_descriptor = Arc::clone(&setup.device_descriptor);
        setup.device_descriptor = Arc::new(move |adapter| {
            let mut descriptor = device_descriptor(adapter);
            descriptor.required_limits = surface_texture_limits(descriptor.required_limits, &adapter.limits());
            descriptor
        });
    }

    let result = eframe::run_native(
        "Pagrune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            *clipboard_repaint.lock().unwrap_or_else(PoisonError::into_inner) = Some(cc.egui_ctx.clone());
            zaoyu_ohos_common::fonts::install_cjk_fonts_async(cc.egui_ctx.clone());
            let mut app = PdfCraftApp::new();
            app.branding = Some(pdfcraft_ui_egui::Branding {
                name: "Pagrune",
                icon_png: ICON_PNG,
                attribution: "Pagrune is an independent HarmonyOS adaptation of PdfCraft. MIT OR Apache-2.0. Upstream contributors retain their copyrights.",
            });
            app.units = pdfcraft_ui_egui::units::Unit::system();
            if let Some(lang) = &system_cfg.language {
                app.language = lang.clone();
            }
            if let Some(json) = cc.storage.and_then(|s| s.get_string("pdfcraft")) {
                app.restore(&json);
            }
            app.enable_recovery(pdfcraft_ui_egui::RecoveryStore::new(directory.join("recovery")));
            let events = Mutex::new(events);
            let grants = Arc::clone(&grants);
            app.os_events = Some(Box::new(move || {
                let Ok(rx) = events.lock() else {
                    return Vec::new();
                };
                rx.try_iter()
                    .filter_map(|event| match event {
                        PlatformEvent::Want { uri, .. } if !uri.is_empty() => {
                            grants.resolve_want(&uri).map(|path| OsEvent::Open(vec![path.to_string_lossy().into_owned()]))
                        }
                        _ => None,
                    })
                    .collect()
            }));
            #[cfg(feature = "ohos-control")]
            {
                let client = app.attach_control(&cc.egui_ctx);
                match pdfcraft_ui_egui::control::serve(client) {
                    Ok(ep) => {
                        let control_path = directory.join("control.json");
                        let json = serde_json::json!({ "port": ep.port, "token": ep.token, "pid": std::process::id() }).to_string();
                        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
                        let written =
                            std::fs::OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(&control_path).and_then(
                                |mut file| {
                                    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
                                    std::io::Write::write_all(&mut file, json.as_bytes())
                                },
                            );
                        if let Err(e) = written {
                            log::warn!("could not write control file {}: {e}", control_path.display());
                        } else {
                            log::info!("UI control channel on 127.0.0.1:{} (connection details in {})", ep.port, control_path.display());
                        }
                    }
                    Err(e) => log::warn!("could not start UI control channel: {e}"),
                }
            }
            log::info!("Pagrune OpenHarmony workbench ready");
            Ok(Box::new(StartupApp { ready, app, restored: false }))
        }),
    );
    result.map_err(|e| e.to_string())
}

/// Restore persisted file grants asynchronously before reopening recent files so startup never blocks.
struct StartupApp {
    ready: mpsc::Receiver<()>,
    app: PdfCraftApp,
    restored: bool,
}

impl eframe::App for StartupApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.app.save(storage);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if !self.restored {
            match self.ready.try_recv() {
                Ok(()) | Err(mpsc::TryRecvError::Disconnected) => {
                    self.restored = true;
                    self.app.reopen_last_files(&[]);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(50));
                    return;
                }
            }
        }
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if self.restored {
            self.app.ui(ui, frame);
        } else {
            zaoyu_ohos_common::splash::paint_startup_splash(ui, SPLASH_PNG, "pagrune", egui::Color32::from_rgb(0x9E, 0x39, 0x46), None);
        }
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if self.restored {
            self.app.raw_input_hook(ctx, raw);
        }
    }

    fn on_exit(&mut self) {
        self.app.on_exit();
    }
}
