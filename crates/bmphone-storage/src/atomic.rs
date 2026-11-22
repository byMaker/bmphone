//! MODULE_CONTRACT: Crash-safe atomic file persistence helper (`write_atomic_bytes`, `read_json_or_default`).
//! INVARIANTS: Writes to a sibling `.tmp.<pid>.<nonce>` file in the target directory, flushes file buffers via `sync_all`, and renames atomically over the destination path so readers never observe truncated JSON.
//! SAFETY_AND_RT: Blocking filesystem I/O; must never be called from real-time audio threads or `eframe::App::update`.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::error::StorageError;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Atomically writes `bytes` to `target_path` via a sibling temporary file and `fs::rename`.
pub fn write_atomic_bytes(target_path: &Path, bytes: &[u8]) -> Result<(), StorageError> {
    let parent = target_path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source| StorageError::Io {
        path: parent.to_path_buf(),
        source,
    })?;

    let file_stem = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("bmphone-data");
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_path = parent.join(format!(".{file_stem}.tmp.{pid}.{seq}"));

    let write_res = (|| -> Result<(), std::io::Error> {
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(StorageError::Io {
            path: tmp_path,
            source,
        });
    }

    if let Err(source) = fs::rename(&tmp_path, target_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(StorageError::Io {
            path: target_path.to_path_buf(),
            source,
        });
    }

    if let Ok(dir_file) = File::open(parent) {
        let _ = dir_file.sync_all();
    }

    Ok(())
}

/// Atomically serializes `value` as pretty-printed UTF-8 JSON to `target_path`.
pub fn write_json_atomic<T: Serialize>(target_path: &Path, value: &T) -> Result<(), StorageError> {
    let mut payload = serde_json::to_vec_pretty(value).map_err(|source| StorageError::Json {
        path: target_path.to_path_buf(),
        source,
    })?;
    payload.push(b'\n');
    write_atomic_bytes(target_path, &payload)
}

/// Atomically serializes `value` as compact UTF-8 JSON to `target_path` (optimized for large `recents.json` rings).
pub fn write_json_compact_atomic<T: Serialize>(
    target_path: &Path,
    value: &T,
) -> Result<(), StorageError> {
    let mut payload = serde_json::to_vec(value).map_err(|source| StorageError::Json {
        path: target_path.to_path_buf(),
        source,
    })?;
    payload.push(b'\n');
    write_atomic_bytes(target_path, &payload)
}

/// Reads and deserializes JSON from `target_path`, returning `T::default()` if the file does not yet exist.
pub fn read_json_or_default<T: DeserializeOwned + Default>(
    target_path: &Path,
) -> Result<T, StorageError> {
    if !target_path.exists() {
        return Ok(T::default());
    }
    let bytes = fs::read(target_path).map_err(|source| StorageError::Io {
        path: target_path.to_path_buf(),
        source,
    })?;
    serde_json::from_slice(&bytes).map_err(|source| StorageError::Json {
        path: target_path.to_path_buf(),
        source,
    })
}
