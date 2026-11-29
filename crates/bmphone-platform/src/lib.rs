//! MODULE_CONTRACT: Desktop platform integration traits and Linux D-Bus/SNI/Keyring adapters (`CredentialStore`, `AppLogBuffer`, `AppPaths`, `LinuxTrayBackend`, `LinuxNotificationBackend`, `LinuxThemeDetector`, `SingleInstanceHandle`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; SIP passwords and secret tokens never appear in `Debug` output or `AppLogBuffer` entries; headless unit/integration tests operate deterministically without requiring a live D-Bus session.
//! SAFETY_AND_RT: All traits are `Send + Sync`; OS keyring and desktop IPC calls are strictly isolated from real-time audio callbacks and UI render frames.

#![forbid(unsafe_code)]
#![doc(
    html_logo_url = "https://raw.githubusercontent.com/byMaker/bmphone/master/assets/logo.svg",
    html_favicon_url = "https://raw.githubusercontent.com/byMaker/bmphone/master/assets/logo.svg"
)]

pub mod credentials;
pub mod desktop;
pub mod fonts;
pub mod icon;
pub mod linux_dbus;
pub mod linux_tray;
pub mod localtime;
pub mod logging;
pub mod paths;
pub mod signals;

pub use credentials::{
    CredentialError, CredentialStore, InMemoryCredentialStore, OsKeyringCredentialStore,
    RedactedSecret,
};
pub use desktop::{
    FileDialogBackend, IncomingCallNotification, NoopFileDialogBackend, NoopNotificationBackend,
    NoopTrayBackend, NotificationAction, NotificationBackend, StaticThemeDetector, ThemeDetector,
    ThemeMode, TrayAccountStatus, TrayAccountSummary, TrayAction, TrayBackend, TrayCallPhase,
    TrayCallSummary, TrayState,
};
pub use fonts::{load_linux_ui_fonts, SystemUiFonts};
pub use icon::{
    primary_call_phase, render_app_squircle_rgba, render_tray_handset_argb32,
    resolve_tray_handset_visual, tray_state_needs_animation, RgbaColor, TrayHandsetVisual,
    APP_ICON_SQUIRCLE_SVG,
};
pub use linux_dbus::{
    acquire_or_forward_single_instance, has_status_notifier_watcher, request_quit_running_instance,
    spawn_ringtone_file_picker, InstanceWakeEvent, LinuxFileDialogBackend,
    LinuxNotificationBackend, LinuxThemeDetector, SingleInstanceHandle, SingleInstanceOutcome,
};
pub use linux_tray::LinuxTrayBackend;
pub use localtime::{format_call_timestamp_compact, format_call_timestamp_full, LocalDateTime};
pub use logging::{parse_env_log_level, redact_sensitive_text, AppLogBuffer, LogEntry, LogLevel};
pub use paths::{ensure_user_desktop_integration, AppPaths};
pub use signals::install_termination_handler;
