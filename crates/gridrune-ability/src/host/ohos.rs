//! OpenHarmony lifecycle, preferences, logging and embedded egui host.

mod clipboard;
mod files;
mod services;

use gridcraft_ui_egui::SheetApp;
use openharmony_ability::OpenHarmonyApp;
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::SystemTime,
};
use winit::platform::ohos::events::PlatformEvent;

const ICON_PNG: &[u8] = include_bytes!("../../../../branding/gridrune-128.png");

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
            let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("gridrune: {report}\n"));
        }
    }));
}

pub fn start(ability: OpenHarmonyApp) -> Result<(), String> {
    let logger = install_logger();
    install_panic_hook();
    let directory = ability
        .pref_path()
        .or_else(|| ability.base_path())
        .map(PathBuf::from)
        .ok_or("Ability did not provide an application data directory")?;
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    if let Some(logger) = logger {
        match logger.attach_dir(&directory.join("logs")) {
            Ok(path) => {
                log::info!("Gridrune {}, log file {}", env!("CARGO_PKG_VERSION"), path.display())
            }
            Err(error) => log::warn!("no log file: {error}"),
        }
    }
    let grants = Arc::new(files::Grants::new(directory.clone()));
    {
        let bg_grants = Arc::clone(&grants);
        if let Err(error) = std::thread::Builder::new().name("gridrune-grants".into()).spawn(move || bg_grants.restore()) {
            log::warn!("Could not start background grant restore; restoring inline: {error}");
            grants.restore();
        }
    }
    let system_cfg = zaoyu_ohos_common::config::read_system_config(&ability);
    // Subscribe before surface creation so launch Wants reach the first frame.
    let events = winit::platform::ohos::events::subscribe();
    let viewport = zaoyu_ohos_common::icon::apply_window_icon(
        egui::ViewportBuilder::default()
            .with_title("Gridrune")
            .with_app_id("com.richerfu.gridrune")
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true),
        ICON_PNG,
        "Gridrune",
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
        "Gridrune",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_embed_viewports(true);
            gridcraft_ui_egui::framework::install_embedded(&cc.egui_ctx, "com.richerfu.gridrune")?;
            let (services, clipboard) = services::build(&ability, &grants, &cc.egui_ctx);
            let mut sheet = SheetApp::new(gridcraft_engine::Session::new(), services);
            load_prefs(&mut sheet, &directory, &system_cfg);
            sheet.backstage = Some(gridcraft_ui_egui::backstage::Backstage::new(gridcraft_ui_egui::backstage::Page::Home));
            gridcraft_ui_egui::fonts::start_scan();
            SheetApp::setup_context_for_language(&cc.egui_ctx, sheet.ui.dark, sheet.ui.language);
            zaoyu_ohos_common::fonts::install_cjk_fonts_async(cc.egui_ctx.clone());
            log::info!("Gridrune OpenHarmony workbench ready");
            Ok(Box::new(App { sheet, clipboard, directory, events, grants, pending_paste: None }))
        }),
    )
    .map_err(|error| error.to_string())
}

#[derive(Clone, Copy)]
enum PendingPaste {
    Paste,
    FromClipboard,
}

struct App {
    sheet: SheetApp,
    clipboard: clipboard::Clipboard,
    directory: PathBuf,
    events: std::sync::mpsc::Receiver<PlatformEvent>,
    grants: Arc<files::Grants>,
    pending_paste: Option<PendingPaste>,
}

