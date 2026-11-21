//! MODULE_CONTRACT: Desktop platform integration traits and Linux-ready adapters (`CredentialStore` OS keyring + in-memory mock, secret-redacting `AppLogBuffer`, XDG `AppPaths`, and narrow tray/notification/theme contracts).
//! INVARIANTS: `#![forbid(unsafe_code)]`; SIP passwords and secret tokens never appear in `Debug` output or `AppLogBuffer` entries; headless unit/integration tests operate deterministically without requiring a live D-Bus session.
//! SAFETY_AND_RT: All traits are `Send + Sync`; OS keyring and desktop IPC calls are strictly isolated from real-time audio callbacks and UI render frames.

#![forbid(unsafe_code)]

pub mod credentials;
pub mod desktop;
pub mod logging;
pub mod paths;

pub use credentials::{
    CredentialError, CredentialStore, InMemoryCredentialStore, OsKeyringCredentialStore,
    RedactedSecret,
};
pub use desktop::{
    IncomingCallNotification, NoopNotificationBackend, NoopTrayBackend, NotificationAction,
    NotificationBackend, StaticThemeDetector, ThemeDetector, ThemeMode, TrayAction, TrayBackend,
    TrayState,
};
pub use logging::{redact_sensitive_text, AppLogBuffer, LogEntry, LogLevel};
pub use paths::AppPaths;
