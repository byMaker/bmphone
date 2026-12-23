//! MODULE_CONTRACT: Immutable UI-facing state snapshots (`AppStateSnapshot`, `AccountRuntimeSummary`, `ActiveCallLine`) and typed user intents (`UiCommand`).
//! INVARIANTS: Zero GUI crate (`egui`/`eframe`) imports; `UiCommand::UpsertAccount` carries `Option<RedactedSecret>` so secrets never appear in debug logs or persisted JSON.
//! SAFETY_AND_RT: Cheaply cloneable state snapshots allowing immediate-mode UI rendering without holding controller or engine locks.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use bmphone_audio::{
    AecDumpStatus, AecEngineKind, AudioDeviceList, DspLevel, MicTestPhase, VoiceVisSnapshot,
};
use bmphone_platform::{LogEntry, LogLevel, RedactedSecret};
use bmphone_storage::{
    AccountId, AccountProfile, AppPreferences, CallDirectionRecord, CallHistoryEntry, ContactEntry,
    ContactId, EchoCancellerBackend, SipTransportKind, SrtpPolicy, VisualizerStyle, VoiceDspLevel,
};

/// Live SIP registration state of a configured [`AccountProfile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountRegistrationStatus {
    Disabled,
    Registering,
    Registered {
        expires_secs: u32,
    },
    Unregistering,
    Failed {
        status_code: Option<u16>,
        reason: String,
    },
}

/// Live RFC 3842 Message Waiting Indication summary for one SIP account.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccountVoicemailSummary {
    pub messages_waiting: bool,
    pub new_messages: u32,
    pub old_messages: u32,
    pub urgent_new: u32,
    pub urgent_old: u32,
    pub message_account: Option<String>,
    pub effective_target: Option<String>,
}

impl AccountVoicemailSummary {
    /// Returns the unread message count for badges (at least `1` when `messages_waiting == true`
    /// even if the PBX omitted the optional `Voice-Message` header).
    pub fn unread_count(&self) -> u32 {
        if self.messages_waiting {
            self.new_messages.max(1)
        } else {
            0
        }
    }
}

impl AccountRegistrationStatus {
    pub fn is_online(&self) -> bool {
        matches!(self, Self::Registered { .. })
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Self::Failed { .. })
    }

    pub fn short_label(&self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Registering => "Registering…",
            Self::Registered { .. } => "Online",
            Self::Unregistering => "Stopping…",
            Self::Failed { .. } => "Error",
        }
    }
}

/// Combined profile + runtime status for one SIP account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRuntimeSummary {
    pub profile: AccountProfile,
    pub status: AccountRegistrationStatus,
    pub local_sip_addr: Option<SocketAddr>,
    pub is_default_outbound: bool,
    pub has_password: bool,
    pub voicemail: AccountVoicemailSummary,
}

/// Lifecycle phase of an active or ringing call line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallLinePhase {
    Dialing,
    Incoming,
    Ringing,
    EarlyMedia,
    Active,
    OnHold { local_hold: bool, remote_hold: bool },
}

impl CallLinePhase {
    pub fn is_locally_held(&self) -> bool {
        matches!(
            self,
            Self::OnHold {
                local_hold: true,
                ..
            }
        )
    }
}

/// Runtime view of one concurrent call line across any enabled account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveCallLine {
    pub account_id: AccountId,
    pub account_label: String,
    pub call_id: String,
    pub direction: CallDirectionRecord,
    pub peer_display: Option<String>,
    pub peer_target: String,
    pub phase: CallLinePhase,
    pub started_at_epoch_ms: u64,
    pub connected_at_epoch_ms: Option<u64>,
    pub negotiated_codec: Option<String>,
    pub signaling_transport: SipTransportKind,
    pub configured_srtp: SrtpPolicy,
    pub srtp_active: bool,
    pub has_audio_focus: bool,
    pub is_voicemail_call: bool,
    pub dtmf_history: String,
    pub last_transfer_status: Option<CallTransferProgress>,
}

