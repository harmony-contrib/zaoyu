//! OpenHarmony system CJK font fallback helpers (`/system/fonts/HarmonyOS_Sans_*.ttf`).
//!
//! The fonts are read from disk at most once per process (at most two files, each bounded to
//! 40 MiB), kept in a process-wide cache, and handed to egui zero-copy. Hosts should call
//! [`preload_cjk_fonts`] as early as possible (before the window exists) and
//! [`install_cjk_fonts_async`] from the eframe creator, so startup never waits on disk I/O on the
//! ArkTS UI thread.
//!
//! The fonts are installed through an egui [`FontProvider`], which sits after every configured
//! font of a family and survives later `ctx.set_fonts(...)` calls. Application fonts (including
//! icon fonts such as Phosphor/Lucide) therefore keep priority, and the CJK fallback is not lost
//! when an app replaces its font definitions after startup.

use egui::epaint::text::{FontInsert, FontPriority, FontProvider, InsertFontFamily};
use std::sync::{Arc, OnceLock};

const MAX_FONT_BYTES: u64 = 40 << 20;
/// Number of fallback files kept: SC covers GB18030 / CJK Unified Ideographs, TC adds the
/// Traditional forms. More would only duplicate large glyph sets.
const MAX_FONTS: usize = 2;
const INSTALLED_ID: &str = "zaoyu-ohos-common/cjk-provider";

/// Priority HarmonyOS system fonts providing full Simplified/Traditional Chinese and Latin coverage.
pub const PRIORITY_CJK_FONTS: &[(&str, &str)] = &[
    ("ohos-harmonyos-sans-sc", "/system/fonts/HarmonyOS_Sans_SC.ttf"),
    ("ohos-harmonyos-sans-tc", "/system/fonts/HarmonyOS_Sans_TC.ttf"),
    ("ohos-harmonyos-sans", "/system/fonts/HarmonyOS_Sans.ttf"),
    ("ohos-noto-sans-cjk", "/system/fonts/NotoSansCJK-Regular.ttc"),
];

/// One cached system CJK font. The bytes live for the whole process and are shared zero-copy.
#[derive(Clone, Copy, Debug)]
pub struct CjkFont {
    pub name: &'static str,
    pub bytes: &'static [u8],
}

static CACHE: OnceLock<Vec<CjkFont>> = OnceLock::new();

fn read_font(path: &str) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 || len > MAX_FONT_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(usize::try_from(len).ok()?);
    file.take(MAX_FONT_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (!bytes.is_empty() && bytes.len() as u64 <= MAX_FONT_BYTES).then_some(bytes)
}

fn load_from_disk() -> Vec<CjkFont> {
    let started = std::time::Instant::now();
    let mut loaded = Vec::with_capacity(MAX_FONTS);
    for &(name, path) in PRIORITY_CJK_FONTS {
        if loaded.len() >= MAX_FONTS {
            break;
        }
        if let Some(bytes) = read_font(path) {
            // Process-lifetime font cache: leaked once so egui can share it without copies.
            loaded.push(CjkFont { name, bytes: Box::leak(bytes.into_boxed_slice()) });
        }
    }
    if loaded.is_empty() {
        log::warn!("No HarmonyOS CJK fallback fonts found under /system/fonts");
    } else {
        log::info!("Loaded {} HarmonyOS CJK fallback font(s) in {:?}", loaded.len(), started.elapsed());
    }
    loaded
}

/// Read up to two priority HarmonyOS CJK fonts from `/system/fonts` (each bounded to 40 MiB),
/// stopping as soon as two are loaded. The disk is read once per process; later calls return the
/// cache. This blocks while the first read runs: never call it on the UI thread before
/// [`cached_cjk_fonts`] is `Some` (use [`install_cjk_fonts_async`] there).
pub fn load_priority_cjk_bytes() -> &'static [CjkFont] {
    CACHE.get_or_init(load_from_disk)
}

/// The cached CJK fonts, or `None` while they have not been loaded yet. Never touches disk.
pub fn cached_cjk_fonts() -> Option<&'static [CjkFont]> {
    CACHE.get().map(Vec::as_slice)
}

/// Start reading the CJK fonts on a background thread (idempotent). Call it at the top of the
/// ability's start-up so the read overlaps window and GPU creation.
pub fn preload_cjk_fonts() {
    static STARTED: OnceLock<()> = OnceLock::new();
    if CACHE.get().is_some() || STARTED.set(()).is_err() {
        return;
    }
    if let Err(error) = std::thread::Builder::new().name("zaoyu-cjk-fonts".into()).spawn(|| {
        load_priority_cjk_bytes();
    }) {
        log::warn!("Could not start background CJK font preload: {error}");
    }
}

/// egui font provider appending the cached HarmonyOS CJK fonts to the proportional and monospace
/// families, after every configured font.
struct CjkFontProvider(&'static [CjkFont]);

impl FontProvider for CjkFontProvider {
    fn fonts_for_family(&self, family: &egui::FontFamily) -> Vec<FontInsert> {
        if !matches!(family, egui::FontFamily::Proportional | egui::FontFamily::Monospace) {
            return Vec::new();
        }
        self.0
            .iter()
            .map(|font| {
                FontInsert::new(
                    font.name,
                    egui::FontData::from_static(font.bytes),
                    vec![InsertFontFamily { family: family.clone(), priority: FontPriority::Lowest }],
                )
            })
            .collect()
    }
}

/// Install `fonts` into `ctx` once per context. Returns how many fonts were installed now.
fn install_cached(ctx: &egui::Context, fonts: &'static [CjkFont]) -> usize {
    if fonts.is_empty() {
        return 0;
    }
    let id = egui::Id::unique(INSTALLED_ID);
    let first = ctx.data_mut(|data| {
        let done = data.get_temp::<bool>(id).unwrap_or(false);
        if !done {
            data.insert_temp(id, true);
        }
        !done
    });
    if !first {
        return 0;
    }
    // `add_font_provider` reloads fonts at the next pass and requests a repaint.
    ctx.add_font_provider(Arc::new(CjkFontProvider(fonts)));
    log::info!("Installed {} HarmonyOS CJK fallback font(s) into egui", fonts.len());
    fonts.len()
}

/// Install the HarmonyOS CJK fallback without blocking the calling (UI) thread.
///
/// When the fonts are already cached (see [`preload_cjk_fonts`]) they are installed immediately
/// and are active from the first frame; otherwise they are read on a background thread and
/// hot-installed followed by a repaint. Idempotent per context.
pub fn install_cjk_fonts_async(ctx: egui::Context) {
    if let Some(fonts) = cached_cjk_fonts() {
        install_cached(&ctx, fonts);
        return;
    }
    let spawned = std::thread::Builder::new().name("zaoyu-cjk-install".into()).spawn(move || {
        install_cached(&ctx, load_priority_cjk_bytes());
    });
    if let Err(error) = spawned {
        log::warn!("Could not start background CJK font install: {error}");
    }
}

/// Synchronously install the HarmonyOS CJK fallback (reads disk on the first call only).
///
/// Prefer [`install_cjk_fonts_async`] on the UI thread; this remains for hosts that run off the
/// UI thread. Idempotent per context.
pub fn install_cjk_fallback(ctx: &egui::Context) -> usize {
    install_cached(ctx, load_priority_cjk_bytes())
}

/// The first available CJK font, shared from the process-wide cache.
pub fn load_primary_cjk_font() -> Option<(&'static str, &'static [u8])> {
    load_priority_cjk_bytes().first().map(|font| (font.name, font.bytes))
}