impl App {
    fn after_pass(&mut self, had_internal_clipboard: bool, journal_len_before: usize) {
        let (called_text, called_image) = self.clipboard.take_called();
        if !called_text && !called_image {
            return;
        }
        // `paste_from_clipboard` checks `paste_text` and then `paste_image`; `data.fromClipboard`
        // checks `paste_text` only. Do not replay if Frame 1 already pasted GridCraft's own
        // clipboard via `edit.paste`.
        if called_text && called_image {
            let pasted_internal = had_internal_clipboard
                && self.sheet.session.journal.len() > journal_len_before
                && self.sheet.session.journal.last().is_some_and(|(cmd, _)| cmd == "edit.paste");
            if !pasted_internal {
                self.pending_paste = Some(PendingPaste::Paste);
                self.clipboard.request();
            }
        } else if called_text {
            self.pending_paste = Some(PendingPaste::FromClipboard);
            self.clipboard.request();
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        for event in self.events.try_iter() {
            if let PlatformEvent::Want { uri, .. } = event
                && !uri.is_empty()
                && let Some(inbox) = &self.sheet.services.inbox
            {
                files::open_uri(Arc::clone(&self.grants), uri, Arc::clone(inbox), ctx.clone());
            }
        }
        // Seamless paste replay contract: keyboard Cmd/Ctrl+V delivers `Event::Paste` /
        // `Event::PasteImage` directly (never replayed). Ribbon/menu Paste calls
        // `paste_from_clipboard` (text + html + image), and Data › From Clipboard calls
        // `paste_text` only. When the single background read finishes, replay the matching entry
        // point with the snapshot held in `replay` so all hooks observe it without re-requesting.
        if let Some(snapshot) = self.clipboard.take_arrived() {
            if let Some(pending) = self.pending_paste.take() {
                self.clipboard.begin_replay(snapshot);
                match pending {
                    PendingPaste::Paste => self.sheet.paste_from_clipboard(),
                    PendingPaste::FromClipboard => self.sheet.open_dialog("fromClipboard", serde_json::json!({})),
                }
                self.clipboard.end_replay();
            }
        } else if self.pending_paste.is_some() && !self.clipboard.is_reading() {
            self.pending_paste = None;
        }
        let had_internal = self.sheet.session.clipboard.is_some();
        let journal_len = self.sheet.session.journal.len();
        self.sheet.logic(ctx);
        self.after_pass(had_internal, journal_len);
        self.sheet.close_path(ctx);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.clipboard.end_replay();
        let event_paste = input.events.iter().any(|event| matches!(event, egui::Event::Paste(_)));
        self.clipboard.set_event_paste(event_paste);
        if input.events.iter().any(|event| matches!(event, egui::Event::Copy | egui::Event::Cut)) {
            self.clipboard.invalidate();
        }
        self.sheet.raw_input_hook(ctx, input);
        self.sheet.before_input(ctx);
        for file in std::mem::take(&mut input.dropped_files) {
            if let Some(uri) = winit::platform::ohos::drag_drop::file_uri(file.path())
                && let Some(inbox) = &self.sheet.services.inbox
            {
                files::open_uri(Arc::clone(&self.grants), uri, Arc::clone(inbox), ctx.clone());
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        gridcraft_ui_egui::framework::before_ui(ui.ctx(), &*frame);
        let had_internal = self.sheet.session.clipboard.is_some();
        let journal_len = self.sheet.session.journal.len();
        self.sheet.ui(ui);
        self.after_pass(had_internal, journal_len);
        self.clipboard.set_event_paste(false);
    }

    fn on_exit(&mut self) {
        save_prefs(&self.sheet, &self.directory);
    }

    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        save_prefs(&self.sheet, &self.directory);
    }
}

fn load_prefs(sheet: &mut SheetApp, directory: &std::path::Path, system_cfg: &zaoyu_ohos_common::config::SystemConfig) {
    sheet.ui.language = system_cfg
        .language
        .as_deref()
        .and_then(gridcraft_ui_egui::i18n::Language::parse)
        .unwrap_or_else(gridcraft_ui_egui::i18n::Language::system);
    sheet.ui.dark = !matches!(system_cfg.theme, Some(zaoyu_ohos_common::config::SystemTheme::Light));
    sheet.ui.system_theme = false;
    if let Ok(bytes) = files::read_bounded(&directory.join("ui.json"), 4 * 1024 * 1024)
        && let Ok(ui) = serde_json::from_slice::<gridcraft_ui_egui::UiState>(&bytes)
    {
        let saved = serde_json::from_slice(&bytes).ok().and_then(|value| gridcraft_ui_egui::i18n::saved_language(&value));
        let language = saved.unwrap_or(sheet.ui.language);
        sheet.ui = ui.at_startup();
        sheet.ui.language = language;
    }
    if let Ok(bytes) = files::read_bounded(&directory.join("prefs.json"), 4 * 1024 * 1024)
        && let Ok(prefs) = serde_json::from_slice(&bytes)
    {
        sheet.session.prefs = prefs;
    }
}

fn save_prefs(sheet: &SheetApp, directory: &std::path::Path) {
    for (name, bytes) in
        [("ui.json", serde_json::to_vec_pretty(&sheet.ui)), ("prefs.json", serde_json::to_vec_pretty(&sheet.session.prefs))]
    {
        let result = bytes.map_err(|error| error.to_string()).and_then(|bytes| files::write_atomic(&directory.join(name), &bytes));
        if let Err(error) = result {
            log::warn!("could not save {name}: {error}");
        }
    }
}
