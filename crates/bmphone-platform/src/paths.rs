//! MODULE_CONTRACT: Portable application directory resolution (`AppPaths`) backed by `directories::ProjectDirs`.
//! INVARIANTS: Uses `std::path::PathBuf` exclusively without hardcoded OS path separators.
//! SAFETY_AND_RT: Pure path construction; safe to call during startup initialization.

use std::path::PathBuf;

use directories::ProjectDirs;

/// Resolved configuration, data, and cache directories for `bmphone`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl AppPaths {
    /// Resolves standard user directories (`~/.config/bmphone`, `~/.local/share/bmphone`, `~/.cache/bmphone` on Linux).
    pub fn discover() -> Option<Self> {
        let proj = ProjectDirs::from("com", "bymaker", "bmphone")?;
        Some(Self {
            config_dir: proj.config_dir().to_path_buf(),
            data_dir: proj.data_dir().to_path_buf(),
            cache_dir: proj.cache_dir().to_path_buf(),
        })
    }

    /// Constructs isolated paths under `base` for deterministic tests or portable runs.
    pub fn under_root(base: impl Into<PathBuf>) -> Self {
        let base = base.into();
        Self {
            config_dir: base.join("config"),
            data_dir: base.join("data"),
            cache_dir: base.join("cache"),
        }
    }
}
