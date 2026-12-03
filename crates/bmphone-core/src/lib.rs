//! MODULE_CONTRACT: Headless multi-account SIP softphone controller (`PhoneController`), single-focus audio auto-Hold state machine, URI resolution, and immutable UI snapshots (`AppStateSnapshot`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; zero GUI (`egui`/`eframe`) dependencies; spawns one isolated `bmsip_engine::SipEngine` per enabled `AccountId`; enforces at most one active call owning audio focus across all accounts.
//! SAFETY_AND_RT: Non-blocking `tick` event drainage; never invokes external traits or I/O while holding internal locks; zero `.unwrap()`/`.expect()` in production paths.

#![forbid(unsafe_code)]
#![doc(
    html_logo_url = "https://raw.githubusercontent.com/byMaker/bmphone/master/assets/logo.svg",
    html_favicon_url = "https://raw.githubusercontent.com/byMaker/bmphone/master/assets/logo.svg"
)]

pub mod controller;
pub mod error;
pub mod state;
pub mod uri_util;

pub use bmphone_audio::{
    dtmf_frequencies_hz, find_ringtone_preset, is_system_default_alias, AecDumpStatus,
    AecEngineKind, AlertToneMode, AudioDeviceItem, AudioDeviceList, AudioEngineSettings,
    AudioRuntime, DspLevel, MicTestPhase, MultiBackendAec, RingtonePreset, SingleFocusAudioHub,
    VoiceVisSnapshot, CUSTOM_RINGTONE_ID, MAX_AEC_DUMP_SECONDS, RINGTONE_PRESETS,
    SUPPORTED_RINGTONE_EXTENSIONS, VIS_SPECTRUM_BANDS,
};
pub use bmphone_platform::{
    acquire_or_forward_single_instance, ensure_user_desktop_integration,
    format_call_timestamp_compact, format_call_timestamp_full, has_status_notifier_watcher,
    install_termination_handler, load_linux_ui_fonts, parse_env_log_level,
    render_app_squircle_rgba, request_quit_running_instance, spawn_ringtone_file_picker,
    AppLogBuffer, AppPaths, CredentialError, CredentialStore, FileDialogBackend,
    InMemoryCredentialStore, IncomingCallNotification, InstanceWakeEvent, LinuxFileDialogBackend,
    LinuxNotificationBackend, LinuxThemeDetector, LinuxTrayBackend, LocalDateTime, LogEntry,
    LogLevel, NoopFileDialogBackend, NoopNotificationBackend, NoopTrayBackend, NotificationAction,
    NotificationBackend, OsKeyringCredentialStore, RedactedSecret, SingleInstanceHandle,
    SingleInstanceOutcome, StaticThemeDetector, SystemUiFonts, ThemeDetector, ThemeMode,
    TrayAccountStatus, TrayAccountSummary, TrayAction, TrayBackend, TrayCallPhase, TrayCallSummary,
    TrayState,
};
pub use bmphone_storage::{
    clamp_chars_in_place, sort_accounts, sort_contacts, truncate_with_dots, AccountId,
    AccountProfile, AppPreferences, AudioPreferences, CallDirectionRecord, CallHistoryEntry,
    CallOutcomeRecord, CodecChoice, ContactEntry, ContactId, ContactSortOrder, DtmfMode,
    EchoCancellerBackend, RecentsFilter, SipTransportKind, SrtpPolicy, StorageError,
    StorageManager, ThemePreference, VisualizerConfig, VisualizerStyle, VoiceDspLevel,
    VoicemailMwiPolicy, DEFAULT_PICKUP_PREFIX, MAX_ACCOUNT_LABEL_CHARS, MAX_CONTACT_GROUP_CHARS,
    MAX_DISPLAY_NAME_CHARS, MAX_HOST_DOMAIN_CHARS, MAX_PICKUP_PREFIX_CHARS, MAX_RECENTS_ENTRIES,
    MAX_SIP_ACCOUNTS, MAX_SIP_PASSWORD_CHARS, MAX_SIP_TARGET_CHARS, MAX_SIP_USERNAME_CHARS,
    MAX_UI_SCALE, MIN_UI_SCALE, UI_SCALE_STEPS_PCT,
};
pub use controller::{
    spawn_custom_ringtone_picker_and_decode, ControllerDeps, CustomRingtonePickerResult,
    PhoneController,
};
pub use error::CoreError;
pub use state::{
    AccountRegistrationStatus, AccountRuntimeSummary, AccountVoicemailSummary, ActiveCallLine,
    AppStateSnapshot, CallLinePhase, CallTransferProgress, ContactBlfStatus, ContactBlfSummary,
    LastCallOutcome, TerminalCallState, TransferProgressState, UiCommand,
};
pub use uri_util::{
    canonical_blf_key, extract_peer_identity, extract_target_user_part, resolve_dial_target_uri,
};

/// Returns the version string of the underlying `bmsip-core` SIP stack.
pub fn bmsip_version() -> &'static str {
    bmsip_core::core_version()
}
