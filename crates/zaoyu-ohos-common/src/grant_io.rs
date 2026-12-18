//! Persistent URI grant file serialization helpers.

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
