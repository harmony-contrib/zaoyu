//! Non-blocking OpenHarmony pasteboard bridge for EffectCraft's synchronous `clipboard_text` hook.

use zaoyu_ohos_common::clipboard::AsyncClipboard;

/// Synchronous hook adapter backed by [`AsyncClipboard`]. On a cache miss it starts one
/// deduplicated background read and returns `None` immediately; `runtime.rs` handles arrival by
/// delivering `Event::Paste` to text fields or invoking `edit.pasteSvg` for SVG markup.
pub fn text_service(clipboard: AsyncClipboard) -> Box<dyn Fn() -> Option<String>> {
    Box::new(move || clipboard.text())
}
