//! MODULE_CONTRACT: Typed error definitions for atomic storage, JSON serialization, and profile validation.
//! INVARIANTS: Never embeds credential material in error messages.
//! SAFETY_AND_RT: Safe error value types implementing `std::error::Error`; non-allocating display formatting where possible.

use std::fmt;
use std::path::PathBuf;

/// Errors returned by [`crate::StorageManager`] and model validation routines.
#[derive(Debug)]
pub enum StorageError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Json {
        path: PathBuf,
        source: serde_json::Error,
    },
    Validation(String),
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "storage I/O error at '{}': {source}", path.display())
            }
            Self::Json { path, source } => {
                write!(
                    f,
                    "storage JSON parse error at '{}': {source}",
                    path.display()
                )
            }
            Self::Validation(msg) => write!(f, "configuration validation error: {msg}"),
        }
    }
}

impl std::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Json { source, .. } => Some(source),
            Self::Validation(_) => None,
        }
    }
}
