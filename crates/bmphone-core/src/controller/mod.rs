//! MODULE_CONTRACT: Multi-account `SipEngine` supervisor (`PhoneController`) state shell, startup/tick/snapshot lifecycle, debounced preference flushing, and submodule coordination (`commands`, `events`, `network`, `classify`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; every enabled `AccountProfile` owns an isolated `SipEngine`; secrets are registered with `AppLogBuffer` before engine startup; `snapshot()` shares immutable collections via `Arc`.
//! SAFETY_AND_RT: Drains `EngineEvent` queues via non-blocking `try_recv_event`; flushes pending preferences and joins all worker threads deterministically on `Shutdown` or `Drop`.

mod classify;
mod commands;
mod events;
mod network;

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bmphone_audio::{
    AlertToneMode, AudioCallState, AudioDeviceList, AudioEngineSettings, AudioRuntime,
    MicTestPhase, SingleFocusAudioHub,
};
use bmphone_platform::{
    AppLogBuffer, CredentialStore, FileDialogBackend, LogLevel, NotificationAction,
    NotificationBackend, TrayAccountStatus, TrayAccountSummary, TrayAction, TrayBackend,
    TrayCallPhase, TrayCallSummary, TrayState,
};
use bmphone_storage::{
    sort_contacts, AccountId, AccountProfile, AppPreferences, CallDirectionRecord,
    CallHistoryEntry, ContactEntry, ContactId, SipTransportKind, SrtpPolicy, StorageManager,
    VoicemailMwiPolicy,
};
use bmsip_core::dialog::MAX_BLF_TARGETS;
use bmsip_core::sip::{ReplacesHeader, SipUri};
use bmsip_engine::{BlfStatus, EngineCommand, EngineEvent, SipEngine};

use crate::error::CoreError;
use crate::state::{
    to_aec_engine_kind, to_dsp_level, AccountRegistrationStatus, AccountRuntimeSummary,
    AccountVoicemailSummary, ActiveCallLine, AppStateSnapshot, CallLinePhase, CallTransferProgress,
    ContactBlfStatus, ContactBlfSummary, LastCallOutcome, UiCommand,
};
use crate::uri_util::{canonical_blf_key, resolve_dial_target_uri};

use events::{format_dtmf_history, now_epoch_ms};

pub(super) const MAX_CACHED_BLACK_BOXES: usize = 32;
pub(super) const MAX_CLOSING_CALLS: usize = 16;
const PREFERENCES_FLUSH_DEBOUNCE: Duration = Duration::from_millis(250);

/// Result emitted by [`spawn_custom_ringtone_picker_and_decode`] off the GUI thread.
#[derive(Debug)]
pub enum CustomRingtonePickerResult {
    Cancelled,
    Loaded {
        display_name: String,
        extension: String,
        raw_bytes: Vec<u8>,
        pcm: Arc<[i16]>,
    },
    Failed(String),
}

/// Spawns a non-blocking worker that opens the native file picker via [`FileDialogBackend`] and
/// decodes/resamples the chosen audio file (`MP3`, `WAV`, `OGG`, `Opus`, `FLAC`, `M4A`) off the UI thread.
pub fn spawn_custom_ringtone_picker_and_decode(
    file_dialogs: &Arc<dyn FileDialogBackend>,
) -> std::sync::mpsc::Receiver<CustomRingtonePickerResult> {
    let dialogs = Arc::clone(file_dialogs);
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("bmphone-ringtone-loader".to_string())
        .spawn(move || {
            let picker_rx = dialogs.pick_ringtone_file();
            let outcome = match picker_rx.recv() {
                Ok(Some(path)) => {
                    let display_name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    match bmphone_audio::decode_custom_ringtone_file(&path) {
                        Ok((raw_bytes, extension, pcm)) => CustomRingtonePickerResult::Loaded {
                            display_name: display_name
                                .unwrap_or_else(|| format!("custom.{extension}")),
                            extension,
                            raw_bytes,
                            pcm,
                        },
                        Err(err) => CustomRingtonePickerResult::Failed(err),
                    }
                }
                Ok(None) | Err(_) => CustomRingtonePickerResult::Cancelled,
            };
            let _ = tx.send(outcome);
        });
    rx
}

/// Platform & audio dependencies injected into [`PhoneController`].
pub struct ControllerDeps {
    pub storage: StorageManager,
    pub credentials: Arc<dyn CredentialStore>,
    pub logs: Arc<AppLogBuffer>,
    pub audio_hub: Arc<SingleFocusAudioHub>,
    pub audio_runtime: Option<Arc<AudioRuntime>>,
    pub tray: Arc<dyn TrayBackend>,
    pub notifications: Arc<dyn NotificationBackend>,
    pub bind_ip: IpAddr,
}

