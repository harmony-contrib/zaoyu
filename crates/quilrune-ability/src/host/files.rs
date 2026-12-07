//! OpenHarmony file picker grant store and atomic I/O helpers for Quilrune.

use openharmony_ability::OpenHarmonyApp;
use std::path::Path;
pub use zaoyu_ohos_common::grants::Grants;

pub(super) fn read_picked(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| error.to_string())
}

pub(super) fn write_picked(path: &Path, bytes: &[u8]) -> Result<(), String> {
    zaoyu_ohos_common::grant_io::write_atomic(path, bytes)
}

pub(super) fn authorize_write(_: &OpenHarmonyApp, grants: &Grants, path: &Path) -> Result<(), String> {
    if grants.can_save(path) { Ok(()) } else { Err(format!("No write grant for {}", path.display())) }
}
