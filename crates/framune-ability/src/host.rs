//! HarmonyOS lifecycle and services for the pinned FigCraft editor.
#![forbid(unsafe_code)]

mod files;
mod logging;

use figcraft_engine::Session;
use figcraft_ui_egui::{DialogFuture, FigApp, Services, TextFuture, windows};
use openharmony_ability::OpenHarmonyApp;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError, mpsc},
    task::{Poll, Waker},
};
use winit::platform::ohos::{
    events::PlatformEvent,
    plugins::files::{FileDialogFilter, FileDialogOptions},
    task,
};
use zaoyu_ohos_common::clipboard::ClipboardHelper;

const ICON: &[u8] = include_bytes!("../../../branding/framune-128.png");

pub(super) fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    logging::install();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let grants = Arc::new(files::Grants::new(directory.clone()));
    grants.restore()?;
    craft_font_catalog_framune::Catalog::global().set_app_dirs(vec![PathBuf::from("/system/fonts")]);

    let mut session = Session::empty();
    if let Ok(bytes) = files::read_bounded(&directory.join("prefs.json"), 4 * 1024 * 1024) {
        match serde_json::from_slice(&bytes) {
            Ok(prefs) => session.prefs = prefs,
            Err(error) => log::warn!("Could not read Framune preferences: {error}"),
        }
    }
    session.execute("file.new", &serde_json::json!({})).map_err(|error| error.to_string())?;
    let system_lang = zaoyu_ohos_common::config::system_language(&ability);
    figcraft_ui_egui::i18n::set(&session.prefs.language, system_lang.as_deref());

    let events = winit::platform::ohos::events::subscribe();
    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Framune")
            .with_app_id("com.richerfu.framune")
            .with_min_inner_size([800.0, 500.0])
            .with_drag_and_drop(true),
        ICON,
        "Framune",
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
        "Framune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            figcraft_ui_egui::framework::install(&cc.egui_ctx)?;
            zaoyu_ohos_common::fonts::install_cjk_fallback(&cc.egui_ctx);
            let repaint = cc.egui_ctx.clone();
            if let Err(error) = std::thread::Builder::new().name("framune-fonts".into()).spawn(move || {
                figcraft_text::scan_system_fonts();
                repaint.request_repaint();
            }) {
                log::warn!("Could not start the Framune font scan: {error}");
            }
            let clipboard = ClipboardHelper::new(ability.clone());
            let host_services = HostServices {
                ability,
                clipboard,
                grants: Arc::clone(&grants),
                directory: directory.clone(),
                context: cc.egui_ctx.clone(),
            };
            let mut fig = FigApp::new(session, Box::new(host_services));
            fig.ui.home = true;
            windows::install(fig);
            log::info!("Framune {} OpenHarmony editor ready", env!("CARGO_PKG_VERSION"));
            Ok(Box::new(App { directory, title: "Framune".into(), grants, events }))
        }),
    )
    .map_err(|error| error.to_string())
}

struct HostServices {
    ability: OpenHarmonyApp,
    clipboard: ClipboardHelper,
    grants: Arc<files::Grants>,
    directory: PathBuf,
    context: egui::Context,
}

struct AsyncSlot<T> {
    result: Option<T>,
    waker: Option<Waker>,
}

impl<T> Default for AsyncSlot<T> {
    fn default() -> Self {
        Self { result: None, waker: None }
    }
}

impl HostServices {
    fn dialog(&self, options: FileDialogOptions) -> DialogFuture {
        let ability = self.ability.clone();
        let grants = Arc::clone(&self.grants);
        let repaint = self.context.clone();
        let state = Arc::new(Mutex::new(AsyncSlot::<Option<PathBuf>>::default()));
        let answer = Arc::clone(&state);
        // Both the bridge and grant activation stay off the egui thread. The future is woken
        // only when an answer arrives; it does not spin while the system picker is open.
        task::spawn(async move {
            let result = match files::pick(&ability, &grants, options).await {
                Ok(paths) => paths.into_iter().next(),
                Err(error) => {
                    log::warn!("Framune file dialog failed: {error}");
                    None
                }
            };
            let waker = {
                let mut answer = answer.lock().unwrap_or_else(PoisonError::into_inner);
                answer.result = Some(result);
                answer.waker.take()
            };
            if let Some(waker) = waker {
                waker.wake();
            }
            repaint.request_repaint();
        });
        Box::pin(std::future::poll_fn(move |context| {
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(result) = state.result.take() {
                Poll::Ready(result)
            } else {
                state.waker = Some(context.waker().clone());
                Poll::Pending
            }
        }))
    }
}

impl Services for HostServices {
    fn branding(&self) -> Option<figcraft_ui_egui::Branding> {
        Some(figcraft_ui_egui::Branding {
            name: "Framune",
            icon_png: ICON,
            attribution: "Framune · 造隅。Based on FigCraft, copyright the original contributors. MIT OR Apache-2.0; see packaged licenses.",
        })
    }