pub(super) struct PendingOutboundMeta {
    pub(super) peer_display: Option<String>,
    pub(super) peer_target: String,
    pub(super) is_voicemail_call: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct AccountMwiState {
    pub(super) messages_waiting: bool,
    pub(super) new_messages: u32,
    pub(super) old_messages: u32,
    pub(super) urgent_new: u32,
    pub(super) urgent_old: u32,
    pub(super) message_account: Option<String>,
    pub(super) prev_unread: u32,
}

impl AccountMwiState {
    pub(super) fn unread_count(&self) -> u32 {
        if self.messages_waiting {
            self.new_messages.max(1)
        } else {
            0
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct StoredBlfState {
    pub(super) status: BlfStatus,
    pub(super) remote_party: Option<String>,
    pub(super) pickup_replaces: Option<ReplacesHeader>,
    pub(super) target_uri: String,
    pub(super) note: Option<String>,
}

pub(super) struct RunningAccount {
    pub(super) engine: SipEngine,
    pub(super) status: AccountRegistrationStatus,
    pub(super) local_sip_addr: SocketAddr,
    pub(super) registrar_addr: SocketAddr,
    pub(super) last_route_ip: Option<IpAddr>,
    pub(super) pending_outbound: VecDeque<PendingOutboundMeta>,
    pub(super) subscribed_blf_targets: Vec<SipUri>,
}

pub(super) struct TrackedCall {
    pub(super) account_id: AccountId,
    pub(super) account_label: String,
    pub(super) call_id: String,
    pub(super) direction: CallDirectionRecord,
    pub(super) peer_display: Option<String>,
    pub(super) peer_target: String,
    pub(super) is_voicemail_call: bool,
    pub(super) phase: CallLinePhase,
    pub(super) local_hold: bool,
    pub(super) remote_hold: bool,
    pub(super) started_at_epoch_ms: u64,
    pub(super) connected_at_epoch_ms: Option<u64>,
    pub(super) hangup_at_epoch_ms: Option<u64>,
    pub(super) negotiated_codec: Option<String>,
    pub(super) srtp_active: bool,
    pub(super) locally_declined: bool,
    pub(super) locally_cancelled: bool,
    pub(super) locally_hung_up: bool,
    pub(super) tx_dtmf: String,
    pub(super) rx_dtmf: String,
    pub(super) last_transfer_status: Option<CallTransferProgress>,
}

pub(super) struct DnsResolveOutcome {
    pub(super) account_id: AccountId,
    pub(super) generation: u64,
    pub(super) profile: AccountProfile,
    pub(super) password: String,
    pub(super) result: Result<SocketAddr, CoreError>,
}

/// Headless multi-account SIP softphone controller.
pub struct PhoneController {
    pub(super) storage: StorageManager,
    pub(super) credentials: Arc<dyn CredentialStore>,
    pub(super) logs: Arc<AppLogBuffer>,
    pub(super) audio_hub: Arc<SingleFocusAudioHub>,
    pub(super) audio_runtime: Option<Arc<AudioRuntime>>,
    pub(super) custom_ringtone_pcm: Option<Arc<[i16]>>,
    pub(super) tray: Arc<dyn TrayBackend>,
    pub(super) notifications: Arc<dyn NotificationBackend>,
    pub(super) bind_ip: IpAddr,
    pub(super) accounts: Vec<AccountProfile>,
    pub(super) contacts: Arc<[ContactEntry]>,
    pub(super) recents: Arc<[CallHistoryEntry]>,
    pub(super) preferences: Arc<AppPreferences>,
    pub(super) dirty_prefs_since: Option<Instant>,
    pub(super) log_filter_level: LogLevel,
    pub(super) engines: HashMap<AccountId, RunningAccount>,
    pub(super) pending_dns: HashMap<AccountId, u64>,
    pub(super) dns_tx: std::sync::mpsc::Sender<DnsResolveOutcome>,
    pub(super) dns_rx: std::sync::mpsc::Receiver<DnsResolveOutcome>,
    pub(super) failed_accounts: HashMap<AccountId, AccountRegistrationStatus>,
    pub(super) accounts_with_password: HashSet<AccountId>,
    pub(super) voicemail_states: HashMap<AccountId, AccountMwiState>,
    pub(super) blf_states: HashMap<(AccountId, String), StoredBlfState>,
    pub(super) calls: Vec<TrackedCall>,
    pub(super) closing_calls: Vec<TrackedCall>,
    pub(super) focused_call: Option<(AccountId, String)>,
    pub(super) last_call_outcome: Option<LastCallOutcome>,
    pub(super) outcome_seq: u64,
    pub(super) black_box_order: VecDeque<(AccountId, String)>,
    pub(super) black_boxes: HashMap<(AccountId, String), String>,
    pub(super) next_id_seq: u64,
    pub(super) last_audio_call_state: AudioCallState,
    pub(super) last_route_probe_at: Instant,
    pub(super) unread_missed_calls: u32,
    pub(super) open_missed_history_requested: bool,
    pub(super) window_raise_requested: bool,
    pub(super) should_quit: bool,
}

impl PhoneController {
    /// Loads persisted state and starts `SipEngine` instances for all enabled accounts.
    pub fn boot(deps: ControllerDeps) -> Result<Self, CoreError> {
        let accounts = deps.storage.load_accounts()?;
        let mut loaded_contacts = deps.storage.load_contacts()?;
        let recents: Arc<[CallHistoryEntry]> = deps.storage.load_recents()?.into();
        let mut preferences = deps.storage.load_preferences()?;

        let default_is_enabled = preferences
            .default_outbound_account
            .as_ref()
            .is_some_and(|id| accounts.iter().any(|a| &a.id == id && a.enabled));
        if !default_is_enabled {
            preferences.default_outbound_account =
                accounts.iter().find(|a| a.enabled).map(|a| a.id.clone());
        }

        let blf_pin_fallback = preferences
            .default_outbound_account
            .clone()
            .or_else(|| accounts.first().map(|a| a.id.clone()));
        if let Some(ref pin_id) = blf_pin_fallback {
            let mut migrated_blf_pins = false;
            for c in &mut loaded_contacts {
                if c.blf_enabled && c.preferred_account.is_none() {
                    c.preferred_account = Some(pin_id.clone());
                    migrated_blf_pins = true;
                }
            }
            if migrated_blf_pins {
                let _ = deps.storage.save_contacts(&loaded_contacts);
            }
        }

        sort_contacts(&mut loaded_contacts, preferences.contact_sort_order);
        let contacts: Arc<[ContactEntry]> = loaded_contacts.into();

        let custom_ringtone_pcm = preferences
            .audio
            .custom_ringtone_path
            .as_deref()
            .map(std::path::Path::new)
            .and_then(|p| bmphone_audio::decode_custom_ringtone_file(p).ok())
            .map(|(_, _, pcm)| pcm);
        if preferences.audio.ringtone_id == bmphone_audio::CUSTOM_RINGTONE_ID
            && custom_ringtone_pcm.is_none()
        {
            preferences.audio.ringtone_id = bmphone_audio::RINGTONE_PRESETS[0].id.to_string();
        }

        let (dns_tx, dns_rx) = std::sync::mpsc::channel();
        let mut controller = Self {
            storage: deps.storage,
            credentials: deps.credentials,
            logs: deps.logs,
            audio_hub: deps.audio_hub,
            audio_runtime: deps.audio_runtime,
            custom_ringtone_pcm,
            tray: deps.tray,
            notifications: deps.notifications,
            bind_ip: deps.bind_ip,
            accounts,
            contacts,
            recents,
            preferences: Arc::new(preferences),
            dirty_prefs_since: None,
            log_filter_level: LogLevel::Info,
            engines: HashMap::new(),
            pending_dns: HashMap::new(),
            dns_tx,
            dns_rx,
            failed_accounts: HashMap::new(),
            accounts_with_password: HashSet::new(),
            voicemail_states: HashMap::new(),
            blf_states: HashMap::new(),
            calls: Vec::new(),
            closing_calls: Vec::new(),
            focused_call: None,
            last_call_outcome: None,
            outcome_seq: 0,
            black_box_order: VecDeque::new(),
            black_boxes: HashMap::new(),
            next_id_seq: 1,
            last_audio_call_state: AudioCallState::default(),
            last_route_probe_at: Instant::now(),
            unread_missed_calls: 0,
            open_missed_history_requested: false,
            window_raise_requested: false,
            should_quit: false,
        };

        controller.sync_audio_preferences();
        let initial_accounts = controller.accounts.clone();
        for profile in &initial_accounts {
            if let Ok(Some(secret)) = controller.credentials.get_sip_password(profile.id.as_str()) {
                if !secret.expose_secret().is_empty() {
                    controller
                        .logs
                        .register_secret_token(secret.expose_secret());
                    controller.accounts_with_password.insert(profile.id.clone());
                }
            }
            if profile.enabled {
                controller.start_account_engine(profile);
            }
        }
        controller.sync_blf_subscriptions();
        controller.sync_tray_state();
        controller.sync_audio_call_state();
        Ok(controller)
    }

    /// Convenience constructor binding to `0.0.0.0` for standard desktop networking.
    pub fn default_bind_ip() -> IpAddr {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    }

    pub fn should_quit(&self) -> bool {
        self.should_quit
    }

    /// Consumes any pending request (from tray click, notification click, or incoming call) to unhide and focus the window.
    pub fn take_window_raise_request(&mut self) -> bool {
        let req = self.window_raise_requested;
        self.window_raise_requested = false;
        req
    }

    /// Consumes a pending tray request to jump directly to `History -> Missed`.
    pub fn take_open_missed_history_request(&mut self) -> bool {
        let req = self.open_missed_history_requested;
        self.open_missed_history_requested = false;
        req
    }

    pub fn log_buffer(&self) -> &Arc<AppLogBuffer> {
        &self.logs
    }

    pub fn audio_hub(&self) -> &Arc<SingleFocusAudioHub> {
        &self.audio_hub
    }

    /// Returns the local bound SIP socket address for a running account (useful for P2P tests and diagnostics).
    pub fn account_local_sip_addr(&self, account_id: &AccountId) -> Option<SocketAddr> {
        self.engines.get(account_id).map(|r| r.local_sip_addr)
    }

    /// Non-blocking poll draining tray actions, notification actions, and all `SipEngine` event queues.
    pub fn tick(&mut self) {
        let _ = self.tick_with_activity();
    }

    /// Same as [`Self::tick`], returning `true` when any SIP, BLF, MWI, DNS, route, tray,
    /// notification, wakeup, or shutdown activity occurred during this poll cycle.
    pub fn tick_with_activity(&mut self) -> bool {
        let mut tray_acted = false;
        while let Some(action) = self.tray.poll_action() {
            tray_acted = true;
            match action {
                TrayAction::ShowWindow => {
                    self.window_raise_requested = true;
                }
                TrayAction::ShowMissedCalls => {
                    self.window_raise_requested = true;
                    self.open_missed_history_requested = true;
                    self.notifications.dismiss_missed_calls();
                    if self.unread_missed_calls > 0 {
                        self.unread_missed_calls = 0;
                        self.sync_tray_state();
                    }
                }
                TrayAction::AnswerCall {
                    account_id,
                    call_id,
                } => {
                    self.window_raise_requested = true;
                    if let Ok(id) = AccountId::new(account_id) {
                        let _ = self.handle_command(UiCommand::Answer {
                            account_id: id,
                            call_id,
                        });
                    }
                }
                TrayAction::HangupCall {
                    account_id,
                    call_id,
                } => {
                    if let Ok(id) = AccountId::new(account_id) {
                        let _ = self.handle_command(UiCommand::Hangup {
                            account_id: id,
                            call_id,
                        });
                    }
                }
                TrayAction::SetCallHold {
                    account_id,
                    call_id,
                    hold,
                } => {
                    if let Ok(id) = AccountId::new(account_id) {
                        let _ = self.handle_command(UiCommand::SetHold {
                            account_id: id,
                            call_id,
                            hold,
                        });
                    }
                }
                TrayAction::SetMuted(muted) => {
                    let _ = self.handle_command(UiCommand::SetMuted { muted });
                }
                TrayAction::ToggleDoNotDisturb => {
                    let next = !self.preferences.do_not_disturb;
                    let _ = self.handle_command(UiCommand::SetDoNotDisturb { enabled: next });
                }
                TrayAction::CallVoicemail => {
                    self.window_raise_requested = true;
                    let _ = self.handle_command(UiCommand::DialVoicemail { account_id: None });
                }
                TrayAction::SelectOutboundAccount(raw_id) => {
                    if let Ok(id) = AccountId::new(raw_id) {
                        let _ = self.handle_command(UiCommand::SetDefaultOutboundAccount {
                            account_id: Some(id),
                        });
                    }
                }
                TrayAction::ReconnectAllLines => {
                    let _ = self.handle_command(UiCommand::ReconnectNetwork);
                }
                TrayAction::QuitApplication => {
                    let _ = self.handle_command(UiCommand::Shutdown);
                }
            }
        }

        let mut notif_acted = false;
        while let Some(n_act) = self.notifications.poll_action() {
            notif_acted = true;
            match n_act {
                NotificationAction::Answer {
                    account_id,
                    call_id,
                } => {
                    self.window_raise_requested = true;
                    if let Ok(acc_id) = AccountId::new(account_id) {
                        let _ = self.handle_command(UiCommand::Answer {
                            account_id: acc_id,
                            call_id,
                        });
                    }
                }
                NotificationAction::Decline {
                    account_id,
                    call_id,
                } => {
                    if let Ok(acc_id) = AccountId::new(account_id) {
                        let _ = self.handle_command(UiCommand::Hangup {
                            account_id: acc_id,
                            call_id,
                        });
                    }
                }
                NotificationAction::ShowMissedCalls => {
                    self.window_raise_requested = true;
                    self.open_missed_history_requested = true;
                    self.notifications.dismiss_missed_calls();
                    if self.unread_missed_calls > 0 {
                        self.unread_missed_calls = 0;
                        self.sync_tray_state();
                    }
                }
                NotificationAction::DialVoicemail { account_id } => {
                    self.window_raise_requested = true;
                    if let Ok(acc_id) = AccountId::new(account_id) {
                        let _ = self.handle_command(UiCommand::DialVoicemail {
                            account_id: Some(acc_id),
                        });
                    }
                }
                NotificationAction::FocusWindow => {
                    self.window_raise_requested = true;
                }
            }
        }

        let mut dns_changed = false;
        while let Ok(out) = self.dns_rx.try_recv() {
            if self.pending_dns.get(&out.account_id) == Some(&out.generation) {
                self.pending_dns.remove(&out.account_id);
                dns_changed = true;
                match out.result {
                    Ok(addr) => {
                        self.spawn_account_engine_with_addr(&out.profile, out.password, addr);
                    }
                    Err(err) => {
                        let reason = err.to_string();
                        self.logs.push(
                            LogLevel::Error,
                            "NET",
                            format!("Account '{}' DNS error: {reason}", out.profile.label),
                        );
                        self.failed_accounts.insert(
                            out.account_id,
                            AccountRegistrationStatus::Failed {
                                status_code: None,
                                reason,
                            },
                        );
                    }
                }
            }
        }

        let mut batch: Vec<(AccountId, EngineEvent)> = Vec::new();
        for (acc_id, running) in &self.engines {
            while let Some(ev) = running.engine.try_recv_event() {
                batch.push((acc_id.clone(), ev));
            }
        }

        let had_events = !batch.is_empty();
        for (acc_id, event) in batch {
            self.process_engine_event(&acc_id, event);
        }

        if had_events || dns_changed {
            self.sync_tray_state();
        }
        if self
            .dirty_prefs_since
            .is_some_and(|since| since.elapsed() >= PREFERENCES_FLUSH_DEBOUNCE)
        {
            let _ = self.flush_dirty_preferences();
        }
        let route_changed = self.probe_outbound_route_change();
        self.sync_audio_call_state();
        tray_acted
            || notif_acted
            || dns_changed
            || had_events
            || route_changed
            || self.window_raise_requested
            || self.open_missed_history_requested
            || self.should_quit
    }

    /// Immediately writes any debounced preference changes to disk (`preferences.json`).
    pub fn flush_dirty_preferences(&mut self) -> Result<(), CoreError> {
        if self.dirty_prefs_since.take().is_some() {
            self.storage.save_preferences(&self.preferences)?;
        }
        Ok(())
    }

    pub(super) fn save_preferences_now(&mut self) -> Result<(), CoreError> {
        self.dirty_prefs_since = None;
        self.storage.save_preferences(&self.preferences)?;
        Ok(())
    }

    pub(super) fn set_sorted_contacts(&mut self, mut list: Vec<ContactEntry>) {
        sort_contacts(&mut list, self.preferences.contact_sort_order);
        self.contacts = list.into();
    }

    pub(super) fn default_concrete_account_id(&self) -> Option<AccountId> {
        self.preferences
            .default_outbound_account
            .as_ref()
            .filter(|id| self.accounts.iter().any(|a| &a.id == *id && a.enabled))
            .cloned()
            .or_else(|| {
                self.accounts
                    .iter()
                    .find(|a| {
                        a.enabled
                            && self
                                .engines
                                .get(&a.id)
                                .is_some_and(|running| running.status.is_online())
                    })
                    .map(|a| a.id.clone())
            })
            .or_else(|| {
                self.accounts
                    .iter()
                    .find(|a| a.enabled)
                    .map(|a| a.id.clone())
            })
            .or_else(|| self.accounts.first().map(|a| a.id.clone()))
    }

    /// Resolves `(account_id, is_enabled)` for a BLF-monitored contact.
    /// When `preferred_account` points to an existing account, BLF stays strictly pinned to that
    /// account (never leaking subscriptions onto another PBX when the pinned account is disabled).
    pub(super) fn resolve_blf_account(&self, contact: &ContactEntry) -> Option<(AccountId, bool)> {
        if let Some(ref pref_id) = contact.preferred_account {
            if let Some(acc) = self.accounts.iter().find(|a| &a.id == pref_id) {
                return Some((acc.id.clone(), acc.enabled));
            }
        }
        let fallback_id = self.default_concrete_account_id()?;
        let enabled = self
            .accounts
            .iter()
            .find(|a| a.id == fallback_id)
            .is_some_and(|a| a.enabled);
        Some((fallback_id, enabled))
    }

    pub(super) fn resolve_contact_account_id(&self, contact: &ContactEntry) -> Option<AccountId> {
        if contact.blf_enabled {
            return match self.resolve_blf_account(contact) {
                Some((id, true)) => Some(id),
                _ => None,
            };
        }
        contact
            .preferred_account
            .as_ref()
            .filter(|id| self.accounts.iter().any(|a| &a.id == *id && a.enabled))
            .cloned()
            .or_else(|| {
                self.default_concrete_account_id()
                    .filter(|id| self.accounts.iter().any(|a| &a.id == id && a.enabled))
            })
    }

    pub(super) fn sync_blf_subscriptions(&mut self) {
        let mut desired_uris: HashMap<AccountId, Vec<SipUri>> = HashMap::new();
        let mut desired_keys: HashMap<AccountId, HashSet<String>> = HashMap::new();

        for contact in self.contacts.iter().filter(|c| c.blf_enabled) {
            let Some((acc_id, true)) = self.resolve_blf_account(contact) else {
                continue;
            };
            let Some(profile) = self.accounts.iter().find(|a| a.id == acc_id) else {
                continue;
            };
            let Some(key) = canonical_blf_key(&contact.target, profile) else {
                continue;
            };
            let Ok((uri, _)) = resolve_dial_target_uri(&contact.target, profile) else {
                continue;
            };

            let key_set = desired_keys.entry(acc_id.clone()).or_default();
            if key_set.contains(&key) {
                continue;
            }
            let list = desired_uris.entry(acc_id).or_default();
            if list.len() >= MAX_BLF_TARGETS {
                continue;
            }
            key_set.insert(key);
            list.push(uri);
        }

        self.blf_states.retain(|(acc_id, key), _| {
            self.engines.contains_key(acc_id)
                && desired_keys
                    .get(acc_id)
                    .is_some_and(|keys| keys.contains(key))
        });

        for (acc_id, running) in &mut self.engines {
            let desired = desired_uris.remove(acc_id).unwrap_or_default();
            if running.subscribed_blf_targets != desired {
                let _ = running.engine.send_command(EngineCommand::SetBlfTargets {
                    targets: desired.clone(),
                });
                running.subscribed_blf_targets = desired;
            }
        }
    }

    /// Produces an immutable [`AppStateSnapshot`] for UI rendering or test inspection.
    pub fn snapshot(&self) -> AppStateSnapshot {
        let mut account_summaries = Vec::with_capacity(self.accounts.len());
        let mut online_count = 0usize;
        let mut total_unread_voicemails = 0u32;
        let mut has_urgent_voicemail = false;

        for profile in &self.accounts {
            let (status, local_sip_addr) = if !profile.enabled {
                (AccountRegistrationStatus::Disabled, None)
            } else if let Some(running) = self.engines.get(&profile.id) {
                (running.status.clone(), Some(running.local_sip_addr))
            } else if self.pending_dns.contains_key(&profile.id) {
                (AccountRegistrationStatus::Registering, None)
            } else if let Some(failed) = self.failed_accounts.get(&profile.id) {
                (failed.clone(), None)
            } else {
                (AccountRegistrationStatus::Disabled, None)
            };

            if status.is_online() {
                online_count += 1;
            }
            let voicemail =
                if !profile.enabled || profile.voicemail_mwi == VoicemailMwiPolicy::Disabled {
                    AccountVoicemailSummary {
                        effective_target: profile
                            .enabled
                            .then(|| profile.resolve_voicemail_target(None))
                            .flatten(),
                        ..AccountVoicemailSummary::default()
                    }
                } else {
                    let st = self
                        .voicemail_states
                        .get(&profile.id)
                        .cloned()
                        .unwrap_or_default();
                    let effective_target =
                        profile.resolve_voicemail_target(st.message_account.as_deref());
                    let summary = AccountVoicemailSummary {
                        messages_waiting: st.messages_waiting,
                        new_messages: st.new_messages,
                        old_messages: st.old_messages,
                        urgent_new: st.urgent_new,
                        urgent_old: st.urgent_old,
                        message_account: st.message_account,
                        effective_target,
                    };
                    let unread = summary.unread_count();
                    total_unread_voicemails = total_unread_voicemails.saturating_add(unread);
                    if summary.messages_waiting && summary.urgent_new > 0 {
                        has_urgent_voicemail = true;
                    }
                    summary
                };
            let is_default_outbound =
                self.preferences.default_outbound_account.as_ref() == Some(&profile.id);
            account_summaries.push(AccountRuntimeSummary {
                profile: profile.clone(),
                status,
                local_sip_addr,
                is_default_outbound,
                has_password: self.accounts_with_password.contains(&profile.id),
                voicemail,
            });
        }

        let active_calls = self
            .calls
            .iter()
            .map(|c| {
                let has_audio_focus = self
                    .focused_call
                    .as_ref()
                    .is_some_and(|(acc, cid)| acc == &c.account_id && cid == &c.call_id);
                let (signaling_transport, configured_srtp) = self
                    .accounts
                    .iter()
                    .find(|a| a.id == c.account_id)
                    .map(|a| (a.transport, a.srtp_policy))
                    .unwrap_or((SipTransportKind::Udp, SrtpPolicy::Disabled));
                ActiveCallLine {
                    account_id: c.account_id.clone(),
                    account_label: c.account_label.clone(),
                    call_id: c.call_id.clone(),
                    direction: c.direction,
                    peer_display: c.peer_display.clone(),
                    peer_target: c.peer_target.clone(),
                    phase: c.phase.clone(),
                    started_at_epoch_ms: c.started_at_epoch_ms,
                    connected_at_epoch_ms: c.connected_at_epoch_ms,
                    negotiated_codec: c.negotiated_codec.clone(),
                    signaling_transport,
                    configured_srtp,
                    srtp_active: c.srtp_active,
                    has_audio_focus,
                    is_voicemail_call: c.is_voicemail_call,
                    dtmf_history: format_dtmf_history(&c.tx_dtmf, &c.rx_dtmf),
                    last_transfer_status: c.last_transfer_status.clone(),
                }
            })
            .collect();

        let (
            audio_devices,
            mic_vu_level,
            mic_test_phase,
            tone_playing,
            ringtone_preview_playing,
            aec_delay_ms,
            aec_erle_db,
            aec_dump,
        ) = if let Some(rt) = &self.audio_runtime {
            let metrics = rt.aec_metrics();
            (
                rt.devices_arc(),
                rt.mic_vu_level(),
                rt.mic_test_phase(),
                rt.is_tone_playing(),
                rt.is_ringtone_preview_playing(),
                metrics.delay_ms,
                (metrics.erle_db_x10 as f32) / 10.0,
                rt.aec_dump_status(),
            )
        } else {
            (
                Arc::new(AudioDeviceList::default()),
                0.0,
                MicTestPhase::Idle,
                false,
                false,
                0,
                0.0,
                bmphone_audio::AecDumpStatus::default(),
            )
        };

        let last_black_box_call = self
            .focused_call
            .clone()
            .or_else(|| {
                self.calls
                    .first()
                    .map(|c| (c.account_id.clone(), c.call_id.clone()))
            })
            .or_else(|| self.black_box_order.back().cloned());

        let mut contact_blf: HashMap<ContactId, ContactBlfSummary> = HashMap::new();
        for contact in self.contacts.iter().filter(|c| c.blf_enabled) {
            if let Some((acc_id, is_enabled)) = self.resolve_blf_account(contact) {
                let is_registered = is_enabled
                    && self
                        .engines
                        .get(&acc_id)
                        .is_some_and(|running| running.status.is_online());
                let (status, remote_party, note) = if !is_registered {
                    (
                        ContactBlfStatus::Offline,
                        None,
                        Some("Line offline".to_string()),
                    )
                } else if let Some(profile) = self.accounts.iter().find(|a| a.id == acc_id) {
                    if let Some(key) = canonical_blf_key(&contact.target, profile) {
                        if let Some(st) = self.blf_states.get(&(acc_id.clone(), key)) {
                            let mapped = match st.status {
                                BlfStatus::Idle => ContactBlfStatus::Idle,
                                BlfStatus::Ringing => ContactBlfStatus::Ringing,
                                BlfStatus::Busy => ContactBlfStatus::Busy,
                                BlfStatus::Offline => ContactBlfStatus::Offline,
                                BlfStatus::Unavailable => ContactBlfStatus::Unavailable,
                            };
                            (mapped, st.remote_party.clone(), st.note.clone())
                        } else {
                            (ContactBlfStatus::Offline, None, None)
                        }
                    } else {
                        (ContactBlfStatus::Offline, None, None)
                    }
                } else {
                    (ContactBlfStatus::Offline, None, None)
                };
                contact_blf.insert(
                    contact.id.clone(),
                    ContactBlfSummary {
                        status,
                        account_id: acc_id,
                        remote_party,
                        note,
                    },
                );
            }
        }

        AppStateSnapshot {
            accounts: account_summaries,
            default_outbound_account: self.preferences.default_outbound_account.clone(),
            online_account_count: online_count,
            total_unread_voicemails,
            has_urgent_voicemail,
            contacts: Arc::clone(&self.contacts),
            contact_blf,
            recents: Arc::clone(&self.recents),
            active_calls,
            focused_call: self.focused_call.clone(),
            last_call_outcome: self.last_call_outcome.clone(),
            last_black_box_call,
            muted: self.audio_hub.is_muted(),
            unread_missed_calls: self.unread_missed_calls,
            preferences: Arc::clone(&self.preferences),
            voice_vis: self.audio_hub.voice_telemetry(),
            audio_devices,
            mic_vu_level,
            mic_test_phase,
            tone_playing,
            ringtone_preview_playing,
            aec_delay_ms,
            aec_erle_db,
            aec_dump,
            logs: self.logs.snapshot_arc(self.log_filter_level),
            tray_available: self.tray.is_available(),
        }
    }

    pub(super) fn cache_black_box(&mut self, account_id: AccountId, call_id: String, json: String) {
        let key = (account_id, call_id);
        if !self.black_boxes.contains_key(&key) {
            if self.black_box_order.len() >= MAX_CACHED_BLACK_BOXES {
                if let Some(oldest) = self.black_box_order.pop_front() {
                    self.black_boxes.remove(&oldest);
                }
            }
            self.black_box_order.push_back(key.clone());
        }
        self.black_boxes.insert(key, json);
    }

    pub(super) fn sync_tray_state(&self) {
        let total_enabled = self.accounts.iter().filter(|a| a.enabled).count();
        let online_accounts = self
            .engines
            .values()
            .filter(|r| r.status.is_online())
            .count();
        let has_error =
            !self.failed_accounts.is_empty() || self.engines.values().any(|r| r.status.is_error());

        let active_outbound_id = self
            .preferences
            .default_outbound_account
            .as_ref()
            .filter(|id| self.accounts.iter().any(|a| &a.id == *id && a.enabled))
            .or_else(|| self.accounts.iter().find(|a| a.enabled).map(|a| &a.id));

        let active_outbound_label = active_outbound_id
            .and_then(|id| self.accounts.iter().find(|a| &a.id == id))
            .map(|a| format!("{} ({})", a.label, a.username))
            .unwrap_or_else(|| "No Active Line".to_string());

        let accounts: Vec<TrayAccountSummary> = self
            .accounts
            .iter()
            .filter(|a| a.enabled)
            .map(|profile| {
                let runtime_status = if let Some(running) = self.engines.get(&profile.id) {
                    &running.status
                } else if self.pending_dns.contains_key(&profile.id) {
                    &AccountRegistrationStatus::Registering
                } else if let Some(failed) = self.failed_accounts.get(&profile.id) {
                    failed
                } else {
                    &AccountRegistrationStatus::Registering
                };
                let status = match runtime_status {
                    AccountRegistrationStatus::Failed { .. } => TrayAccountStatus::Error,
                    AccountRegistrationStatus::Registering
                    | AccountRegistrationStatus::Unregistering
                    | AccountRegistrationStatus::Disabled => TrayAccountStatus::Registering,
                    AccountRegistrationStatus::Registered { .. } => {
                        if self.preferences.do_not_disturb || profile.do_not_disturb {
                            TrayAccountStatus::DoNotDisturb
                        } else {
                            TrayAccountStatus::Online
                        }
                    }
                };
                TrayAccountSummary {
                    id: profile.id.0.clone(),
                    label: profile.label.clone(),
                    username: profile.username.clone(),
                    status,
                    is_active_outbound: active_outbound_id == Some(&profile.id),
                }
            })
            .collect();

        let calls: Vec<TrayCallSummary> = self
            .calls
            .iter()
            .map(|c| {
                let phase = match c.phase {
                    CallLinePhase::Incoming => TrayCallPhase::Incoming,
                    CallLinePhase::Dialing | CallLinePhase::Ringing | CallLinePhase::EarlyMedia => {
                        TrayCallPhase::OutboundRinging
                    }
                    CallLinePhase::Active => TrayCallPhase::Active,
                    CallLinePhase::OnHold {
                        local_hold,
                        remote_hold,
                    } => TrayCallPhase::OnHold {
                        local_hold,
                        remote_hold,
                    },
                };
                let is_focused = self
                    .focused_call
                    .as_ref()
                    .is_some_and(|(a, cid)| a == &c.account_id && cid == &c.call_id);
                TrayCallSummary {
                    account_id: c.account_id.0.clone(),
                    account_label: c.account_label.clone(),
                    call_id: c.call_id.clone(),
                    peer: c
                        .peer_display
                        .clone()
                        .unwrap_or_else(|| c.peer_target.clone()),
                    phase,
                    is_focused,
                }
            })
            .collect();

        let unread_voicemails: u32 = self
            .accounts
            .iter()
            .filter(|a| a.enabled && a.voicemail_mwi != VoicemailMwiPolicy::Disabled)
            .filter_map(|a| self.voicemail_states.get(&a.id))
            .map(AccountMwiState::unread_count)
            .fold(0u32, u32::saturating_add);

        self.tray.update_state(&TrayState {
            active_outbound_label,
            online_accounts,
            total_enabled_accounts: total_enabled,
            has_error,
            do_not_disturb: self.preferences.do_not_disturb,
            in_call: !self.calls.is_empty(),
            muted: self.audio_hub.is_muted(),
            unread_missed_calls: self.unread_missed_calls,
            unread_voicemails,
            accounts,
            calls,
        });
    }

    pub(super) fn next_unique_token(&mut self) -> String {
        let seq = self.next_id_seq;
        self.next_id_seq = self.next_id_seq.saturating_add(1);
        format!("{}-{seq}", now_epoch_ms())
    }

    pub(super) fn sync_audio_preferences(&self) {
        if let Some(rt) = &self.audio_runtime {
            let a = &self.preferences.audio;
            rt.apply_settings(AudioEngineSettings {
                input_device: a.input_device.clone(),
                output_device: a.output_device.clone(),
                ringtone_id: a.ringtone_id.clone(),
                custom_ringtone_pcm: self.custom_ringtone_pcm.clone(),
                aec3_enabled: a.aec3_enabled,
                aec_engine: to_aec_engine_kind(a.aec_backend),
                mic_gain_db: a.mic_gain_db,
                speaker_gain_db: a.speaker_gain_db,
                mic_agc: to_dsp_level(a.mic_agc),
                mic_noise_suppression: to_dsp_level(a.mic_noise_suppression),
                speaker_agc: to_dsp_level(a.speaker_agc),
            });
        }
    }

    fn compute_audio_call_state(&self) -> AudioCallState {
        let focused = self.focused_call.as_ref().and_then(|(acc, cid)| {
            self.calls
                .iter()
                .find(|c| &c.account_id == acc && &c.call_id == cid)
        });
        let voice_active = focused
            .is_some_and(|c| matches!(c.phase, CallLinePhase::EarlyMedia | CallLinePhase::Active));
        let alert_tone = if voice_active {
            AlertToneMode::None
        } else if focused.is_some_and(|c| matches!(c.phase, CallLinePhase::Ringing)) {
            AlertToneMode::OutboundRingback
        } else if !self.preferences.do_not_disturb
            && self
                .calls
                .iter()
                .any(|c| matches!(c.phase, CallLinePhase::Incoming))
        {
            AlertToneMode::IncomingRingtone
        } else {
            AlertToneMode::None
        };
        AudioCallState {
            voice_active,
            alert_tone,
        }
    }

    pub(super) fn sync_audio_call_state(&mut self) {
        if self.should_quit {
            return;
        }
        let next = self.compute_audio_call_state();
        if next != self.last_audio_call_state {
            self.last_audio_call_state = next;
            if let Some(rt) = &self.audio_runtime {
                rt.set_call_state(next);
            }
        }
    }

    pub(super) fn install_decoded_custom_ringtone(
        &mut self,
        display_name: String,
        ext: &str,
        raw_bytes: &[u8],
        pcm: Arc<[i16]>,
    ) -> Result<(), CoreError> {
        let dest = self.storage.install_custom_ringtone_bytes(ext, raw_bytes)?;
        let p = Arc::make_mut(&mut self.preferences);
        p.audio.custom_ringtone_path = Some(dest.to_string_lossy().into_owned());
        p.audio.custom_ringtone_name = Some(display_name.clone());
        p.audio.ringtone_id = bmphone_audio::CUSTOM_RINGTONE_ID.to_string();
        self.custom_ringtone_pcm = Some(pcm);
        self.save_preferences_now()?;
        self.sync_audio_preferences();
        self.logs.push(
            LogLevel::Info,
            "AUDIO",
            format!("Loaded custom ringtone: {display_name}"),
        );
        Ok(())
    }

    pub(super) fn shutdown_all_engines(&mut self) {
        self.notifications.dismiss_all();
        let _ = self.flush_dirty_preferences();
        let ids: Vec<AccountId> = self.engines.keys().cloned().collect();
        for id in ids {
            self.stop_account_engine(&id);
        }
        self.audio_hub.clear_focus();
        self.audio_hub.set_muted(false);
        if let Some(rt) = &self.audio_runtime {
            rt.set_call_state(AudioCallState::default());
            rt.shutdown();
        }
    }
}

impl Drop for PhoneController {
    fn drop(&mut self) {
        self.shutdown_all_engines();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_reuses_arc_slices_and_debounces_preference_flushes() {
        let dir = std::env::temp_dir().join(format!(
            "bmphone-stage1-test-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let cfg_dir = dir.join("cfg");
        let data_dir = dir.join("data");
        let storage = StorageManager::new(&cfg_dir, &data_dir);
        let deps = ControllerDeps {
            storage: storage.clone(),
            credentials: Arc::new(bmphone_platform::InMemoryCredentialStore::default()),
            logs: Arc::new(AppLogBuffer::default()),
            audio_hub: Arc::new(SingleFocusAudioHub::new()),
            audio_runtime: None,
            tray: Arc::new(bmphone_platform::NoopTrayBackend),
            notifications: Arc::new(bmphone_platform::NoopNotificationBackend),
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        };
        let mut ctrl = PhoneController::boot(deps).expect("boot");
        let s1 = ctrl.snapshot();
        let s2 = ctrl.snapshot();
        assert!(Arc::ptr_eq(&s1.contacts, &s2.contacts));
        assert!(Arc::ptr_eq(&s1.preferences, &s2.preferences));
        assert!(Arc::ptr_eq(&s1.logs, &s2.logs));

        let mut updated = (*s2.preferences).clone();
        updated.audio.mic_gain_db = 9.5;
        ctrl.handle_command(UiCommand::UpdatePreferences {
            preferences: updated,
        })
        .expect("update prefs");
        // In-memory snapshot reflects new gain immediately, while disk write is debounced until flush/drop.
        assert!((ctrl.snapshot().preferences.audio.mic_gain_db - 9.5).abs() < 1e-4);
        assert!((storage.load_preferences().expect("load").audio.mic_gain_db - 0.0).abs() < 1e-4);

        drop(ctrl);
        assert!((storage.load_preferences().expect("load").audio.mic_gain_db - 9.5).abs() < 1e-4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fqdn_account_resolves_dns_asynchronously_without_blocking_snapshot() {
        let dir = std::env::temp_dir().join(format!(
            "bmphone-stage4-dns-test-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let storage = StorageManager::new(dir.join("cfg"), dir.join("data"));
        let deps = ControllerDeps {
            storage,
            credentials: Arc::new(bmphone_platform::InMemoryCredentialStore::default()),
            logs: Arc::new(AppLogBuffer::default()),
            audio_hub: Arc::new(SingleFocusAudioHub::new()),
            audio_runtime: None,
            tray: Arc::new(bmphone_platform::NoopTrayBackend),
            notifications: Arc::new(bmphone_platform::NoopNotificationBackend),
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        };
        let mut ctrl = PhoneController::boot(deps).expect("boot");
        let acc_id = AccountId::new("fqdn-localhost").expect("id");
        let profile = AccountProfile {
            id: acc_id.clone(),
            label: "Localhost FQDN".to_string(),
            display_name: None,
            username: "1001".to_string(),
            domain: "localhost".to_string(),
            registrar_host: "localhost".to_string(),
            registrar_port: 55060,
            transport: SipTransportKind::Udp,
            srtp_policy: SrtpPolicy::Disabled,
            allow_lab_cleartext_sdes: false,
            tls_accept_invalid_certs: false,
            tls_server_name: None,
            tls_ca_cert_pem: None,
            expires_secs: 0,
            dtmf_mode: bmphone_storage::DtmfMode::Rfc4733,
            preferred_codecs: bmphone_storage::CodecChoice::default_priority(),
            enabled: true,
            do_not_disturb: false,
            voicemail_mwi: VoicemailMwiPolicy::Auto,
            voicemail_target: None,
            pickup_prefix: bmphone_storage::DEFAULT_PICKUP_PREFIX.to_string(),
        };
        ctrl.handle_command(UiCommand::UpsertAccount {
            profile,
            password: None,
        })
        .expect("upsert fqdn account");

        // Immediately reports Registering while background DNS worker resolves `localhost`,
        // then transitions to Registered with a bound local SIP socket once `tick()` drains DNS.
        let deadline = Instant::now() + Duration::from_secs(2);
        while ctrl.account_local_sip_addr(&acc_id).is_none() && Instant::now() < deadline {
            ctrl.tick();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(ctrl.account_local_sip_addr(&acc_id).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tray_actions_sync_state_and_route_missed_calls_and_mute() {
        use std::sync::Mutex;

        #[derive(Default)]
        struct MockTray {
            states: Mutex<Vec<TrayState>>,
            actions: Mutex<VecDeque<TrayAction>>,
        }

        impl TrayBackend for MockTray {
            fn is_available(&self) -> bool {
                true
            }
            fn update_state(&self, state: &TrayState) {
                self.states.lock().unwrap().push(state.clone());
            }
            fn poll_action(&self) -> Option<TrayAction> {
                self.actions.lock().unwrap().pop_front()
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "bmphone-tray-ctrl-test-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let storage = StorageManager::new(dir.join("cfg"), dir.join("data"));
        let tray = Arc::new(MockTray::default());
        let deps = ControllerDeps {
            storage,
            credentials: Arc::new(bmphone_platform::InMemoryCredentialStore::default()),
            logs: Arc::new(AppLogBuffer::default()),
            audio_hub: Arc::new(SingleFocusAudioHub::new()),
            audio_runtime: None,
            tray: Arc::clone(&tray) as Arc<dyn TrayBackend>,
            notifications: Arc::new(bmphone_platform::NoopNotificationBackend),
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        };
        let mut ctrl = PhoneController::boot(deps).expect("boot");
        ctrl.unread_missed_calls = 3;

        let acc1 = AccountProfile::new(
            AccountId::new("acc-1").expect("id1"),
            "Office",
            "1001",
            "127.0.0.1",
            "127.0.0.1",
        );
        let acc2 = AccountProfile::new(
            AccountId::new("acc-2").expect("id2"),
            "Support",
            "1002",
            "127.0.0.1",
            "127.0.0.1",
        );
        ctrl.handle_command(UiCommand::UpsertAccount {
            profile: acc1,
            password: None,
        })
        .expect("upsert1");
        ctrl.handle_command(UiCommand::UpsertAccount {
            profile: acc2,
            password: None,
        })
        .expect("upsert2");

        {
            let states = tray.states.lock().unwrap();
            let last = states.last().expect("tray state");
            assert_eq!(last.accounts.len(), 2);
            assert!(last.accounts[0].is_active_outbound);
            assert_eq!(last.unread_missed_calls, 3);
        }

        {
            let mut q = tray.actions.lock().unwrap();
            q.push_back(TrayAction::SetMuted(true));
            q.push_back(TrayAction::SelectOutboundAccount("acc-2".to_string()));
            q.push_back(TrayAction::ShowMissedCalls);
        }
        ctrl.tick();

        assert!(ctrl.snapshot().muted);
        assert_eq!(ctrl.snapshot().unread_missed_calls, 0);
        assert!(ctrl.take_window_raise_request());
        assert!(ctrl.take_open_missed_history_request());

        let states = tray.states.lock().unwrap();
        let final_state = states.last().expect("final tray state");
        assert!(final_state.muted);
        assert_eq!(final_state.unread_missed_calls, 0);
        assert_eq!(final_state.active_outbound_label, "Support (1002)");
        assert!(final_state.accounts[1].is_active_outbound);

        drop(ctrl);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn call_lifecycle_updates_tray_phase_and_resets_mute_on_termination() {
        use std::sync::Mutex;

        #[derive(Default)]
        struct MockTray {
            states: Mutex<Vec<TrayState>>,
            actions: Mutex<VecDeque<TrayAction>>,
        }

        impl TrayBackend for MockTray {
            fn is_available(&self) -> bool {
                true
            }
            fn update_state(&self, state: &TrayState) {
                self.states.lock().unwrap().push(state.clone());
            }
            fn poll_action(&self) -> Option<TrayAction> {
                self.actions.lock().unwrap().pop_front()
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "bmphone-tray-call-lifecycle-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let storage = StorageManager::new(dir.join("cfg"), dir.join("data"));
        let tray = Arc::new(MockTray::default());
        let deps = ControllerDeps {
            storage,
            credentials: Arc::new(bmphone_platform::InMemoryCredentialStore::default()),
            logs: Arc::new(AppLogBuffer::default()),
            audio_hub: Arc::new(SingleFocusAudioHub::new()),
            audio_runtime: None,
            tray: Arc::clone(&tray) as Arc<dyn TrayBackend>,
            notifications: Arc::new(bmphone_platform::NoopNotificationBackend),
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        };
        let mut ctrl = PhoneController::boot(deps).expect("boot");

        let acc_id = AccountId::new("acc-1").expect("acc");
        let acc = AccountProfile::new(acc_id.clone(), "Work", "1001", "127.0.0.1", "127.0.0.1");
        ctrl.handle_command(UiCommand::UpsertAccount {
            profile: acc,
            password: None,
        })
        .expect("upsert");

        let visual_of = |tray_ref: &MockTray| {
            let states = tray_ref.states.lock().unwrap();
            let last = states.last().expect("tray state").clone();
            let vis = bmphone_platform::resolve_tray_handset_visual(&last, 0);
            (last, vis)
        };

        // Registered idle -> green hollow handset, no dot.
        let now = Instant::now();
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::RegistrationChanged(bmsip_core::dialog::RegistrationState::Registered {
                expires_secs: 300,
                refresh_at: now + Duration::from_secs(240),
                expires_at: now + Duration::from_secs(300),
            }),
        );
        ctrl.sync_tray_state();
        let (st, vis) = visual_of(&tray);
        assert_eq!(st.online_accounts, 1);
        assert_eq!(
            vis,
            bmphone_platform::TrayHandsetVisual {
                handset_color: bmphone_platform::icon::TRAY_ONLINE_GREEN_RGBA,
                handset_filled: false,
                badge_dot: None,
            }
        );

        // OutboundCallStarted -> CallRinging -> EarlyMediaStarted must stay OutboundRinging (not In Call).
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::OutboundCallStarted {
                call_id: "c-out".to_string(),
            },
        );
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::CallRinging {
                call_id: "c-out".to_string(),
                status_code: 180,
            },
        );
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::EarlyMediaStarted {
                call_id: "c-out".to_string(),
                codec: "PCMU/8000".to_string(),
                remote_rtp: std::net::SocketAddr::from(([127, 0, 0, 1], 40000)),
            },
        );
        ctrl.sync_tray_state();
        let (st, vis) = visual_of(&tray);
        assert_eq!(st.calls.len(), 1);
        assert_eq!(st.calls[0].phase, TrayCallPhase::OutboundRinging);
        assert_eq!(
            vis.handset_color,
            bmphone_platform::icon::BRAND_ORANGE_B_RGBA
        );
        assert_eq!(
            vis.badge_dot,
            Some(bmphone_platform::icon::BRAND_BLUE_M_RGBA)
        );

        // CallEstablished -> Active (filled orange + blue dot).
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::CallEstablished {
                call_id: "c-out".to_string(),
                codec: "PCMU/8000".to_string(),
                remote_rtp: std::net::SocketAddr::from(([127, 0, 0, 1], 40000)),
            },
        );
        ctrl.sync_tray_state();
        let (st, vis) = visual_of(&tray);
        assert_eq!(st.calls[0].phase, TrayCallPhase::Active);
        assert!(vis.handset_filled);
        assert_eq!(
            vis.handset_color,
            bmphone_platform::icon::BRAND_ORANGE_B_RGBA
        );
        assert_eq!(
            vis.badge_dot,
            Some(bmphone_platform::icon::BRAND_BLUE_M_RGBA)
        );

        // SetMuted(true) -> dot turns red while handset stays solid orange.
        ctrl.handle_command(UiCommand::SetMuted { muted: true })
            .expect("mute");
        let (st, vis) = visual_of(&tray);
        assert!(st.muted);
        assert_eq!(
            vis.badge_dot,
            Some(bmphone_platform::icon::TRAY_ERROR_RED_RGBA)
        );

        // SetHold(true) -> amber handset + red muted dot; SetHold(false) -> Active again.
        ctrl.handle_command(UiCommand::SetHold {
            account_id: acc_id.clone(),
            call_id: "c-out".to_string(),
            hold: true,
        })
        .expect("hold");
        let (st, vis) = visual_of(&tray);
        assert!(matches!(
            st.calls[0].phase,
            TrayCallPhase::OnHold {
                local_hold: true,
                ..
            }
        ));
        assert_eq!(
            vis.handset_color,
            bmphone_platform::icon::TRAY_HOLD_AMBER_RGBA
        );
        assert_eq!(
            vis.badge_dot,
            Some(bmphone_platform::icon::TRAY_ERROR_RED_RGBA)
        );

        ctrl.handle_command(UiCommand::SetHold {
            account_id: acc_id.clone(),
            call_id: "c-out".to_string(),
            hold: false,
        })
        .expect("resume");
        let (st, vis) = visual_of(&tray);
        assert_eq!(st.calls[0].phase, TrayCallPhase::Active);
        assert_eq!(
            vis.handset_color,
            bmphone_platform::icon::BRAND_ORANGE_B_RGBA
        );

        // CallTerminated while muted MUST clear `muted` and return to hollow green with no dot.
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::CallTerminated {
                call_id: "c-out".to_string(),
                status_code: Some(200),
                reason: "BYE".to_string(),
                answered_elsewhere: false,
                black_box_json: String::new(),
            },
        );
        ctrl.sync_tray_state();
        let (st, vis) = visual_of(&tray);
        assert!(!st.muted);
        assert!(!st.in_call);
        assert!(!vis.handset_filled);
        assert_eq!(
            vis.handset_color,
            bmphone_platform::icon::TRAY_ONLINE_GREEN_RGBA
        );
        assert_eq!(vis.badge_dot, None);

        // Unanswered IncomingCall -> Ringing green hollow<->filled + Missed orange dot on cancel.
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::IncomingCall {
                call_id: "c-in".to_string(),
                from: "sip:1003@127.0.0.1".to_string(),
                to: "sip:1001@127.0.0.1".to_string(),
            },
        );
        ctrl.sync_tray_state();
        let (st, vis) = visual_of(&tray);
        assert_eq!(st.calls[0].phase, TrayCallPhase::Incoming);
        assert_eq!(
            vis.handset_color,
            bmphone_platform::icon::TRAY_ONLINE_GREEN_RGBA
        );
        assert!(vis.handset_filled);
        assert_eq!(
            vis.badge_dot,
            Some(bmphone_platform::icon::BRAND_BLUE_M_RGBA)
        );

        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::CallTerminated {
                call_id: "c-in".to_string(),
                status_code: Some(487),
                reason: "Request Terminated".to_string(),
                answered_elsewhere: false,
                black_box_json: String::new(),
            },
        );
        ctrl.sync_tray_state();
        let (st, vis) = visual_of(&tray);
        assert_eq!(st.unread_missed_calls, 1);
        assert!(!vis.handset_filled);
        assert_eq!(
            vis.handset_color,
            bmphone_platform::icon::TRAY_ONLINE_GREEN_RGBA
        );
        assert_eq!(
            vis.badge_dot,
            Some(bmphone_platform::icon::BRAND_ORANGE_B_RGBA)
        );

        // Clicking Missed Calls in tray clears the orange badge dot.
        tray.actions
            .lock()
            .unwrap()
            .push_back(TrayAction::ShowMissedCalls);
        ctrl.tick();
        let (st, vis) = visual_of(&tray);
        assert_eq!(st.unread_missed_calls, 0);
        assert_eq!(vis.badge_dot, None);

        drop(ctrl);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notification_lifecycle_dismisses_missed_calls_voicemails_and_shutdown() {
        use bmphone_platform::IncomingCallNotification;
        use std::sync::Mutex;

        #[derive(Default)]
        struct SpyNotifications {
            actions: Mutex<VecDeque<NotificationAction>>,
            missed_shown: Mutex<Vec<(String, String)>>,
            missed_dismissed: Mutex<usize>,
            vm_shown: Mutex<Vec<(String, u32)>>,
            vm_dismissed: Mutex<Vec<String>>,
            all_dismissed: Mutex<usize>,
        }

        impl NotificationBackend for SpyNotifications {
            fn show_incoming_call(&self, _call: &IncomingCallNotification) {}
            fn dismiss_incoming_call(&self, _account_id: &str, _call_id: &str) {}
            fn notify_missed_call(&self, caller_display: &str, account_label: &str) {
                self.missed_shown
                    .lock()
                    .unwrap()
                    .push((caller_display.to_string(), account_label.to_string()));
            }
            fn dismiss_missed_calls(&self) {
                *self.missed_dismissed.lock().unwrap() += 1;
            }
            fn notify_voicemail(
                &self,
                account_id: &str,
                _account_label: &str,
                new_count: u32,
                _urgent_count: u32,
            ) {
                self.vm_shown
                    .lock()
                    .unwrap()
                    .push((account_id.to_string(), new_count));
            }
            fn dismiss_voicemail(&self, account_id: &str) {
                self.vm_dismissed
                    .lock()
                    .unwrap()
                    .push(account_id.to_string());
            }
            fn dismiss_all(&self) {
                *self.all_dismissed.lock().unwrap() += 1;
            }
            fn poll_action(&self) -> Option<NotificationAction> {
                self.actions.lock().unwrap().pop_front()
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "bmphone-notify-lifecycle-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let storage = StorageManager::new(dir.join("cfg"), dir.join("data"));
        let notify = Arc::new(SpyNotifications::default());
        let deps = ControllerDeps {
            storage,
            credentials: Arc::new(bmphone_platform::InMemoryCredentialStore::default()),
            logs: Arc::new(AppLogBuffer::default()),
            audio_hub: Arc::new(SingleFocusAudioHub::new()),
            audio_runtime: None,
            tray: Arc::new(bmphone_platform::NoopTrayBackend),
            notifications: Arc::clone(&notify) as Arc<dyn NotificationBackend>,
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        };
        let mut ctrl = PhoneController::boot(deps).expect("boot");

        let acc_id = AccountId::new("acc-1").expect("acc");
        let mut acc = AccountProfile::new(acc_id.clone(), "Work", "1001", "127.0.0.1", "127.0.0.1");
        acc.voicemail_target = Some("*97".to_string());
        ctrl.handle_command(UiCommand::UpsertAccount {
            profile: acc,
            password: None,
        })
        .expect("upsert");

        // 1. MWI unread > 0 notifies; subsequent MWI = 0 dismisses voicemail notification.
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::VoicemailUpdated {
                messages_waiting: true,
                new_messages: 2,
                old_messages: 0,
                urgent_new: 0,
                urgent_old: 0,
                message_account: None,
            },
        );
        assert_eq!(*notify.vm_shown.lock().unwrap(), vec![("acc-1".into(), 2)]);

        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::VoicemailUpdated {
                messages_waiting: false,
                new_messages: 0,
                old_messages: 2,
                urgent_new: 0,
                urgent_old: 0,
                message_account: None,
            },
        );
        assert_eq!(
            *notify.vm_dismissed.lock().unwrap(),
            vec!["acc-1".to_string()]
        );

        // 2. NotificationAction::ShowMissedCalls raises window, opens missed view, and dismisses banners.
        notify
            .actions
            .lock()
            .unwrap()
            .push_back(NotificationAction::ShowMissedCalls);
        ctrl.tick();
        assert!(ctrl.take_window_raise_request());
        assert!(ctrl.take_open_missed_history_request());
        assert_eq!(*notify.missed_dismissed.lock().unwrap(), 1);

        // 3. ClearUnreadMissedCalls also invokes dismiss_missed_calls.
        ctrl.handle_command(UiCommand::ClearUnreadMissedCalls)
            .expect("clear unread missed");
        assert_eq!(*notify.missed_dismissed.lock().unwrap(), 2);

        // 4. Shutdown closes any remaining notifications cleanly.
        ctrl.handle_command(UiCommand::Shutdown).expect("shutdown");
        assert!(*notify.all_dismissed.lock().unwrap() >= 1);

        drop(ctrl);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blf_subscription_state_mapping_and_directed_pickup_work() {
        let dir = std::env::temp_dir().join(format!(
            "bmphone-blf-test-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let storage = StorageManager::new(dir.join("cfg"), dir.join("data"));
        let deps = ControllerDeps {
            storage,
            credentials: Arc::new(bmphone_platform::InMemoryCredentialStore::default()),
            logs: Arc::new(AppLogBuffer::default()),
            audio_hub: Arc::new(SingleFocusAudioHub::new()),
            audio_runtime: None,
            tray: Arc::new(bmphone_platform::NoopTrayBackend),
            notifications: Arc::new(bmphone_platform::NoopNotificationBackend),
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        };
        let mut ctrl = PhoneController::boot(deps).expect("boot");

        let acc_id = AccountId::new("work").expect("acc");
        let acc = AccountProfile::new(acc_id.clone(), "Work", "1001", "asterisk", "127.0.0.1");
        ctrl.handle_command(UiCommand::UpsertAccount {
            profile: acc,
            password: None,
        })
        .expect("upsert acc");

        let cid = ContactId::new("c-bob").expect("cid");
        let contact = ContactEntry {
            id: cid.clone(),
            display_name: "Bob".to_string(),
            target: "1002".to_string(),
            group: None,
            preferred_account: None,
            notes: None,
            blf_enabled: true,
            created_at_epoch_ms: 1_700_000_000_000,
        };
        ctrl.handle_command(UiCommand::UpsertContact { contact })
            .expect("upsert contact");
        assert_eq!(
            ctrl.snapshot().contacts[0].preferred_account.as_ref(),
            Some(&acc_id),
            "BLF contact without explicit preferred_account must auto-pin to concrete line"
        );

        assert_eq!(
            ctrl.engines
                .get(&acc_id)
                .expect("running")
                .subscribed_blf_targets,
            vec![SipUri::parse("sip:1002@asterisk").expect("uri")]
        );
        // Offline before REGISTER completes.
        assert_eq!(
            ctrl.snapshot().contact_blf.get(&cid).map(|b| b.status),
            Some(ContactBlfStatus::Offline)
        );

        let now = Instant::now();
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::RegistrationChanged(bmsip_core::dialog::RegistrationState::Registered {
                expires_secs: 300,
                refresh_at: now + Duration::from_secs(240),
                expires_at: now + Duration::from_secs(300),
            }),
        );

        // NOTIFY with registrar IP:port and parameter suffix still maps to bare contact target `"1002"`.
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::BlfUpdated {
                target_uri: "sip:1002@127.0.0.1:5060".to_string(),
                status: BlfStatus::Offline,
                remote_uri: None,
                remote_display: None,
                pickup_replaces: None,
                note: Some("Extension unregistered".to_string()),
            },
        );
        let offline_blf = ctrl
            .snapshot()
            .contact_blf
            .get(&cid)
            .cloned()
            .expect("offline blf");
        assert_eq!(offline_blf.status, ContactBlfStatus::Offline);
        assert_eq!(offline_blf.note.as_deref(), Some("Extension unregistered"));

        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::BlfUpdated {
                target_uri: "sip:1002@127.0.0.1:5060".to_string(),
                status: BlfStatus::Unavailable,
                remote_uri: None,
                remote_display: None,
                pickup_replaces: None,
                note: Some("403 Forbidden".to_string()),
            },
        );
        let unavail_blf = ctrl
            .snapshot()
            .contact_blf
            .get(&cid)
            .cloned()
            .expect("unavailable blf");
        assert_eq!(unavail_blf.status, ContactBlfStatus::Unavailable);
        assert_eq!(unavail_blf.note.as_deref(), Some("403 Forbidden"));

        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::BlfUpdated {
                target_uri: "sip:1002@127.0.0.1:5060".to_string(),
                status: BlfStatus::Idle,
                remote_uri: None,
                remote_display: None,
                pickup_replaces: None,
                note: None,
            },
        );
        assert_eq!(
            ctrl.snapshot().contact_blf.get(&cid).map(|b| b.status),
            Some(ContactBlfStatus::Idle)
        );

        let replaces = ReplacesHeader::new("cid-99", "to-tag", "from-tag").with_early_only(true);
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::BlfUpdated {
                target_uri: "sip:1002@asterisk".to_string(),
                status: BlfStatus::Ringing,
                remote_uri: Some("sip:1003@asterisk".to_string()),
                remote_display: Some("Alice".to_string()),
                pickup_replaces: Some(replaces.clone()),
                note: None,
            },
        );
        let snap = ctrl.snapshot();
        let blf = snap.contact_blf.get(&cid).expect("ringing blf");
        assert_eq!(blf.status, ContactBlfStatus::Ringing);
        assert_eq!(blf.remote_party.as_deref(), Some("Alice (1003)"));

        // Default prefix pickup (`**1002`).
        ctrl.handle_command(UiCommand::PickupBlfContact {
            contact_id: cid.clone(),
        })
        .expect("prefix pickup");
        let meta = ctrl
            .engines
            .get(&acc_id)
            .expect("running")
            .pending_outbound
            .back()
            .expect("pending pickup meta");
        assert_eq!(meta.peer_display.as_deref(), Some("Pickup Bob"));
        assert_eq!(meta.peer_target, "**1002@asterisk");

        // Switch account to empty pickup prefix (RFC 5359 INVITE + Replaces mode).
        let mut acc_replaces =
            AccountProfile::new(acc_id.clone(), "Work", "1001", "asterisk", "127.0.0.1");
        acc_replaces.pickup_prefix.clear();
        ctrl.handle_command(UiCommand::UpsertAccount {
            profile: acc_replaces,
            password: None,
        })
        .expect("update empty pickup prefix");
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::RegistrationChanged(bmsip_core::dialog::RegistrationState::Registered {
                expires_secs: 300,
                refresh_at: now + Duration::from_secs(240),
                expires_at: now + Duration::from_secs(300),
            }),
        );
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::BlfUpdated {
                target_uri: "sip:1002@asterisk".to_string(),
                status: BlfStatus::Ringing,
                remote_uri: Some("sip:1003@asterisk".to_string()),
                remote_display: None,
                pickup_replaces: Some(replaces),
                note: None,
            },
        );
        ctrl.handle_command(UiCommand::PickupBlfContact {
            contact_id: cid.clone(),
        })
        .expect("replaces pickup");
        let meta_rep = ctrl
            .engines
            .get(&acc_id)
            .expect("running")
            .pending_outbound
            .back()
            .expect("pending replaces pickup meta");
        assert_eq!(meta_rep.peer_display.as_deref(), Some("Pickup Bob"));
        assert_eq!(meta_rep.peer_target, "1002@asterisk");

        // Adding a second enabled PBX account and disabling "work" must keep BLF pinned to
        // "work" (Offline) with zero subscription leakage onto the second PBX.
        let other_id = AccountId::new("other-pbx").expect("other acc");
        let other_acc = AccountProfile::new(
            other_id.clone(),
            "Other",
            "2001",
            "other.local",
            "127.0.0.1",
        );
        ctrl.handle_command(UiCommand::UpsertAccount {
            profile: other_acc,
            password: None,
        })
        .expect("upsert other pbx");
        ctrl.handle_command(UiCommand::SetAccountEnabled {
            account_id: acc_id.clone(),
            enabled: false,
        })
        .expect("disable pinned pbx");
        assert!(
            ctrl.engines
                .get(&other_id)
                .expect("other running")
                .subscribed_blf_targets
                .is_empty(),
            "disabled pinned BLF contact must not subscribe on another PBX"
        );
        let pinned_off = ctrl.snapshot().contact_blf.get(&cid).cloned().expect("blf");
        assert_eq!(pinned_off.account_id, acc_id);
        assert_eq!(pinned_off.status, ContactBlfStatus::Offline);

        drop(ctrl);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn answered_elsewhere_cancels_ringing_call_without_missed_badge_or_notification() {
        use bmphone_platform::IncomingCallNotification;
        use std::sync::Mutex;

        #[derive(Default)]
        struct AeSpyNotifications {
            incoming_dismissed: Mutex<Vec<String>>,
            missed_shown: Mutex<Vec<(String, String)>>,
        }

        impl NotificationBackend for AeSpyNotifications {
            fn show_incoming_call(&self, _call: &IncomingCallNotification) {}
            fn dismiss_incoming_call(&self, _account_id: &str, call_id: &str) {
                self.incoming_dismissed
                    .lock()
                    .unwrap()
                    .push(call_id.to_string());
            }
            fn notify_missed_call(&self, caller_display: &str, account_label: &str) {
                self.missed_shown
                    .lock()
                    .unwrap()
                    .push((caller_display.to_string(), account_label.to_string()));
            }
            fn dismiss_missed_calls(&self) {}
            fn notify_voicemail(&self, _id: &str, _label: &str, _new: u32, _urgent: u32) {}
            fn dismiss_voicemail(&self, _id: &str) {}
            fn dismiss_all(&self) {}
            fn poll_action(&self) -> Option<NotificationAction> {
                None
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "bmphone-ae-test-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let storage = StorageManager::new(dir.join("cfg"), dir.join("data"));
        let notify = Arc::new(AeSpyNotifications::default());
        let deps = ControllerDeps {
            storage,
            credentials: Arc::new(bmphone_platform::InMemoryCredentialStore::default()),
            logs: Arc::new(AppLogBuffer::default()),
            audio_hub: Arc::new(SingleFocusAudioHub::new()),
            audio_runtime: None,
            tray: Arc::new(bmphone_platform::NoopTrayBackend),
            notifications: Arc::clone(&notify) as Arc<dyn NotificationBackend>,
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        };
        let mut ctrl = PhoneController::boot(deps).expect("boot");

        let acc_id = AccountId::new("work").expect("acc");
        let acc = AccountProfile::new(acc_id.clone(), "Work", "1001", "127.0.0.1", "127.0.0.1");
        ctrl.handle_command(UiCommand::UpsertAccount {
            profile: acc,
            password: None,
        })
        .expect("upsert");

        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::IncomingCall {
                call_id: "c-ae".to_string(),
                from: "sip:1003@127.0.0.1".to_string(),
                to: "sip:1001@127.0.0.1".to_string(),
            },
        );
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::CallTerminated {
                call_id: "c-ae".to_string(),
                status_code: Some(487),
                reason: "Request Terminated".to_string(),
                answered_elsewhere: true,
                black_box_json: String::new(),
            },
        );

        let snap = ctrl.snapshot();
        assert_eq!(snap.unread_missed_calls, 0);
        assert!(snap.last_call_outcome.is_none());
        assert!(notify.missed_shown.lock().unwrap().is_empty());
        assert_eq!(
            *notify.incoming_dismissed.lock().unwrap(),
            vec!["c-ae".to_string()]
        );
        assert_eq!(snap.recents.len(), 1);
        assert_eq!(
            snap.recents[0].outcome,
            bmphone_storage::CallOutcomeRecord::AnsweredElsewhere
        );
        assert_eq!(
            snap.recents[0].end_reason.as_deref(),
            Some("Answered elsewhere")
        );

        drop(ctrl);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn make_teardown_test_controller(tag: &str) -> (PhoneController, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "bmphone-{tag}-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let storage = StorageManager::new(dir.join("cfg"), dir.join("data"));
        let deps = ControllerDeps {
            storage,
            credentials: Arc::new(bmphone_platform::InMemoryCredentialStore::default()),
            logs: Arc::new(AppLogBuffer::default()),
            audio_hub: Arc::new(SingleFocusAudioHub::new()),
            audio_runtime: None,
            tray: Arc::new(bmphone_platform::NoopTrayBackend),
            notifications: Arc::new(bmphone_platform::NoopNotificationBackend),
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        };
        (PhoneController::boot(deps).expect("boot"), dir)
    }

    #[test]
    fn local_hangup_immediately_removes_active_call_releases_focus_and_records_single_history_entry(
    ) {
        let (mut ctrl, dir) = make_teardown_test_controller("instant-hangup");
        let acc_id = AccountId::new("work").expect("acc");
        let acc = AccountProfile::new(acc_id.clone(), "Work", "1001", "127.0.0.1", "127.0.0.1");
        ctrl.handle_command(UiCommand::UpsertAccount {
            profile: acc,
            password: None,
        })
        .expect("upsert");

        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::OutboundCallStarted {
                call_id: "c-fast".to_string(),
            },
        );
        let connected_at = now_epoch_ms().saturating_sub(15_000);
        ctrl.calls[0].connected_at_epoch_ms = Some(connected_at);
        ctrl.calls[0].phase = CallLinePhase::Active;

        ctrl.handle_command(UiCommand::Hangup {
            account_id: acc_id.clone(),
            call_id: "c-fast".to_string(),
        })
        .expect("hangup");

        // Call disappears from active UI and focus is released at 0 ms.
        assert!(ctrl.snapshot().active_calls.is_empty());
        assert!(ctrl.focused_call.is_none());
        assert_eq!(ctrl.closing_calls.len(), 1);
        let frozen_hangup = ctrl.closing_calls[0].hangup_at_epoch_ms.expect("hangup ts");
        // Simulate a 32 s network delay before CallTerminated arrives.
        ctrl.closing_calls[0].hangup_at_epoch_ms = Some(frozen_hangup);
        ctrl.closing_calls[0].connected_at_epoch_ms = Some(frozen_hangup.saturating_sub(15_000));

        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::CallTerminated {
                call_id: "c-fast".to_string(),
                status_code: Some(200),
                reason: "BYE".to_string(),
                answered_elsewhere: false,
                black_box_json: String::new(),
            },
        );
        // Duplicate termination must not create a second history record.
        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::CallTerminated {
                call_id: "c-fast".to_string(),
                status_code: Some(200),
                reason: "BYE".to_string(),
                answered_elsewhere: false,
                black_box_json: String::new(),
            },
        );

        let snap = ctrl.snapshot();
        assert!(ctrl.closing_calls.is_empty());
        assert!(snap.last_call_outcome.is_none());
        assert_eq!(snap.recents.len(), 1);
        assert_eq!(snap.recents[0].duration_secs, 15);
        assert_eq!(snap.recents[0].end_reason.as_deref(), Some("Ended by you"));

        drop(ctrl);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_cancel_ending_in_408_timeout_records_clean_cancelled_history_and_autosaves_black_box()
    {
        let (mut ctrl, dir) = make_teardown_test_controller("cancel-408");
        let acc_id = AccountId::new("nova").expect("acc");
        let acc = AccountProfile::new(acc_id.clone(), "Nova PBX", "36", "127.0.0.1", "127.0.0.1");
        ctrl.handle_command(UiCommand::UpsertAccount {
            profile: acc,
            password: None,
        })
        .expect("upsert");

        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::OutboundCallStarted {
                call_id: "c-early".to_string(),
            },
        );
        ctrl.calls[0].phase = CallLinePhase::EarlyMedia;

        ctrl.handle_command(UiCommand::Hangup {
            account_id: acc_id.clone(),
            call_id: "c-early".to_string(),
        })
        .expect("hangup");
        assert!(ctrl.snapshot().active_calls.is_empty());

        ctrl.process_engine_event(
            &acc_id,
            EngineEvent::CallTerminated {
                call_id: "c-early".to_string(),
                status_code: Some(408),
                reason: "CANCEL final response timeout".to_string(),
                answered_elsewhere: false,
                black_box_json: r#"{"call_id":"c-early","events":[]}"#.to_string(),
            },
        );

        let snap = ctrl.snapshot();
        assert_eq!(snap.recents.len(), 1);
        assert_eq!(
            snap.recents[0].outcome,
            bmphone_storage::CallOutcomeRecord::Failed {
                status_code: Some(487),
                reason: "Request Terminated".to_string(),
            }
        );
        assert_eq!(snap.recents[0].end_reason.as_deref(), Some("Cancelled"));

        let diag_dir = ctrl.storage.diagnostics_dir();
        let saved_json_count = std::fs::read_dir(&diag_dir)
            .expect("diagnostics dir")
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
            .count();
        assert_eq!(saved_json_count, 1);

        drop(ctrl);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_account_route_probe_tracks_ip_per_account_without_cross_rebind() {
        let (mut ctrl, dir) = make_teardown_test_controller("route-probe");
        let acc_a = AccountId::new("acc-a").expect("acc-a");
        let acc_b = AccountId::new("acc-b").expect("acc-b");
        let prof_a = AccountProfile::new(acc_a.clone(), "A", "1001", "127.0.0.1", "127.0.0.1");
        let prof_b = AccountProfile::new(acc_b.clone(), "B", "1002", "127.0.0.1", "127.0.0.1");
        ctrl.handle_command(UiCommand::UpsertAccount {
            profile: prof_a,
            password: None,
        })
        .expect("upsert a");
        ctrl.handle_command(UiCommand::UpsertAccount {
            profile: prof_b,
            password: None,
        })
        .expect("upsert b");

        let ip_a = IpAddr::V4(Ipv4Addr::new(10, 99, 99, 34));
        let ip_b = IpAddr::V4(Ipv4Addr::new(172, 21, 0, 1));
        ctrl.engines.get_mut(&acc_a).unwrap().last_route_ip = Some(ip_a);
        ctrl.engines.get_mut(&acc_b).unwrap().last_route_ip = Some(ip_b);

        // Simulate switching bind_ip to unspecified to test per-account probe isolation.
        ctrl.bind_ip = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
        ctrl.last_route_probe_at = Instant::now() - Duration::from_secs(10);
        ctrl.probe_outbound_route_change();

        // Removing Account B must never overwrite Account A's tracked route IP.
        ctrl.stop_account_engine(&acc_b);
        assert_eq!(
            ctrl.engines.get(&acc_a).unwrap().last_route_ip,
            Some(Ipv4Addr::LOCALHOST.into())
        );

        drop(ctrl);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