/// Semantic transfer progress state (`REFER` / `NOTIFY` SIPfrag lifecycle) for clear in-call UI feedback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferProgressState {
    /// `REFER` sent or `100 Trying` / `202 Accepted` received.
    Pending,
    /// `180 Ringing` / `183 Session Progress` received via `NOTIFY`.
    Ringing,
    /// `200 OK` received — transfer completed.
    Succeeded,
    /// `4xx` / `5xx` / `6xx` error received — transfer failed.
    Failed,
}

/// Structured snapshot of the most recent blind or attended transfer attempt on a call line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallTransferProgress {
    pub seq: u64,
    pub state: TransferProgressState,
    pub status_code: Option<u16>,
    pub target: Option<String>,
    pub summary: String,
    pub detail: String,
}

/// Semantic terminal classification of a recently finished call for post-call UI activity screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalCallState {
    /// Connected call ended normally (`BYE` / `200 OK`).
    Ended,
    /// Outbound call hung up locally before remote answer.
    Cancelled,
    /// Unanswered inbound call ended by the remote caller.
    Missed,
    /// Remote line is busy (`486 Busy Here` / `600 Busy Everywhere`).
    Busy,
    /// Remote party did not answer before timeout (`408 Request Timeout`).
    NoAnswer,
    /// Remote party explicitly rejected the call (`603 Decline`).
    Declined,
    /// Subscriber not found, temporarily unavailable, or unreachable (`404`, `410`, `480`, `484`, `502`, `503`, `604`).
    Unavailable,
    /// Any other SIP/transport/media error.
    Failed,
}

/// Ephemeral summary of the most recently ended call for post-call status UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastCallOutcome {
    pub seq: u64,
    pub account_id: AccountId,
    pub account_label: String,
    pub peer_display: Option<String>,
    pub peer_target: String,
    pub direction: CallDirectionRecord,
    pub state: TerminalCallState,
    pub status_code: Option<u16>,
    pub reason: String,
    pub duration_secs: u32,
    pub ended_at_epoch_ms: u64,
}

/// High-level Busy Lamp Field (RFC 4235 / RFC 3863 PIDF) status for a monitored directory contact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactBlfStatus {
    Idle,
    Ringing,
    Busy,
    Offline,
    Unavailable,
}

/// Snapshot of live BLF dialog and companion PIDF presence state for a contact with `blf_enabled == true`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactBlfSummary {
    pub status: ContactBlfStatus,
    pub account_id: AccountId,
    pub remote_party: Option<String>,
    pub note: Option<String>,
}

/// Complete immutable snapshot rendered by `bmphone-app`.
#[derive(Debug, Clone)]
pub struct AppStateSnapshot {
    pub accounts: Vec<AccountRuntimeSummary>,
    pub default_outbound_account: Option<AccountId>,
    pub online_account_count: usize,
    pub total_unread_voicemails: u32,
    pub has_urgent_voicemail: bool,
    pub contacts: Arc<[ContactEntry]>,
    pub contact_blf: HashMap<ContactId, ContactBlfSummary>,
    pub recents: Arc<[CallHistoryEntry]>,
    pub active_calls: Vec<ActiveCallLine>,
    pub focused_call: Option<(AccountId, String)>,
    pub last_call_outcome: Option<LastCallOutcome>,
    pub last_black_box_call: Option<(AccountId, String)>,
    pub muted: bool,
    pub unread_missed_calls: u32,
    pub preferences: Arc<AppPreferences>,
    pub voice_vis: VoiceVisSnapshot,
    pub audio_devices: Arc<AudioDeviceList>,
    pub mic_vu_level: f32,
    pub mic_test_phase: MicTestPhase,
    pub tone_playing: bool,
    pub ringtone_preview_playing: bool,
    pub aec_delay_ms: u16,
    pub aec_erle_db: f32,
    pub aec_dump: AecDumpStatus,
    pub logs: Arc<[LogEntry]>,
    pub tray_available: bool,
}