    fn pick_open(&mut self, title: &str, extensions: &[&str]) -> DialogFuture {
        self.dialog(dialog_options("open-file", title, extensions))
    }

    fn pick_save(&mut self, title: &str, name: &str, extensions: &[&str]) -> DialogFuture {
        self.dialog(dialog_options("save-file", title, extensions).suggested_name(name))
    }

    fn pick_folder(&mut self, _title: &str) -> DialogFuture {
        self.dialog(FileDialogOptions::new("open-folder"))
    }

    fn set_egui_context(&mut self, context: &egui::Context) {
        self.context = context.clone();
    }

    fn clipboard_set_text(&mut self, text: &str) {
        figcraft_ui_egui::egui_copy_text(&self.context, text);
    }

    fn clipboard_get_text(&mut self) -> Option<String> {
        self.clipboard.read_text_blocking()
    }

    fn clipboard_read_text(&mut self) -> TextFuture {
        let ability = self.ability.clone();
        let repaint = self.context.clone();
        let state = Arc::new(Mutex::new(AsyncSlot::<Result<Option<String>, ()>>::default()));
        let answer = Arc::clone(&state);
        task::spawn(async move {
            let result = match zaoyu_ohos_common::clipboard::read_text_async(&ability).await {
                Ok(text) => Ok(text),
                Err(error) => {
                    log::warn!("Framune pasteboard text read failed: {error}");
                    Err(())
                }
            };
            let waker = {
                let mut answer = answer.lock().unwrap_or_else(PoisonError::into_inner);
                answer.result = Some(result);
                answer.waker.take()
            };
            if let Some(waker) = waker {
                waker.wake();
            }
            repaint.request_repaint();
        });
        Box::pin(std::future::poll_fn(move |context| {
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(result) = state.result.take() {
                Poll::Ready(result)
            } else {
                state.waker = Some(context.waker().clone());
                Poll::Pending
            }
        }))
    }

    fn clipboard_set_png(&mut self, width: u32, height: u32, rgba: &[u8]) {
        self.clipboard.write_image(width, height, rgba.to_vec());
        figcraft_ui_egui::egui_copy_png(&self.context, width, height, rgba);
    }

    fn clipboard_get_png(&mut self) -> Option<Vec<u8>> {
        self.clipboard.read_image_png_blocking()
    }

    fn open_url(&mut self, url: &str) {
        if let Err(error) = zaoyu_ohos_common::url::open_url(&self.ability, url) {
            log::warn!("{error}");
        }
    }

    fn save_prefs(&mut self, prefs: &figcraft_engine::Prefs) {
        save_prefs(prefs, &self.directory);
    }

    fn system_dark(&self) -> Option<bool> {
        Some(zaoyu_ohos_common::config::prefers_dark(&self.ability))
    }

    fn system_language(&self) -> Option<String> {
        zaoyu_ohos_common::config::system_language(&self.ability)
    }
}

fn dialog_options(kind: &str, title: &str, extensions: &[&str]) -> FileDialogOptions {
    let options = FileDialogOptions::new(kind);
    if extensions.is_empty() { options } else { options.filters(vec![FileDialogFilter::new().name(title).pattern(extensions.join(";"))]) }
}

struct App {
    directory: PathBuf,
    title: String,
    grants: Arc<files::Grants>,
    events: mpsc::Receiver<PlatformEvent>,
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let title = windows::with_app(|fig| {
            windows::guard(fig, ctx, |fig| {
                fig.background_tick(ctx);
                fig.close_path(ctx);
            });
            fig.title()
        });
        if let Some(title) = title
            && title != self.title
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        for event in self.events.try_iter() {
            if let PlatformEvent::Want { uri, .. } = event
                && !uri.is_empty()
                && let Some(path) = self.grants.resolve_want(&uri)
            {
                raw.dropped_files.push(Arc::new(zaoyu_ohos_common::grants::DroppedPathFile(path)));
            }
        }
        if let Some(events) = windows::with_app(|fig| {
            fig.before_input(ctx);
            windows::take_input(fig, raw.viewport_id)
        }) {
            raw.events.extend(events);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        figcraft_ui_egui::framework::before_ui(&ctx, &*frame);
        let _ = windows::with_app(|fig| windows::guard(fig, &ctx, |fig| fig.ui(ui)));
    }

    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        let _ = windows::with_app(|fig| save_prefs(&fig.session.prefs, &self.directory));
    }

    fn on_exit(&mut self) {
        let _ = windows::with_app(|fig| {
            save_prefs(&fig.session.prefs, &self.directory);
            drop(std::mem::take(&mut fig.session.live));
        });
    }
}

fn save_prefs(prefs: &figcraft_engine::Prefs, directory: &Path) {
    let result = serde_json::to_vec_pretty(prefs)
        .map_err(|error| error.to_string())
        .and_then(|bytes| files::write_atomic(&directory.join("prefs.json"), &bytes));
    if let Err(error) = result {
        log::warn!("Could not save Framune preferences: {error}");
    }
}
