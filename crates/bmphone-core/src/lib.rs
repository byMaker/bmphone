//! MODULE_CONTRACT: Headless multi-account SIP softphone controller (`PhoneController`), single-focus audio auto-Hold state machine, URI resolution, and immutable UI snapshots (`AppStateSnapshot`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; zero GUI (`egui`/`eframe`) dependencies; spawns one isolated `bmsip_engine::SipEngine` per enabled `AccountId`; enforces at most one active call owning audio focus across all accounts.
//! SAFETY_AND_RT: Non-blocking `tick` event drainage; never invokes external traits or I/O while holding internal locks; zero `.unwrap()`/`.expect()` in production paths.

#![forbid(unsafe_code)]

pub mod controller;
pub mod error;
pub mod state;
pub mod uri_util;

pub use bmphone_audio::{
    find_ringtone_preset, AlertToneMode, AudioDeviceList, AudioEngineSettings, AudioRuntime,
    MicTestPhase, RingtonePreset, SingleFocusAudioHub, VoiceVisSnapshot, RINGTONE_PRESETS,
    VIS_SPECTRUM_BANDS,
};
pub use bmphone_platform::{
    acquire_or_forward_single_instance, format_call_timestamp_compact, format_call_timestamp_full,
    has_status_notifier_watcher, load_linux_ui_fonts, AppLogBuffer, AppPaths, CredentialError,
    CredentialStore, InMemoryCredentialStore, IncomingCallNotification, InstanceWakeEvent,
    LinuxNotificationBackend, LinuxThemeDetector, LinuxTrayBackend, LocalDateTime, LogEntry,
    LogLevel, NoopNotificationBackend, NoopTrayBackend, NotificationAction, NotificationBackend,
    OsKeyringCredentialStore, RedactedSecret, SingleInstanceHandle, SingleInstanceOutcome,
    StaticThemeDetector, SystemUiFonts, ThemeDetector, ThemeMode, TrayAction, TrayBackend,
    TrayState,
};
pub use bmphone_storage::{
    AccountId, AccountProfile, AppPreferences, AudioPreferences, CallDirectionRecord,
    CallHistoryEntry, CallOutcomeRecord, CodecChoice, ContactEntry, ContactId, DtmfMode,
    RecentsFilter, SipTransportKind, SrtpPolicy, StorageError, StorageManager, VisualizerConfig,
    VisualizerStyle, MAX_RECENTS_ENTRIES, MAX_UI_SCALE, MIN_UI_SCALE,
};
pub use controller::{ControllerDeps, PhoneController};
pub use error::CoreError;
pub use state::{
    AccountRegistrationStatus, AccountRuntimeSummary, ActiveCallLine, AppStateSnapshot,
    CallLinePhase, CallTransferProgress, LastCallOutcome, TerminalCallState, TransferProgressState,
    UiCommand,
};
pub use uri_util::{extract_peer_identity, resolve_dial_target_uri};
