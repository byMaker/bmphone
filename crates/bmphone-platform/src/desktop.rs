//! MODULE_CONTRACT: Narrow traits for desktop theme detection, `StatusNotifierItem` system tray, and Freedesktop incoming-call notifications, plus deterministic no-op backends for headless testing.
//! INVARIANTS: Platform traits isolate desktop D-Bus details from `bmphone-core` and `bmphone-app`; `TrayBackend::is_available` reports whether a host SNI watcher is present so vanilla GNOME without tray extensions falls back gracefully.
//! SAFETY_AND_RT: Non-blocking poll/update interfaces; zero blocking IPC inside UI frame callbacks.

/// System color scheme detected via XDG Desktop Portal (`org.freedesktop.appearance`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

/// Detector for OS light/dark theme preference.
pub trait ThemeDetector: Send + Sync {
    fn current_theme(&self) -> ThemeMode;
}

/// Static theme detector used in headless tests or fallback environments.
#[derive(Debug, Clone, Copy, Default)]
pub struct StaticThemeDetector {
    pub mode: ThemeMode,
}

impl ThemeDetector for StaticThemeDetector {
    fn current_theme(&self) -> ThemeMode {
        self.mode
    }
}

/// Registration and availability summary for a single enabled SIP line shown in the tray menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAccountStatus {
    Online,
    DoNotDisturb,
    Registering,
    Error,
}

impl TrayAccountStatus {
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Online => "Online",
            Self::DoNotDisturb => "DND",
            Self::Registering => "Registering…",
            Self::Error => "Error",
        }
    }
}

/// Compact metadata for one enabled SIP account in the tray line switcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayAccountSummary {
    pub id: String,
    pub label: String,
    pub username: String,
    pub status: TrayAccountStatus,
    pub is_active_outbound: bool,
}

/// Simplified call phase surfaced in the system tray call-control section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCallPhase {
    Incoming,
    OutboundRinging,
    Active,
    OnHold { local_hold: bool, remote_hold: bool },
}

/// Active or ringing call summary shown at the top of the system tray menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayCallSummary {
    pub account_id: String,
    pub account_label: String,
    pub call_id: String,
    pub peer: String,
    pub phase: TrayCallPhase,
    pub is_focused: bool,
}

/// Summary pushed to the `StatusNotifierItem` tray icon and menu.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrayState {
    pub active_outbound_label: String,
    pub online_accounts: usize,
    pub total_enabled_accounts: usize,
    pub has_error: bool,
    pub do_not_disturb: bool,
    pub in_call: bool,
    pub muted: bool,
    pub unread_missed_calls: u32,
    pub unread_voicemails: u32,
    pub accounts: Vec<TrayAccountSummary>,
    pub calls: Vec<TrayCallSummary>,
}

/// User actions triggered from the system tray menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    ShowMissedCalls,
    AnswerCall {
        account_id: String,
        call_id: String,
    },
    HangupCall {
        account_id: String,
        call_id: String,
    },
    SetCallHold {
        account_id: String,
        call_id: String,
        hold: bool,
    },
    SetMuted(bool),
    ToggleDoNotDisturb,
    CallVoicemail,
    SelectOutboundAccount(String),
    ReconnectAllLines,
    QuitApplication,
}

/// Narrow abstraction over the Linux `StatusNotifierItem` / AppIndicator tray.
pub trait TrayBackend: Send + Sync {
    /// Returns `true` if a live `StatusNotifierWatcher` is available in the desktop session.
    fn is_available(&self) -> bool;

    fn update_state(&self, state: &TrayState);

    fn poll_action(&self) -> Option<TrayAction>;
}

/// Headless no-op tray backend (`is_available() == false`).
#[derive(Debug, Default)]
pub struct NoopTrayBackend;

impl TrayBackend for NoopTrayBackend {
    fn is_available(&self) -> bool {
        false
    }

    fn update_state(&self, _state: &TrayState) {}

    fn poll_action(&self) -> Option<TrayAction> {
        None
    }
}

/// Payload for an incoming-call desktop notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingCallNotification {
    pub account_id: String,
    pub account_label: String,
    pub call_id: String,
    pub caller_display: String,
    pub caller_uri: String,
}

/// User action clicked on an actionable Freedesktop notification banner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationAction {
    Answer { account_id: String, call_id: String },
    Decline { account_id: String, call_id: String },
    ShowMissedCalls,
    DialVoicemail { account_id: String },
    FocusWindow,
}

/// Narrow abstraction over `org.freedesktop.Notifications`.
pub trait NotificationBackend: Send + Sync {
    fn show_incoming_call(&self, call: &IncomingCallNotification);

    /// Explicitly dismisses an active ringing notification when answered or cancelled (`CANCEL`).
    fn dismiss_incoming_call(&self, account_id: &str, call_id: &str);

    fn notify_missed_call(&self, caller_display: &str, account_label: &str);

    /// Closes all tracked missed-call notifications (e.g. after viewing History -> Missed).
    fn dismiss_missed_calls(&self) {}

    fn notify_voicemail(
        &self,
        account_id: &str,
        account_label: &str,
        new_count: u32,
        urgent_count: u32,
    );

    /// Closes any tracked voicemail notification for `account_id` (e.g. `MWI = 0` or retrieval dial).
    fn dismiss_voicemail(&self, _account_id: &str) {}

    /// Closes all tracked desktop notifications (used on clean application shutdown).
    fn dismiss_all(&self) {}

    fn poll_action(&self) -> Option<NotificationAction>;
}

/// Headless no-op notification backend for deterministic tests.
#[derive(Debug, Default)]
pub struct NoopNotificationBackend;

impl NotificationBackend for NoopNotificationBackend {
    fn show_incoming_call(&self, _call: &IncomingCallNotification) {}

    fn dismiss_incoming_call(&self, _account_id: &str, _call_id: &str) {}

    fn notify_missed_call(&self, _caller_display: &str, _account_label: &str) {}

    fn notify_voicemail(
        &self,
        _account_id: &str,
        _account_label: &str,
        _new_count: u32,
        _urgent_count: u32,
    ) {
    }

    fn poll_action(&self) -> Option<NotificationAction> {
        None
    }
}

/// Narrow abstraction over native file chooser dialogs (e.g. XDG Desktop Portal `FileChooser` on Linux).
pub trait FileDialogBackend: Send + Sync {
    /// Opens a non-blocking audio file chooser (`MP3`, `WAV`, `OGG`, `Opus`, `FLAC`, `M4A`)
    /// and sends the chosen path (or `None` if cancelled) over the returned channel.
    fn pick_ringtone_file(&self) -> std::sync::mpsc::Receiver<Option<std::path::PathBuf>>;
}

/// Headless no-op file dialog backend (`pick_ringtone_file` immediately yields `None`).
#[derive(Debug, Default)]
pub struct NoopFileDialogBackend;

impl FileDialogBackend for NoopFileDialogBackend {
    fn pick_ringtone_file(&self) -> std::sync::mpsc::Receiver<Option<std::path::PathBuf>> {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = tx.send(None);
        rx
    }
}
