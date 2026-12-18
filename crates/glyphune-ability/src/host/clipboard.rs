//! Native HarmonyOS pasteboard backend for Glyphune (`fontcraft::craft::platform::clipboard`).

use fontcraft::craft::platform::clipboard::{ClipboardBackend, ClipboardError, ClipboardImage, Flavor, RGBA8};
use openharmony_ability::OpenHarmonyApp;
use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicUsize, Ordering},
};
use winit::platform::ohos::{
    plugins::{
        clipboard::{ClipboardClient, ClipboardMimeContent},
        permission::PermissionExt as _,
    },
    task::CommandQueue,
};

pub(super) struct OhosClipboard {
    ability: OpenHarmonyApp,
    commands: Arc<CommandQueue>,
    revision: Arc<Mutex<Option<u32>>>,
    pending: Arc<AtomicUsize>,
}

impl OhosClipboard {
    pub(super) fn new(ability: OpenHarmonyApp) -> Self {
        Self { ability, commands: Arc::default(), revision: Arc::default(), pending: Arc::default() }
    }
}

fn revision(ability: &OpenHarmonyApp) -> Option<u32> {
    ClipboardClient::new(ability).ok()?.revision().ok()
}

fn read_mime(ability: &OpenHarmonyApp, mimes: &[&str], limit: u64) -> Result<Option<Flavor>, ClipboardError> {
    let response = pollster::block_on(async {
        ability.request_permission("ohos.permission.READ_PASTEBOARD").await.map_err(|e| e.to_string())?;
        let client = ClipboardClient::new(ability).map_err(|e| e.to_string())?;
        let requested = mimes.iter().map(|mime| (*mime).to_owned()).collect();
        client.read_mime(requested, false).await.map_err(|e| e.to_string())
    })
    .map_err(ClipboardError::Other)?;
    for &mime in mimes {
        if let Some(content) =
            response.contents.iter().find(|item| item.mime == mime || (mime == "image/*" && item.mime.starts_with("image/")))
        {
            if content.data.len() as u64 > limit {
                return Err(ClipboardError::TooLarge { limit });
            }
            return Ok(Some(Flavor::new(mime.to_owned(), content.data.clone())));
        }
    }
    Ok(None)
}

impl ClipboardBackend for OhosClipboard {
    fn write(&mut self, flavors: &[Flavor]) -> Result<usize, ClipboardError> {
        let contents = flavors.iter().map(|f| ClipboardMimeContent { mime: f.mime.to_string(), data: f.data.clone() }).collect();
        let (ability, revision_slot, pending) = (self.ability.clone(), Arc::clone(&self.revision), Arc::clone(&self.pending));
        pending.fetch_add(1, Ordering::SeqCst);
        *self.revision.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.commands.push(async move {
            let result = async { ClipboardClient::new(&ability)?.write_mime(contents).await }.await;
            match result {
                Ok(()) => *revision_slot.lock().unwrap_or_else(PoisonError::into_inner) = revision(&ability),
                Err(error) => log::warn!("OHOS pasteboard write failed: {error}"),
            }
            pending.fetch_sub(1, Ordering::SeqCst);
        });
        Ok(0)
    }

    fn owns(&mut self) -> Option<bool> {
        Some(
            self.pending.load(Ordering::SeqCst) > 0
                || self.revision.lock().unwrap_or_else(PoisonError::into_inner).is_some_and(|ours| Some(ours) == revision(&self.ability)),
        )
    }

    fn read(&mut self, mimes: &[&str], limit: u64) -> Result<Option<Flavor>, ClipboardError> {
        read_mime(&self.ability, mimes, limit)
    }

    fn read_image(&mut self, limit: u64) -> Result<Option<ClipboardImage>, ClipboardError> {
        Ok(read_mime(&self.ability, &[RGBA8], limit)?.and_then(|flavor| flavor.rgba8_image()))
    }

    fn read_files(&mut self, limit: usize) -> Result<Option<Vec<std::path::PathBuf>>, ClipboardError> {
        let Some(uris) = read_mime(&self.ability, &["text/uri-list"], 4 << 20)? else { return Ok(None) };
        let text = std::str::from_utf8(&uris.data).map_err(|e| ClipboardError::Other(e.to_string()))?;
        let paths: Vec<_> =
            text.lines().filter_map(|uri| winit::platform::ohos::drag_drop::file_path(uri.trim())).take(limit.saturating_add(1)).collect();
        if paths.len() > limit {
            return Err(ClipboardError::TooLarge { limit: limit as u64 });
        }
        Ok(Some(paths))
    }

    fn has(&mut self, mimes: &[&str]) -> bool {
        pollster::block_on(async {
            let client = ClipboardClient::new(&self.ability).ok()?;
            let response = client.read_mime(Vec::new(), true).await.ok()?;
            Some(
                response
                    .available
                    .iter()
                    .any(|available| mimes.iter().any(|mime| available == mime || *mime == "image/*" && available.starts_with("image/"))),
            )
        })
        .unwrap_or(false)
    }
}
