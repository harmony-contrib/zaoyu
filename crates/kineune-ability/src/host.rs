//! HarmonyOS lifecycle and services for the pinned AniCraft vector animation studio.
#![forbid(unsafe_code)]

use anicraft::{AnicraftApp, Branding, ClipboardImage, FileDialogAnswer, FileDialogRequest, Services};
use openharmony_ability::OpenHarmonyApp;
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};
use winit::platform::ohos::{
    events::PlatformEvent,
    plugins::files::{FileDialogFilter, FileDialogOptions, FilesExt as _},
    task,
};
use zaoyu_ohos_common::{
    clipboard::{READY_TTL, png_from_content, read_content_async},
    config::SystemTheme,
    grants::{Grants, save_filters, with_dir},
};

const ICON_PNG: &[u8] = include_bytes!("../../../branding/kineune-128.png");
const MAX_CLIPBOARD_IMAGE_SIDE: u32 = 16_384;

pub(super) fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    install_logger();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|error| format!("Cannot create Kineune data directory: {error}"))?;
    anicraft::set_data_dir(directory.clone());

    let system_cfg = zaoyu_ohos_common::config::read_system_config(&ability);
    let system_dark = system_cfg.theme.map(|theme| theme == SystemTheme::Dark);
    anicraft::set_system_dark_mode(system_dark);
    anicraft::set_system_locale(system_cfg.language.clone());

    let grants = Arc::new(Grants::new(directory.clone()));
    if let Err(error) = grants.restore_async("kineune-grants") {
        log::warn!("Could not start background grant restore; restoring inline: {error}");
        grants.restore();
    }
    let dialog_ability = ability.clone();
    let url_ability = ability.clone();
    let clip_ability = ability.clone();
    let events = winit::platform::ohos::events::subscribe();

    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Kineune")
            .with_app_id("com.richerfu.kineune")
            .with_min_inner_size([960.0, 600.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Kineune",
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
    zaoyu_ohos_common::fonts::preload_cjk_fonts();
    zaoyu_ohos_common::gpu::configure_native_options(&mut options);
    eframe::run_native(
        "Kineune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            let clipboard = Pasteboard::new(clip_ability, cc.egui_ctx.clone());
            let clip_text = clipboard.clone();
            let clip_image = clipboard.clone();
            let services = Services {
                branding: Some(Branding {
                    name: "Kineune",
                    icon_png: ICON_PNG,
                    attribution: "Kineune · 造隅。Based on AniCraft, copyright the original contributors. MIT OR Apache-2.0; see packaged licenses.",
                }),
                data_dir: Some(directory.clone()),
                file_dialog: Some(file_dialog_service(dialog_ability, Arc::clone(&grants), cc.egui_ctx.clone())),
                clipboard_text: Some(Box::new(move || clip_text.read_text())),
                clipboard_image: Some(Box::new(move || clip_image.read_image())),
                open_url: Some(Box::new(move |url| zaoyu_ohos_common::url::open_url(&url_ability, url))),
                open_file: None,
                at_exit: Some(Box::new(|| log::logger().flush())),
            };
            let session = anicraft::default_session();
            let mut app = AnicraftApp::new_with_services(cc, session, services);
            app.set_system_dark_mode(&cc.egui_ctx, system_dark);
            app.set_system_locale(&cc.egui_ctx, system_cfg.language.as_deref());
            zaoyu_ohos_common::fonts::install_cjk_fonts_async(cc.egui_ctx.clone());
            log::info!("Kineune {} OpenHarmony workbench ready", env!("CARGO_PKG_VERSION"));
            Ok(Box::new(App { app, clipboard, grants, events }))
        }),
    )
    .map_err(|error| format!("Kineune event loop failed: {error}"))
}

