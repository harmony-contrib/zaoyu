//! Shared OpenHarmony `ClipboardClient` helpers for non-blocking writes and permission-gated reads.

use openharmony_ability::OpenHarmonyApp;
use std::sync::Arc;
use winit::platform::ohos::{
    drag_drop,
    plugins::{
        clipboard::{ClipboardClient, ClipboardContent, ClipboardMimeContent},
        permission::PermissionExt as _,
    },
    task::CommandQueue,
};

const MAX_CLIPBOARD_BYTES: usize = 16 * 1024 * 1024;
const MAX_IMAGE_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Ordered asynchronous OpenHarmony pasteboard helper.
#[derive(Clone)]
pub struct ClipboardHelper {
    ability: OpenHarmonyApp,
    commands: Arc<CommandQueue>,
}

impl ClipboardHelper {
    pub fn new(ability: OpenHarmonyApp) -> Self {
        Self { ability, commands: Arc::default() }
    }

    pub fn ability(&self) -> &OpenHarmonyApp {
        &self.ability
    }

    /// Return the native pasteboard change counter when available (API 18+).
    pub fn revision(&self) -> Option<u32> {
        revision(&self.ability)
    }

    /// Write plain text to the system pasteboard asynchronously without blocking the UI thread.
    pub fn write_text(&self, text: String) {
        let ability = self.ability.clone();
        self.commands.push(async move {
            let contents = vec![ClipboardMimeContent { mime: "text/plain".into(), data: text.into_bytes() }];
            let result = async { ClipboardClient::new(&ability)?.write_mime(contents).await }.await;
            if let Err(error) = result {
                log::warn!("OHOS pasteboard text write failed: {error}");
            }
        });
    }

    /// Write an RGBA8 image to the system pasteboard asynchronously.
    pub fn write_image(&self, width: u32, height: u32, rgba: Vec<u8>) {
        let ability = self.ability.clone();
        self.commands.push(async move {
            let result = async { ClipboardClient::new(&ability)?.write_image(&rgba, width, height).await }.await;
            if let Err(error) = result {
                log::warn!("OHOS pasteboard image write failed: {error}");
            }
        });
    }

    /// Write multiple MIME representations (bounded to 16 MiB) asynchronously.
    pub fn write_mime(&self, contents: Vec<ClipboardMimeContent>) -> Result<(), String> {
        let total = contents.iter().try_fold(0usize, |acc, item| acc.checked_add(item.data.len()));
        if total.is_none_or(|len| len > MAX_CLIPBOARD_BYTES) {
            return Err("Clipboard content exceeds 16 MB".into());
        }
        let ability = self.ability.clone();
        self.commands.push(async move {
            let result = async { ClipboardClient::new(&ability)?.write_mime(contents).await }.await;
            if let Err(error) = result {
                log::warn!("OHOS pasteboard write failed: {error}");
            }
        });
        Ok(())
    }

    /// Synchronously read plain text for legacy synchronous clipboard hooks.
    pub fn read_text_blocking(&self) -> Option<String> {
        read_text_blocking(&self.ability)
    }

    /// Synchronously read PNG image bytes (direct PNG or image file URI) for synchronous hooks.
    pub fn read_image_png_blocking(&self) -> Option<Vec<u8>> {
        read_image_png_blocking(&self.ability)
    }
}

/// Return the native pasteboard change counter when available (API 18+).
pub fn revision(ability: &OpenHarmonyApp) -> Option<u32> {
    ClipboardClient::new(ability).ok()?.revision().ok()
}

/// Request `ohos.permission.READ_PASTEBOARD` and read plain text asynchronously.
pub async fn read_text_async(ability: &OpenHarmonyApp) -> Result<Option<String>, String> {
    ability.request_permission("ohos.permission.READ_PASTEBOARD").await.map_err(|error| error.to_string())?;
    ClipboardClient::new(ability).map_err(|error| error.to_string())?.read_text().await.map_err(|error| error.to_string())
}

/// Request `ohos.permission.READ_PASTEBOARD` and read text, PNG image, and file URIs asynchronously.
pub async fn read_content_async(ability: &OpenHarmonyApp) -> Result<ClipboardContent, String> {
    ability.request_permission("ohos.permission.READ_PASTEBOARD").await.map_err(|error| error.to_string())?;
    ClipboardClient::new(ability).map_err(|error| error.to_string())?.read_content().await.map_err(|error| error.to_string())
}

/// Synchronously read plain text via `pollster::block_on` (safe on the Rust native thread).
pub fn read_text_blocking(ability: &OpenHarmonyApp) -> Option<String> {
    match pollster::block_on(read_text_async(ability)) {
        Ok(text) => text,
        Err(error) => {
            log::warn!("OHOS pasteboard read failed: {error}");
            None
        }
    }
}

/// Synchronously read PNG bytes or an image file referenced by URI from the pasteboard.
pub fn read_image_png_blocking(ability: &OpenHarmonyApp) -> Option<Vec<u8>> {
    let contents = match pollster::block_on(read_content_async(ability)) {
        Ok(contents) => contents,
        Err(error) => {
            log::warn!("OHOS pasteboard image read failed: {error}");
            return None;
        }
    };
    if let Some(png) = contents.png {
        return Some(png);
    }
    contents.uris.iter().filter_map(|uri| drag_drop::file_path(uri)).find_map(|path| {
        let len = std::fs::metadata(&path).ok()?.len();
        if len == 0 || len > MAX_IMAGE_FILE_BYTES {
            return None;
        }
        std::fs::read(path).ok()
    })
}
