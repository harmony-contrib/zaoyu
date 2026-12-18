//! OpenHarmony system CJK font fallback helpers (`/system/fonts/HarmonyOS_Sans_*.ttf`).

use std::sync::Arc;

const MAX_FONT_BYTES: usize = 40 << 20;

/// Priority HarmonyOS system fonts providing full Simplified/Traditional Chinese and Latin coverage.
pub const PRIORITY_CJK_FONTS: &[(&str, &str)] = &[
    ("ohos-harmonyos-sans-sc", "/system/fonts/HarmonyOS_Sans_SC.ttf"),
    ("ohos-harmonyos-sans-tc", "/system/fonts/HarmonyOS_Sans_TC.ttf"),
    ("ohos-harmonyos-sans", "/system/fonts/HarmonyOS_Sans.ttf"),
    ("ohos-noto-sans-cjk", "/system/fonts/NotoSansCJK-Regular.ttc"),
];

/// Read all present priority HarmonyOS CJK fonts from `/system/fonts` (each bounded to 40 MiB).
pub fn load_priority_cjk_bytes() -> Vec<(&'static str, Vec<u8>)> {
    let mut loaded = Vec::new();
    for &(name, path) in PRIORITY_CJK_FONTS {
        let Ok(meta) = std::fs::metadata(path) else { continue };
        if meta.len() == 0 || meta.len() as usize > MAX_FONT_BYTES {
            continue;
        }
        if let Ok(bytes) = std::fs::read(path)
            && !bytes.is_empty()
            && bytes.len() <= MAX_FONT_BYTES
        {
            loaded.push((name, bytes));
        }
    }
    loaded
}

/// Append HarmonyOS system CJK fonts as lowest-priority fallbacks in `ctx` without replacing
/// any application-installed primary fonts. Idempotent across repeated calls.
pub fn install_cjk_fallback(ctx: &egui::Context) -> usize {
    use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};

    let mut installed = 0usize;
    for (name, bytes) in load_priority_cjk_bytes() {
        let insert = FontInsert::new(
            name,
            egui::FontData::from_owned(bytes),
            vec![
                InsertFontFamily { family: egui::FontFamily::Proportional, priority: FontPriority::Lowest },
                InsertFontFamily { family: egui::FontFamily::Monospace, priority: FontPriority::Lowest },
            ],
        );
        ctx.add_font(insert);
        installed += 1;
        // HarmonyOS_Sans_SC already covers full GB18030/CJK Unified Ideographs; stop after first
        // SC+TC pair to avoid unnecessarily duplicating huge font atlases in GPU memory.
        if installed >= 2 {
            break;
        }
    }
    if installed == 0 {
        log::warn!("No HarmonyOS CJK fallback fonts found under /system/fonts");
    } else {
        log::info!("Installed {installed} HarmonyOS CJK fallback font(s) into egui");
    }
    installed
}

/// Install a single shared `Arc<[u8]>` copy of the first available CJK font into `ctx` if desired.
pub fn load_primary_cjk_font() -> Option<(&'static str, Arc<[u8]>)> {
    load_priority_cjk_bytes().into_iter().next().map(|(name, bytes)| (name, Arc::from(bytes)))
}