/// Typed commands dispatched from UI, CLI, or desktop tray/notifications into [`crate::PhoneController`].
#[derive(Debug, Clone)]
pub enum UiCommand {
    UpsertAccount {
        profile: AccountProfile,
        password: Option<RedactedSecret>,
    },
    SetAccountEnabled {
        account_id: AccountId,
        enabled: bool,
    },
    RemoveAccount {
        account_id: AccountId,
    },
    SetDefaultOutboundAccount {
        account_id: Option<AccountId>,
    },
    UpsertContact {
        contact: ContactEntry,
    },
    DeleteContact {
        contact_id: ContactId,
    },
    SaveRecentToContacts {
        recent_id: String,
        display_name: Option<String>,
    },
    ClearRecents,
    ClearUnreadMissedCalls,
    Dial {
        account_id: Option<AccountId>,
        target: String,
    },
    PickupBlfContact {
        contact_id: ContactId,
    },
    DialVoicemail {
        account_id: Option<AccountId>,
    },
    RefreshVoicemail {
        account_id: AccountId,
    },
    Answer {
        account_id: AccountId,
        call_id: String,
    },
    Hangup {
        account_id: AccountId,
        call_id: String,
    },
    FocusCall {
        account_id: AccountId,
        call_id: String,
    },
    SetHold {
        account_id: AccountId,
        call_id: String,
        hold: bool,
    },
    SetMuted {
        muted: bool,
    },
    SendDtmf {
        account_id: AccountId,
        call_id: String,
        digit: char,
    },
    BlindTransfer {
        account_id: AccountId,
        call_id: String,
        target: String,
    },
    AttendedTransfer {
        account_id: AccountId,
        call_id: String,
        target_call_id: String,
    },
    ExportCallBlackBox {
        account_id: AccountId,
        call_id: String,
    },
    UpdatePreferences {
        preferences: AppPreferences,
    },
    SetVisualizerStyle {
        style: VisualizerStyle,
    },
    SetUiScale {
        scale: f32,
    },
    SetLastContactGroup {
        group: Option<String>,
    },
    SetAecEnabled {
        enabled: bool,
    },
    SetAecBackend {
        backend: EchoCancellerBackend,
    },
    SetMicAgc {
        level: VoiceDspLevel,
    },
    SetMicNoiseSuppression {
        level: VoiceDspLevel,
    },
    SetSpeakerAgc {
        level: VoiceDspLevel,
    },
    SetDoNotDisturb {
        enabled: bool,
    },
    SetAccountDnd {
        account_id: AccountId,
        enabled: bool,
    },
    ReconnectAccount {
        account_id: AccountId,
    },
    SetLogFilterLevel {
        level: LogLevel,
    },
    ClearLogs,
    RefreshAudioDevices,
    StartMicEchoTest,
    PlaySpeakerTest,
    PreviewRingtone {
        ringtone_id: String,
    },
    SetCustomRingtone {
        source_path: std::path::PathBuf,
    },
    InstallDecodedCustomRingtone {
        display_name: String,
        extension: String,
        raw_bytes: Vec<u8>,
        pcm: Arc<[i16]>,
    },
    ClearCustomRingtone,
    StopAudioPreview,
    SetAudioMonitorActive {
        active: bool,
    },
    PlayDtmfFeedback {
        digit: char,
    },
    PlayCallCuePreview {
        connect: bool,
    },
    SetAecDumpAuto {
        enabled: bool,
    },
    StartAecDump,
    StopAecDump,
    DismissLastCallOutcome,
    ReconnectNetwork,
    Shutdown,
}

/// Converts a persisted [`EchoCancellerBackend`] choice into its runtime [`AecEngineKind`].
#[inline]
pub const fn to_aec_engine_kind(backend: EchoCancellerBackend) -> AecEngineKind {
    match backend {
        EchoCancellerBackend::BuiltIn => AecEngineKind::BuiltIn,
        EchoCancellerBackend::Sonora => AecEngineKind::Sonora,
        EchoCancellerBackend::WebrtcAec3 => AecEngineKind::WebrtcAec3,
    }
}

/// Converts a persisted [`VoiceDspLevel`] choice into its runtime [`DspLevel`].
#[inline]
pub const fn to_dsp_level(level: VoiceDspLevel) -> DspLevel {
    match level {
        VoiceDspLevel::Off => DspLevel::Off,
        VoiceDspLevel::Low => DspLevel::Low,
        VoiceDspLevel::Medium => DspLevel::Medium,
        VoiceDspLevel::High => DspLevel::High,
    }
}