fn dialog_filters(label: &str, extensions: &[String]) -> Vec<FileDialogFilter> {
    let mut filters = Vec::new();
    if !extensions.is_empty() {
        let name = if label.trim().is_empty() { "Supported files" } else { label };
        filters.push(FileDialogFilter::new().name(name).pattern(extensions.join(";")));
    }
    filters.push(FileDialogFilter::new().name("All files").pattern("*"));
    filters
}

fn file_dialog_service(
    ability: OpenHarmonyApp,
    grants: Arc<Grants>,
    ctx: egui::Context,
) -> Box<dyn Fn(FileDialogRequest) -> mpsc::Receiver<FileDialogAnswer>> {
    Box::new(move |request| {
        let (tx, rx) = mpsc::channel();
        let app = ability.clone();
        let grants = Arc::clone(&grants);
        let ctx = ctx.clone();
        task::spawn(async move {
            let result: FileDialogAnswer = async {
                match request {
                    FileDialogRequest::Open { filter_label, extensions, .. } => {
                        let options = FileDialogOptions::new("open-file").filters(dialog_filters(&filter_label, &extensions));
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        Ok(grants.persist(&response.files, false)?.into_iter().next())
                    }
                    FileDialogRequest::Save { filter_label, extensions, default_name, default_dir, .. } => {
                        let file_name = if default_name.trim().is_empty() { "animation.anicraft".to_owned() } else { default_name };
                        let filters =
                            if extensions.is_empty() { save_filters(&file_name) } else { dialog_filters(&filter_label, &extensions) };
                        let mut options = FileDialogOptions::new("save-file").filters(filters).suggested_name(file_name);
                        if let Some(dir) = default_dir.as_deref() {
                            options = with_dir(options, dir);
                        }
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        let Some(uri) = response.files.first() else { return Ok(None) };
                        let path = winit::platform::ohos::drag_drop::file_path(uri).ok_or("Cannot resolve selected save URI")?;
                        if !grants.authorize_save(&app, &path).await? {
                            return Ok(None);
                        }
                        Ok(Some(path))
                    }
                    FileDialogRequest::Folder { .. } => {
                        let options = FileDialogOptions::new("open-folder");
                        let response = app.show_file_dialog(options).await.map_err(|error| error.to_string())?;
                        Ok(grants.persist(&response.files, true)?.into_iter().next())
                    }
                }
            }
            .await;
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        rx
    })
}

fn install_logger() {
    let spec = std::env::var("RUST_LOG").ok().filter(|value| !value.trim().is_empty());
    let filter =
        ohos_hilog_binding::log::FilterBuilder::new().parse(spec.as_deref().unwrap_or("warn,anicraft=info,kineune_ability=info")).build();
    ohos_hilog_binding::log::init_once(
        ohos_hilog_binding::log::Config::default().with_tag("Kineune").with_max_level(log::LevelFilter::Trace).with_filter(filter).format(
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

#[derive(Default)]
struct PasteboardState {
    ready: Option<(Instant, Option<ClipboardImage>, Option<String>)>,
}

struct PasteboardInner {
    ability: OpenHarmonyApp,
    ctx: egui::Context,
    state: Mutex<PasteboardState>,
    in_flight: AtomicBool,
    arrived: AtomicBool,
}

impl PasteboardInner {
    fn state(&self) -> std::sync::MutexGuard<'_, PasteboardState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn finish_error(&self, error: String) {
        log::warn!("OHOS pasteboard read failed: {error}");
        self.in_flight.store(false, Ordering::Release);
        self.ctx.request_repaint();
    }
}

#[derive(Clone)]
struct Pasteboard {
    inner: Arc<PasteboardInner>,
}

impl Pasteboard {
    fn new(ability: OpenHarmonyApp, ctx: egui::Context) -> Self {
        Self {
            inner: Arc::new(PasteboardInner {
                ability,
                ctx,
                state: Mutex::new(PasteboardState::default()),
                in_flight: AtomicBool::new(false),
                arrived: AtomicBool::new(false),
            }),
        }
    }

    fn read_text(&self) -> Option<String> {
        // AniCraft calls `clipboard_text` (to check for its own copy note) and then
        // `clipboard_image` inside `paste_from_system`. Start one deduplicated async read on a
        // miss; when an external image arrives, the host calls `AnicraftApp::paste_image` directly
        // so internal artwork is never pasted a second time.
        self.request();
        None
    }

    fn read_image(&self) -> Option<ClipboardImage> {
        self.request();
        None
    }

    fn invalidate(&self) {
        self.inner.state().ready = None;
    }

    fn request(&self) {
        if self.inner.in_flight.swap(true, Ordering::AcqRel) {
            return;
        }
        let inner = Arc::clone(&self.inner);
        task::spawn(async move {
            let content = match read_content_async(&inner.ability).await {
                Ok(content) => content,
                Err(error) => {
                    inner.finish_error(error);
                    return;
                }
            };
            let decode_inner = Arc::clone(&inner);
            let spawned = std::thread::Builder::new().name("kineune-clip-decode".into()).spawn(move || {
                let image = png_from_content(&content).and_then(|png| decode_clipboard_image(&png));
                let mut state = decode_inner.state();
                state.ready = Some((Instant::now(), image, content.text));
                decode_inner.arrived.store(true, Ordering::Release);
                drop(state);
                decode_inner.in_flight.store(false, Ordering::Release);
                decode_inner.ctx.request_repaint();
            });
            if let Err(error) = spawned {
                inner.finish_error(format!("Could not decode pasteboard image: {error}"));
            }
        });
    }

    fn take_arrived(&self) -> Option<(Option<ClipboardImage>, Option<String>)> {
        if !self.inner.arrived.swap(false, Ordering::AcqRel) {
            return None;
        }
        let (at, image, text) = self.inner.state().ready.take()?;
        (at.elapsed() <= READY_TTL).then_some((image, text))
    }
}

fn decode_clipboard_image(png: &[u8]) -> Option<ClipboardImage> {
    let icon = eframe::icon_data::from_png_bytes(png).ok()?;
    let expected = usize::try_from(u64::from(icon.width) * u64::from(icon.height) * 4).ok()?;
    (icon.width > 0
        && icon.height > 0
        && icon.width <= MAX_CLIPBOARD_IMAGE_SIDE
        && icon.height <= MAX_CLIPBOARD_IMAGE_SIDE
        && icon.rgba.len() == expected)
        .then_some(ClipboardImage { width: icon.width, height: icon.height, rgba: icon.rgba })
}

struct App {
    app: AnicraftApp,
    clipboard: Pasteboard,
    grants: Arc<Grants>,
    events: mpsc::Receiver<PlatformEvent>,
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if raw.events.iter().any(|event| matches!(event, egui::Event::Copy | egui::Event::Cut)) {
            self.clipboard.invalidate();
        }
        self.app.raw_input_hook(ctx, raw);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let opened = zaoyu_ohos_common::grants::drain_want_paths(&self.events, &self.grants);
        if !opened.is_empty() {
            self.app.open_files(opened);
        }
        // Seamless paste replay contract: AniCraft calls `clipboard_text` then `clipboard_image`
        // only from `paste_from_system` (`edit.paste` / `edit.paste_in_place` / swallowed Cmd+V).
        // Frame 1 falls through to internal clipboard artwork when empty; on arrival we only call
        // the public `paste_image` API when the pasteboard holds a picture that is not AniCraft's
        // own copy marker, so internal artwork is never pasted twice.
        if let Some((Some(image), text)) = self.clipboard.take_arrived() {
            let own = !self.app.s.clipboard.is_empty() && text.as_deref().is_some_and(|t| t == "Copied from AniCraft");
            if !own {
                self.app.paste_image(&image);
            }
        }
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
    }

    fn on_exit(&mut self) {
        self.app.on_exit();
    }
}
