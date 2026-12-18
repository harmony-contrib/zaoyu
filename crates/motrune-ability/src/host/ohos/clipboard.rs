//! The pasteboard bridge shares the native plugins used by PhotoCraft and PdfCraft.

use openharmony_ability::OpenHarmonyApp;

pub fn text_service(ability: OpenHarmonyApp) -> Box<dyn Fn() -> Option<String>> {
    Box::new(move || {
        // This existing Motrune hook is synchronous. Rust runs on the native
        // Ability thread; the permission dialog is handled on ArkTS's UI thread.
        zaoyu_ohos_common::clipboard::read_text_blocking(&ability)
    })
}
