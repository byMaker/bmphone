//! MODULE_CONTRACT: Atomic JSON persistence and zero-secret domain models for SIP account profiles, contacts directory, call history, audio/visualizer settings, and Black-Box call traces.
//! INVARIANTS: `#![forbid(unsafe_code)]`; SIP passwords, TLS private keys, and auth tokens are never stored in any struct or file managed by this crate; all writes use atomic temp-file write + `sync_all` + `fs::rename`.
//! SAFETY_AND_RT: File I/O is synchronous and strictly isolated from real-time `cpal` audio callbacks and immediate-mode UI render loops; zero `.unwrap()`/`.expect()` in production paths.

#![forbid(unsafe_code)]

pub mod atomic;
pub mod error;
pub mod models;
pub mod store;

pub use error::StorageError;
pub use models::{
    AccountId, AccountProfile, AppPreferences, AudioPreferences, CallDirectionRecord,
    CallHistoryEntry, CallOutcomeRecord, CodecChoice, ContactEntry, ContactId, DtmfMode,
    RecentsFilter, SipTransportKind, SrtpPolicy, VisualizerConfig, VisualizerStyle, MAX_UI_SCALE,
    MIN_UI_SCALE,
};
pub use store::{StorageManager, MAX_RECENTS_ENTRIES};
