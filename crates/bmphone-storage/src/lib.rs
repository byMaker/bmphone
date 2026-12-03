//! MODULE_CONTRACT: Atomic JSON persistence and zero-secret domain models for SIP account profiles, contacts directory, call history, audio/visualizer settings, and Black-Box call traces.
//! INVARIANTS: `#![forbid(unsafe_code)]`; SIP passwords, TLS private keys, and auth tokens are never stored in any struct or file managed by this crate; all writes use atomic temp-file write + `sync_all` + `fs::rename`.
//! SAFETY_AND_RT: File I/O is synchronous and strictly isolated from real-time `cpal` audio callbacks and immediate-mode UI render loops; zero `.unwrap()`/`.expect()` in production paths.

#![forbid(unsafe_code)]
#![doc(
    html_logo_url = "https://raw.githubusercontent.com/byMaker/bmphone/master/assets/logo.svg",
    html_favicon_url = "https://raw.githubusercontent.com/byMaker/bmphone/master/assets/logo.svg"
)]

pub mod atomic;
pub mod error;
pub mod models;
pub mod store;

pub use error::StorageError;
pub use models::{
    clamp_chars_in_place, sort_accounts, sort_contacts, truncate_with_dots, AccountId,
    AccountProfile, AppPreferences, AudioPreferences, CallDirectionRecord, CallHistoryEntry,
    CallOutcomeRecord, CodecChoice, ContactEntry, ContactId, ContactSortOrder, DtmfMode,
    EchoCancellerBackend, RecentsFilter, SipTransportKind, SrtpPolicy, ThemePreference,
    VisualizerConfig, VisualizerStyle, VoiceDspLevel, VoicemailMwiPolicy, DEFAULT_PICKUP_PREFIX,
    MAX_ACCOUNT_LABEL_CHARS, MAX_CONTACT_GROUP_CHARS, MAX_DISPLAY_NAME_CHARS,
    MAX_HOST_DOMAIN_CHARS, MAX_PICKUP_PREFIX_CHARS, MAX_SIP_ACCOUNTS, MAX_SIP_PASSWORD_CHARS,
    MAX_SIP_TARGET_CHARS, MAX_SIP_USERNAME_CHARS, MAX_UI_SCALE, MIN_UI_SCALE, UI_SCALE_STEPS_PCT,
};
pub use store::{StorageManager, MAX_RECENTS_ENTRIES};
