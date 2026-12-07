//! Shared OpenHarmony runtime utilities for Zaoyu ability crates.
#![forbid(unsafe_code)]

pub mod grant_io {
    use std::{
        collections::BTreeMap,
        io::{Read, Write},
        path::Path,
        sync::atomic::{AtomicU64, Ordering},
    };

    const MAX_GRANT_FILE_BYTES: u64 = 1024 * 1024;
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

    /// Write `bytes` to `path` via an exclusively created sibling temporary file and atomic rename.
    pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
        let parent = path.parent().ok_or_else(|| format!("Path {} has no parent directory", path.display()))?;
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("grant");
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".{name}.tmp-{}-{seq}", std::process::id()));
        let write_result = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp).and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        });
        if let Err(error) = write_result {
            let _ = std::fs::remove_file(&temp);
            return Err(error.to_string());
        }
        if let Err(error) = std::fs::rename(&temp, path) {
            let _ = std::fs::remove_file(&temp);
            return Err(error.to_string());
        }
        Ok(())
    }

    /// Parse persisted grant URIs (`mode` `1` read-only or `3` read-write folder) bounded to 1 MiB.
    pub fn load_grant_uris(path: &Path) -> BTreeMap<String, u32> {
        let Ok(file) = std::fs::File::open(path) else {
            return BTreeMap::new();
        };
        let mut bytes = Vec::new();
        if file.take(MAX_GRANT_FILE_BYTES + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > MAX_GRANT_FILE_BYTES {
            return BTreeMap::new();
        }
        let parsed: BTreeMap<String, u32> = serde_json::from_slice(&bytes).unwrap_or_default();
        parsed.into_iter().filter(|(_, mode)| matches!(mode, 1 | 3)).collect()
    }

    /// Persist grant URIs atomically as JSON.
    pub fn save_grant_uris(path: &Path, uris: &BTreeMap<String, u32>) -> Result<(), String> {
        let bytes = serde_json::to_vec(uris).map_err(|error| error.to_string())?;
        write_atomic(path, &bytes)
    }

    #[cfg(test)]
    mod tests {
        use super::{load_grant_uris, save_grant_uris, write_atomic};
        use std::collections::BTreeMap;

        #[test]
        fn grant_store_round_trips_filters_modes_and_bounds_size() {
            let dir = std::env::temp_dir().join(format!("zaoyu-ohos-grants-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            assert!(std::fs::create_dir_all(&dir).is_ok());

            let path = dir.join("file-grants.json");
            assert!(load_grant_uris(&path).is_empty());

            let mut input = BTreeMap::new();
            input.insert("file://docs/a.txt".into(), 1);
            input.insert("file://docs/folder".into(), 3);
            input.insert("file://docs/bogus".into(), 99);
            assert!(save_grant_uris(&path, &input).is_ok());

            let loaded = load_grant_uris(&path);
            assert_eq!(loaded.get("file://docs/a.txt"), Some(&1));
            assert_eq!(loaded.get("file://docs/folder"), Some(&3));
            assert!(!loaded.contains_key("file://docs/bogus"));

            let oversized = vec![b'a'; (1024 * 1024) + 8];
            assert!(write_atomic(&path, &oversized).is_ok());
            assert!(load_grant_uris(&path).is_empty());

            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(target_env = "ohos")]
pub mod gpu {
    use std::sync::Arc;

    /// Apply OpenHarmony WebGPU instance defaults: indirect-call validation masking, GLES fallback,
    /// and disabling GL debug functions (Maleoon stack corruption / log spam guard) independently
    /// of `WGPU_BACKEND`.
    pub fn configure_gl_instance(setup: &mut eframe::egui_wgpu::WgpuSetupCreateNew) {
        setup.instance_descriptor.flags =
            setup.instance_descriptor.flags.difference(eframe::wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL).with_env();
        if std::env::var_os("WGPU_BACKEND").is_none() {
            setup.instance_descriptor.backends = eframe::wgpu::Backends::GL;
        }
        // Huawei Maleoon GLES drivers can corrupt their stack in glPopDebugGroup, and debug
        // callbacks add synchronous logging overhead on every frame.
        if std::env::var_os("WGPU_GL_DEBUG_FNS").is_none() {
            setup.instance_descriptor.backend_options.gl.debug_fns = eframe::wgpu::GlDebugFns::Disabled;
        }
    }

    /// Apply [`configure_gl_instance`] and align adapter `required_limits` with GLES device limits.
    pub fn configure_wgpu_setup(setup: &mut eframe::egui_wgpu::WgpuSetupCreateNew) {
        configure_gl_instance(setup);
        let device_descriptor = Arc::clone(&setup.device_descriptor);
        setup.device_descriptor = Arc::new(move |adapter| {
            let mut descriptor = device_descriptor(adapter);
            let supported = adapter.limits();
            descriptor.required_limits = descriptor.required_limits.or_worse_values_from(&supported);
            descriptor.required_limits.max_texture_dimension_2d = supported.max_texture_dimension_2d;
            descriptor
        });
    }

    /// Convenience wrapper over `options.wgpu_options.wgpu_setup` for standard ability hosts.
    pub fn configure_native_options(options: &mut eframe::NativeOptions) {
        if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
            configure_wgpu_setup(setup);
        }
    }
}

#[cfg(target_env = "ohos")]
pub mod grants {
    use crate::grant_io::{load_grant_uris, save_grant_uris};
    use openharmony_ability::OpenHarmonyApp;
    use std::{
        collections::BTreeMap,
        path::{Path, PathBuf},
        sync::{Mutex, PoisonError},
    };
    use winit::platform::ohos::{
        file_access::{self, permissions},
        plugins::files::{FileDialogFilter, FileDialogOptions, FilesExt as _},
    };

    const SAVE_FOLDER_MODE: u32 = 1 | 2;
    const GRANTS_FILE: &str = "file-grants.json";

    /// Persistent URI grant store backed by `<app_dir>/file-grants.json`.
    pub struct Grants {
        directory: PathBuf,
        uris: Mutex<BTreeMap<String, u32>>,
        writable: Mutex<Vec<PathBuf>>,
    }

    impl Grants {
        pub fn new(directory: PathBuf) -> Self {
            Self { writable: Mutex::new(vec![directory.clone()]), directory, uris: Mutex::new(BTreeMap::new()) }
        }

        /// Reactivate saved grants before recent files can be opened.
        pub fn restore(&self) {
            let saved = load_grant_uris(&self.directory.join(GRANTS_FILE));
            for (uri, mode) in saved {
                let policy = permissions::PolicyInfo { uri: uri.clone(), operation_mode: mode };
                match permissions::activate_permission(&[policy]) {
                    Ok(failed) if failed.is_empty() => self.track(&uri, mode),
                    _ => log::warn!("A saved file grant is no longer available; select the file again"),
                }
            }
        }

        fn track(&self, uri: &str, mode: u32) {
            self.uris.lock().unwrap_or_else(PoisonError::into_inner).entry(uri.to_owned()).and_modify(|old| *old |= mode).or_insert(mode);
            if mode == SAVE_FOLDER_MODE
                && let Some(path) = winit::platform::ohos::drag_drop::file_path(uri).filter(|p| p.is_dir())
            {
                let mut writable = self.writable.lock().unwrap_or_else(PoisonError::into_inner);
                if !writable.contains(&path) {
                    writable.push(path);
                }
            }
        }

        /// Persist and resolve user-picked URIs. Returns early when `uris` is empty without rewriting disk state.
        pub fn persist(&self, uris: &[String], write: bool) -> Result<Vec<PathBuf>, String> {
            if uris.is_empty() {
                return Ok(Vec::new());
            }
            let paths = uris
                .iter()
                .map(|uri| winit::platform::ohos::drag_drop::file_path(uri).ok_or_else(|| "Cannot resolve selected URI".to_owned()))
                .collect::<Result<Vec<_>, _>>()?;
            // Avoid redundant file policies inside an explicitly selected writable folder.
            let individual: Vec<String> =
                uris.iter().zip(&paths).filter(|(_, path)| !self.can_save(path)).map(|(uri, _)| uri.clone()).collect();
            file_access::persist_paths(&individual, write)?;
            let mode = if write { SAVE_FOLDER_MODE } else { 1 };
            for uri in &individual {
                self.track(uri, mode);
            }
            let guard = self.uris.lock().unwrap_or_else(PoisonError::into_inner);
            save_grant_uris(&self.directory.join(GRANTS_FILE), &guard)?;
            Ok(paths)
        }

        pub fn can_save(&self, path: &Path) -> bool {
            if path.components().any(|component| matches!(component, std::path::Component::ParentDir)) {
                return false;
            }
            path.parent().is_some_and(|parent| {
                self.writable.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|dir| parent.starts_with(dir))
            })
        }

        /// Ensure the containing folder of `path` is writable (atomic sibling saves need directory write permission).
        /// Returns `Ok(false)` when the user cancels the folder grant dialog.
        pub async fn authorize_save(&self, app: &OpenHarmonyApp, path: &Path) -> Result<bool, String> {
            if self.can_save(path) {
                return Ok(true);
            }
            let parent = path.parent().ok_or("The save path has no containing folder")?;
            let uri = winit::platform::ohos::drag_drop::file_uri(parent).ok_or("Cannot resolve the save folder URI")?;
            let response =
                app.show_file_dialog(FileDialogOptions::new("open-folder").default_location(uri)).await.map_err(|e| e.to_string())?;
            let Some(selected) = response.files.first() else { return Ok(false) };
            if winit::platform::ohos::drag_drop::file_path(selected).as_deref() != Some(parent) {
                return Err(format!("Select {} to save this file safely, or use Save As to choose another location", parent.display()));
            }
            self.persist(&response.files, true)?;
            Ok(true)
        }
    }

    /// Build file-type filters prioritizing the extension of `name`, plus an all-files catch-all.
    pub fn save_filters(name: &str) -> Vec<FileDialogFilter> {
        let mut filters = Vec::new();
        if let Some(ext) = Path::new(name).extension().and_then(|ext| ext.to_str()).filter(|ext| !ext.is_empty()) {
            filters.push(FileDialogFilter::new().name(format!("*.{ext}")).pattern(ext));
        }
        filters.push(FileDialogFilter::new().name("All files").pattern("*"));
        filters
    }

    /// Attach `dir` as `default_location` on `options` when its URI can be resolved.
    pub fn with_dir(options: FileDialogOptions, dir: &Path) -> FileDialogOptions {
        if dir.as_os_str().is_empty() {
            return options;
        }
        match winit::platform::ohos::drag_drop::file_uri(dir) {
            Some(uri) => options.default_location(uri),
            None => options,
        }
    }
}
