//! MODULE_CONTRACT: Multi-account `SipEngine` supervisor (`PhoneController`) implementing single-focus audio auto-Hold arbitration, DND call screening, Recents/Contacts synchronization, and redacted telemetry logging.
//! INVARIANTS: Every enabled `AccountProfile` owns an isolated `SipEngine`; answering, dialing, or focusing a call automatically places any previously active call (on the same or another account) on `SIP Hold`; secrets are registered with `AppLogBuffer` before engine startup.
//! SAFETY_AND_RT: Drains `EngineEvent` queues via non-blocking `try_recv_event`; cleans up all worker threads deterministically on `Shutdown` or `Drop`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bmphone_audio::{
    AlertToneMode, AudioCallState, AudioDeviceList, AudioEngineSettings, AudioRuntime,
    MicTestPhase, SingleFocusAudioHub,
};
use bmphone_platform::{
    AppLogBuffer, CredentialStore, IncomingCallNotification, LogLevel, NotificationAction,
    NotificationBackend, TrayAction, TrayBackend, TrayState,
};
use bmphone_storage::{
    sort_contacts, AccountId, AccountProfile, AppPreferences, CallDirectionRecord,
    CallHistoryEntry, CallOutcomeRecord, CodecChoice, ContactEntry, ContactId, DtmfMode,
    SipTransportKind, SrtpPolicy, StorageManager, MAX_SIP_ACCOUNTS,
};
use bmsip_core::dialog::{RegistrationState, UaConfig};
use bmsip_core::sdp::{RtpCodec, SrtpMode};
use bmsip_core::sip::{SipTransport, SipUri};
use bmsip_engine::{EngineCommand, EngineConfig, EngineEvent, SipEngine, TlsConfig};
use bmsip_media::DtmfDigit;

use crate::error::CoreError;
use crate::state::{
    AccountRegistrationStatus, AccountRuntimeSummary, ActiveCallLine, AppStateSnapshot,
    CallLinePhase, CallTransferProgress, LastCallOutcome, TerminalCallState, TransferProgressState,
    UiCommand,
};
use crate::uri_util::{extract_peer_identity, resolve_dial_target_uri};

const MAX_CACHED_BLACK_BOXES: usize = 32;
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

/// Spawns a non-blocking worker that opens the native file picker and decodes/resamples the chosen
/// audio file (`MP3`, `WAV`, `OGG`, `Opus`, `FLAC`, `M4A`) off the UI thread.
pub fn spawn_custom_ringtone_picker_and_decode(
) -> std::sync::mpsc::Receiver<CustomRingtonePickerResult> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("bmphone-ringtone-loader".to_string())
        .spawn(move || {
            let picker_rx = bmphone_platform::spawn_ringtone_file_picker();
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

struct RunningAccount {
    engine: SipEngine,
    status: AccountRegistrationStatus,
    local_sip_addr: SocketAddr,
    registrar_addr: SocketAddr,
    pending_outbound: VecDeque<(Option<String>, String)>,
}

struct TrackedCall {
    account_id: AccountId,
    account_label: String,
    call_id: String,
    direction: CallDirectionRecord,
    peer_display: Option<String>,
    peer_target: String,
    phase: CallLinePhase,
    local_hold: bool,
    remote_hold: bool,
    started_at_epoch_ms: u64,
    connected_at_epoch_ms: Option<u64>,
    negotiated_codec: Option<String>,
    srtp_active: bool,
    locally_declined: bool,
    locally_cancelled: bool,
    locally_hung_up: bool,
    tx_dtmf: String,
    rx_dtmf: String,
    last_transfer_status: Option<CallTransferProgress>,
}

/// Headless multi-account SIP softphone controller.
pub struct PhoneController {
    storage: StorageManager,
    credentials: Arc<dyn CredentialStore>,
    logs: Arc<AppLogBuffer>,
    audio_hub: Arc<SingleFocusAudioHub>,
    audio_runtime: Option<Arc<AudioRuntime>>,
    custom_ringtone_pcm: Option<Arc<[i16]>>,
    tray: Arc<dyn TrayBackend>,
    notifications: Arc<dyn NotificationBackend>,
    bind_ip: IpAddr,
    accounts: Vec<AccountProfile>,
    contacts: Arc<[ContactEntry]>,
    recents: Arc<[CallHistoryEntry]>,
    preferences: Arc<AppPreferences>,
    dirty_prefs_since: Option<Instant>,
    log_filter_level: LogLevel,
    engines: HashMap<AccountId, RunningAccount>,
    failed_accounts: HashMap<AccountId, AccountRegistrationStatus>,
    accounts_with_password: HashSet<AccountId>,
    calls: Vec<TrackedCall>,
    focused_call: Option<(AccountId, String)>,
    last_call_outcome: Option<LastCallOutcome>,
    outcome_seq: u64,
    black_box_order: VecDeque<(AccountId, String)>,
    black_boxes: HashMap<(AccountId, String), String>,
    next_id_seq: u64,
    last_audio_call_state: AudioCallState,
    last_route_probe_at: Instant,
    last_route_ip: Option<IpAddr>,
    window_raise_requested: bool,
    should_quit: bool,
}

impl PhoneController {
    /// Loads persisted state and starts `SipEngine` instances for all enabled accounts.
    pub fn boot(deps: ControllerDeps) -> Result<Self, CoreError> {
        let accounts = deps.storage.load_accounts()?;
        let mut loaded_contacts = deps.storage.load_contacts()?;
        let recents: Arc<[CallHistoryEntry]> = deps.storage.load_recents()?.into();
        let mut preferences = deps.storage.load_preferences()?;
        sort_contacts(&mut loaded_contacts, preferences.contact_sort_order);
        let contacts: Arc<[ContactEntry]> = loaded_contacts.into();

        let default_is_enabled = preferences
            .default_outbound_account
            .as_ref()
            .is_some_and(|id| accounts.iter().any(|a| &a.id == id && a.enabled));
        if !default_is_enabled {
            preferences.default_outbound_account =
                accounts.iter().find(|a| a.enabled).map(|a| a.id.clone());
        }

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
            failed_accounts: HashMap::new(),
            accounts_with_password: HashSet::new(),
            calls: Vec::new(),
            focused_call: None,
            last_call_outcome: None,
            outcome_seq: 0,
            black_box_order: VecDeque::new(),
            black_boxes: HashMap::new(),
            next_id_seq: 1,
            last_audio_call_state: AudioCallState::default(),
            last_route_probe_at: Instant::now(),
            last_route_ip: None,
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
        while let Some(action) = self.tray.poll_action() {
            match action {
                TrayAction::ShowWindow => {
                    self.window_raise_requested = true;
                }
                TrayAction::ToggleDoNotDisturb => {
                    let next = !self.preferences.do_not_disturb;
                    let _ = self.handle_command(UiCommand::SetDoNotDisturb { enabled: next });
                }
                TrayAction::SelectOutboundAccount(raw_id) => {
                    if let Ok(id) = AccountId::new(raw_id) {
                        let _ = self.handle_command(UiCommand::SetDefaultOutboundAccount {
                            account_id: Some(id),
                        });
                    }
                }
                TrayAction::QuitApplication => {
                    let _ = self.handle_command(UiCommand::Shutdown);
                }
            }
        }

        while let Some(n_act) = self.notifications.poll_action() {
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
                NotificationAction::FocusWindow => {
                    self.window_raise_requested = true;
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

        if had_events {
            self.sync_tray_state();
        }
        if self
            .dirty_prefs_since
            .is_some_and(|since| since.elapsed() >= PREFERENCES_FLUSH_DEBOUNCE)
        {
            let _ = self.flush_dirty_preferences();
        }
        self.probe_outbound_route_change();
        self.sync_audio_call_state();
    }

    /// Immediately writes any debounced preference changes to disk (`preferences.json`).
    pub fn flush_dirty_preferences(&mut self) -> Result<(), CoreError> {
        if self.dirty_prefs_since.take().is_some() {
            self.storage.save_preferences(&self.preferences)?;
        }
        Ok(())
    }

    fn save_preferences_now(&mut self) -> Result<(), CoreError> {
        self.dirty_prefs_since = None;
        self.storage.save_preferences(&self.preferences)?;
        Ok(())
    }

    fn set_sorted_contacts(&mut self, mut list: Vec<ContactEntry>) {
        sort_contacts(&mut list, self.preferences.contact_sort_order);
        self.contacts = list.into();
    }

    /// Applies a typed [`UiCommand`] intent immediately without blocking UI rendering.
    pub fn handle_command(&mut self, command: UiCommand) -> Result<Option<PathBuf>, CoreError> {
        let res = self.dispatch_command(command);
        self.sync_audio_call_state();
        res
    }

    fn dispatch_command(&mut self, command: UiCommand) -> Result<Option<PathBuf>, CoreError> {
        match command {
            UiCommand::UpsertAccount {
                mut profile,
                password,
            } => {
                profile.clamp_field_lengths();
                profile.validate()?;
                let is_existing = self.accounts.iter().any(|a| a.id == profile.id);
                if !is_existing && self.accounts.len() >= MAX_SIP_ACCOUNTS {
                    return Err(CoreError::Validation(format!(
                        "Maximum of {MAX_SIP_ACCOUNTS} SIP accounts reached"
                    )));
                }
                if let Some(secret) = password {
                    if !secret.expose_secret().is_empty() {
                        self.logs.register_secret_token(secret.expose_secret());
                        self.accounts_with_password.insert(profile.id.clone());
                    }
                    self.credentials
                        .set_sip_password(profile.id.as_str(), &secret)?;
                }
                self.accounts = self.storage.upsert_account(profile.clone())?;
                let default_valid = self
                    .preferences
                    .default_outbound_account
                    .as_ref()
                    .is_some_and(|id| self.accounts.iter().any(|a| &a.id == id && a.enabled));
                if !default_valid {
                    Arc::make_mut(&mut self.preferences).default_outbound_account = self
                        .accounts
                        .iter()
                        .find(|a| a.enabled)
                        .map(|a| a.id.clone());
                    self.save_preferences_now()?;
                }
                self.stop_account_engine(&profile.id);
                self.failed_accounts.remove(&profile.id);
                if profile.enabled {
                    self.start_account_engine(&profile);
                }
                self.sync_tray_state();
                Ok(None)
            }
            UiCommand::SetAccountEnabled {
                account_id,
                enabled,
            } => {
                let mut updated: Option<AccountProfile> = None;
                for acc in &mut self.accounts {
                    if acc.id == account_id {
                        acc.enabled = enabled;
                        updated = Some(acc.clone());
                        break;
                    }
                }
                let profile =
                    updated.ok_or_else(|| CoreError::AccountNotFound(account_id.0.clone()))?;
                self.storage.save_accounts(&self.accounts)?;
                let default_valid = self
                    .preferences
                    .default_outbound_account
                    .as_ref()
                    .is_some_and(|id| self.accounts.iter().any(|a| &a.id == id && a.enabled));
                if !default_valid {
                    Arc::make_mut(&mut self.preferences).default_outbound_account = self
                        .accounts
                        .iter()
                        .find(|a| a.enabled)
                        .map(|a| a.id.clone());
                    self.save_preferences_now()?;
                }
                if enabled {
                    self.stop_account_engine(&account_id);
                    self.start_account_engine(&profile);
                } else {
                    self.hangup_all_on_account(&account_id);
                    self.stop_account_engine(&account_id);
                    self.failed_accounts.remove(&account_id);
                }
                self.sync_tray_state();
                Ok(None)
            }
            UiCommand::RemoveAccount { account_id } => {
                self.hangup_all_on_account(&account_id);
                self.stop_account_engine(&account_id);
                self.failed_accounts.remove(&account_id);
                self.accounts_with_password.remove(&account_id);
                let _ = self.credentials.delete_sip_password(account_id.as_str());
                self.accounts = self.storage.remove_account(&account_id)?;
                if self.preferences.default_outbound_account.as_ref() == Some(&account_id) {
                    Arc::make_mut(&mut self.preferences).default_outbound_account = self
                        .accounts
                        .iter()
                        .find(|a| a.enabled)
                        .map(|a| a.id.clone());
                    self.save_preferences_now()?;
                }
                self.sync_tray_state();
                Ok(None)
            }
            UiCommand::SetDefaultOutboundAccount { account_id } => {
                if let Some(ref id) = account_id {
                    if !self.accounts.iter().any(|a| &a.id == id) {
                        return Err(CoreError::AccountNotFound(id.0.clone()));
                    }
                }
                Arc::make_mut(&mut self.preferences).default_outbound_account = account_id;
                self.save_preferences_now()?;
                self.sync_tray_state();
                Ok(None)
            }
            UiCommand::UpsertContact { contact } => {
                let updated = self.storage.upsert_contact(contact)?;
                self.set_sorted_contacts(updated);
                Ok(None)
            }
            UiCommand::DeleteContact { contact_id } => {
                let updated = self.storage.delete_contact(&contact_id)?;
                self.set_sorted_contacts(updated);
                Ok(None)
            }
            UiCommand::SaveRecentToContacts {
                recent_id,
                display_name,
            } => {
                let recent = self
                    .recents
                    .iter()
                    .find(|r| r.id == recent_id)
                    .cloned()
                    .ok_or_else(|| {
                        CoreError::Validation(format!("recent entry '{recent_id}' not found"))
                    })?;
                let contact_id = ContactId::new(format!("contact-{}", self.next_unique_token()))?;
                let draft = recent.to_contact_draft(contact_id, display_name, now_epoch_ms());
                let updated = self.storage.upsert_contact(draft)?;
                self.set_sorted_contacts(updated);
                Ok(None)
            }
            UiCommand::ClearRecents => {
                self.storage.clear_recents()?;
                self.recents = Arc::from([]);
                Ok(None)
            }
            UiCommand::Dial { account_id, target } => {
                if self.calls.len() >= 2 {
                    return Err(CoreError::Validation(
                        "Maximum of 2 concurrent call lines reached".to_string(),
                    ));
                }
                let chosen_id = account_id
                    .filter(|id| self.accounts.iter().any(|a| &a.id == id && a.enabled))
                    .or_else(|| {
                        self.preferences
                            .default_outbound_account
                            .as_ref()
                            .filter(|id| self.accounts.iter().any(|a| &a.id == *id && a.enabled))
                            .cloned()
                    })
                    .or_else(|| {
                        self.accounts
                            .iter()
                            .find(|a| a.enabled)
                            .map(|a| a.id.clone())
                    })
                    .ok_or_else(|| {
                        CoreError::Validation("no enabled SIP account available".to_string())
                    })?;

                let profile = self
                    .accounts
                    .iter()
                    .find(|a| a.id == chosen_id)
                    .cloned()
                    .ok_or_else(|| CoreError::AccountNotFound(chosen_id.0.clone()))?;

                let (target_uri, canonical_target) = resolve_dial_target_uri(&target, &profile)?;
                let matched_display = self
                    .contacts
                    .iter()
                    .find(|c| {
                        c.target.eq_ignore_ascii_case(&canonical_target)
                            || c.target.eq_ignore_ascii_case(target.trim())
                    })
                    .map(|c| c.display_name.clone());

                // Place any existing active call on Hold BEFORE starting the new outbound call.
                self.hold_all_except(None);

                let running = self
                    .engines
                    .get_mut(&chosen_id)
                    .ok_or_else(|| CoreError::AccountNotFound(chosen_id.0.clone()))?;
                running.engine.send_command(EngineCommand::Dial {
                    target_uri: target_uri.clone(),
                })?;
                running
                    .pending_outbound
                    .push_back((matched_display, canonical_target.clone()));
                self.last_call_outcome = None;

                self.logs.push(
                    LogLevel::Info,
                    "SIP",
                    format!("Dialing {canonical_target} via '{}'", profile.label),
                );
                Ok(None)
            }
            UiCommand::Answer {
                account_id,
                call_id,
            } => {
                if !self
                    .calls
                    .iter()
                    .any(|c| c.account_id == account_id && c.call_id == call_id)
                {
                    return Err(CoreError::CallNotFound(call_id));
                }
                self.last_call_outcome = None;
                self.hold_all_except(Some((&account_id, &call_id)));
                if let Some(running) = self.engines.get(&account_id) {
                    running.engine.send_command(EngineCommand::Answer {
                        call_id: call_id.clone(),
                    })?;
                    let _ = running.engine.send_command(EngineCommand::SetActiveCall {
                        call_id: call_id.clone(),
                    });
                }
                self.notifications
                    .dismiss_incoming_call(account_id.as_str(), &call_id);
                self.grant_audio_focus(&account_id, &call_id);
                Ok(None)
            }
            UiCommand::Hangup {
                account_id,
                call_id,
            } => {
                if let Some(call) = self
                    .calls
                    .iter_mut()
                    .find(|c| c.account_id == account_id && c.call_id == call_id)
                {
                    if call.connected_at_epoch_ms.is_some() {
                        call.locally_hung_up = true;
                    } else {
                        match call.direction {
                            CallDirectionRecord::Inbound => {
                                call.locally_declined = true;
                            }
                            CallDirectionRecord::Outbound => {
                                call.locally_cancelled = true;
                            }
                        }
                    }
                }
                self.notifications
                    .dismiss_incoming_call(account_id.as_str(), &call_id);
                if let Some(running) = self.engines.get(&account_id) {
                    running.engine.send_command(EngineCommand::Hangup {
                        call_id: call_id.clone(),
                    })?;
                }
                Ok(None)
            }
            UiCommand::FocusCall {
                account_id,
                call_id,
            } => {
                let was_locally_held = self
                    .calls
                    .iter()
                    .find(|c| c.account_id == account_id && c.call_id == call_id)
                    .map(|c| c.local_hold)
                    .ok_or_else(|| CoreError::CallNotFound(call_id.clone()))?;

                self.hold_all_except(Some((&account_id, &call_id)));

                if let Some(running) = self.engines.get(&account_id) {
                    if was_locally_held {
                        running.engine.send_command(EngineCommand::ResumeCall {
                            call_id: call_id.clone(),
                        })?;
                    }
                    let _ = running.engine.send_command(EngineCommand::SetActiveCall {
                        call_id: call_id.clone(),
                    });
                }
                if let Some(call) = self
                    .calls
                    .iter_mut()
                    .find(|c| c.account_id == account_id && c.call_id == call_id)
                {
                    call.local_hold = false;
                    call.phase = if call.remote_hold {
                        CallLinePhase::OnHold {
                            local_hold: false,
                            remote_hold: true,
                        }
                    } else if call.connected_at_epoch_ms.is_some() {
                        CallLinePhase::Active
                    } else {
                        call.phase.clone()
                    };
                }
                self.grant_audio_focus(&account_id, &call_id);
                Ok(None)
            }
            UiCommand::SetHold {
                account_id,
                call_id,
                hold,
            } => {
                if hold {
                    let running = self
                        .engines
                        .get(&account_id)
                        .ok_or_else(|| CoreError::AccountNotFound(account_id.0.clone()))?;
                    running.engine.send_command(EngineCommand::Hold {
                        call_id: call_id.clone(),
                    })?;
                    if let Some(call) = self
                        .calls
                        .iter_mut()
                        .find(|c| c.account_id == account_id && c.call_id == call_id)
                    {
                        call.local_hold = true;
                        call.phase = CallLinePhase::OnHold {
                            local_hold: true,
                            remote_hold: call.remote_hold,
                        };
                    }
                    self.audio_hub
                        .release_focus_if_matches(account_id.as_str(), &call_id);
                    if self
                        .focused_call
                        .as_ref()
                        .is_some_and(|(a, c)| a == &account_id && c == &call_id)
                    {
                        self.focused_call = None;
                    }
                    Ok(None)
                } else {
                    self.handle_command(UiCommand::FocusCall {
                        account_id,
                        call_id,
                    })
                }
            }
            UiCommand::SetMuted { muted } => {
                self.audio_hub.set_muted(muted);
                Ok(None)
            }
            UiCommand::SendDtmf {
                account_id,
                call_id,
                digit,
            } => {
                let parsed = DtmfDigit::from_char(digit)
                    .map_err(|e| CoreError::Validation(e.to_string()))?;
                let dtmf_mode = self
                    .accounts
                    .iter()
                    .find(|a| a.id == account_id)
                    .map(|a| a.dtmf_mode)
                    .unwrap_or(DtmfMode::Rfc4733);
                let running = self
                    .engines
                    .get(&account_id)
                    .ok_or_else(|| CoreError::AccountNotFound(account_id.0.clone()))?;
                match dtmf_mode {
                    DtmfMode::Rfc4733 => {
                        running.engine.send_command(EngineCommand::SendDtmf {
                            call_id: call_id.clone(),
                            digit: parsed,
                        })?;
                    }
                    DtmfMode::SipInfo => {
                        running.engine.send_command(EngineCommand::SendInfoDtmf {
                            call_id: call_id.clone(),
                            digit: parsed,
                            duration_ms: 160,
                        })?;
                    }
                    DtmfMode::Dual => {
                        running.engine.send_command(EngineCommand::SendDtmf {
                            call_id: call_id.clone(),
                            digit: parsed,
                        })?;
                        running.engine.send_command(EngineCommand::SendInfoDtmf {
                            call_id: call_id.clone(),
                            digit: parsed,
                            duration_ms: 160,
                        })?;
                    }
                }
                let ch = parsed.to_char();
                self.audio_hub.record_tx_dtmf(account_id.as_str(), ch);
                if let Some(rt) = &self.audio_runtime {
                    rt.play_dtmf_tone(ch);
                }
                if let Some(call) = self
                    .calls
                    .iter_mut()
                    .find(|c| c.account_id == account_id && c.call_id == call_id)
                {
                    append_dtmf_char(&mut call.tx_dtmf, ch);
                }
                self.logs.push(
                    LogLevel::Info,
                    "DTMF",
                    format!("Sent '{ch}' ({})", dtmf_mode.label()),
                );
                Ok(None)
            }
            UiCommand::BlindTransfer {
                account_id,
                call_id,
                target,
            } => {
                let profile = self
                    .accounts
                    .iter()
                    .find(|a| a.id == account_id)
                    .ok_or_else(|| CoreError::AccountNotFound(account_id.0.clone()))?;
                let (target_uri, canonical) = resolve_dial_target_uri(&target, profile)?;
                let running = self
                    .engines
                    .get(&account_id)
                    .ok_or_else(|| CoreError::AccountNotFound(account_id.0.clone()))?;
                running.engine.send_command(EngineCommand::Transfer {
                    call_id: call_id.clone(),
                    target_uri,
                })?;
                let xfer_seq = self.next_id_seq;
                self.next_id_seq = self.next_id_seq.wrapping_add(1);
                if let Some(call) = self
                    .calls
                    .iter_mut()
                    .find(|c| c.account_id == account_id && c.call_id == call_id)
                {
                    call.last_transfer_status = Some(CallTransferProgress {
                        seq: xfer_seq,
                        state: TransferProgressState::Pending,
                        status_code: None,
                        target: Some(canonical.clone()),
                        summary: format!("Transferring to {canonical}…"),
                        detail: "Waiting for SIP server response".to_string(),
                    });
                }
                self.logs.push(
                    LogLevel::Info,
                    "XFER",
                    format!("Blind transfer requested on {call_id} -> {canonical}"),
                );
                Ok(None)
            }
            UiCommand::AttendedTransfer {
                account_id,
                call_id,
                target_call_id,
            } => {
                let running = self
                    .engines
                    .get(&account_id)
                    .ok_or_else(|| CoreError::AccountNotFound(account_id.0.clone()))?;
                running
                    .engine
                    .send_command(EngineCommand::AttendedTransfer {
                        call_id: call_id.clone(),
                        target_call_id: target_call_id.clone(),
                    })?;
                let target_peer = self
                    .calls
                    .iter()
                    .find(|c| c.account_id == account_id && c.call_id == target_call_id)
                    .map(|c| {
                        c.peer_display
                            .clone()
                            .unwrap_or_else(|| c.peer_target.clone())
                    });
                let xfer_seq = self.next_id_seq;
                self.next_id_seq = self.next_id_seq.wrapping_add(1);
                if let Some(call) = self
                    .calls
                    .iter_mut()
                    .find(|c| c.account_id == account_id && c.call_id == call_id)
                {
                    let summary = match &target_peer {
                        Some(p) => format!("Connecting lines with {p}…"),
                        None => "Connecting lines…".to_string(),
                    };
                    call.last_transfer_status = Some(CallTransferProgress {
                        seq: xfer_seq,
                        state: TransferProgressState::Pending,
                        status_code: None,
                        target: target_peer,
                        summary,
                        detail: "Attended transfer (SIP REFER with Replaces)".to_string(),
                    });
                }
                self.logs.push(
                    LogLevel::Info,
                    "XFER",
                    format!("Attended transfer initiated: {call_id} -> {target_call_id}"),
                );
                Ok(None)
            }
            UiCommand::ExportCallBlackBox {
                account_id,
                call_id,
            } => {
                if let Some(json) = self
                    .black_boxes
                    .get(&(account_id.clone(), call_id.clone()))
                    .cloned()
                {
                    let saved =
                        self.storage
                            .save_black_box_trace(&call_id, now_epoch_ms(), &json)?;
                    self.logs.push(
                        LogLevel::Info,
                        "DIAG",
                        format!("Saved Black-Box JSON to {}", saved.display()),
                    );
                    return Ok(Some(saved));
                }
                if let Some(running) = self.engines.get(&account_id) {
                    running
                        .engine
                        .send_command(EngineCommand::ExportTelemetry {
                            call_id: Some(call_id),
                        })?;
                }
                Ok(None)
            }
            UiCommand::UpdatePreferences { preferences } => {
                if *self.preferences != preferences {
                    let sort_changed =
                        self.preferences.contact_sort_order != preferences.contact_sort_order;
                    let audio_changed = self.preferences.audio != preferences.audio;
                    let tray_changed = self.preferences.do_not_disturb
                        != preferences.do_not_disturb
                        || self.preferences.default_outbound_account
                            != preferences.default_outbound_account;
                    self.preferences = Arc::new(preferences);
                    self.dirty_prefs_since = Some(Instant::now());
                    if sort_changed {
                        let list = self.contacts.to_vec();
                        self.set_sorted_contacts(list);
                    }
                    if audio_changed {
                        self.sync_audio_preferences();
                    }
                    if tray_changed {
                        self.sync_tray_state();
                    }
                }
                Ok(None)
            }
            UiCommand::SetVisualizerStyle { style } => {
                Arc::make_mut(&mut self.preferences).audio.visualizer.style = style;
                self.save_preferences_now()?;
                Ok(None)
            }
            UiCommand::SetUiScale { scale } => {
                let clamped = if scale.is_finite() {
                    ((scale.clamp(bmphone_storage::MIN_UI_SCALE, bmphone_storage::MAX_UI_SCALE))
                        * 100.0)
                        .round()
                        / 100.0
                } else {
                    1.0
                };
                Arc::make_mut(&mut self.preferences).ui_scale = clamped;
                self.save_preferences_now()?;
                Ok(None)
            }
            UiCommand::SetLastContactGroup { group } => {
                if self.preferences.last_contact_group != group {
                    Arc::make_mut(&mut self.preferences).last_contact_group = group;
                    self.save_preferences_now()?;
                }
                Ok(None)
            }
            UiCommand::SetAecEnabled { enabled } => {
                Arc::make_mut(&mut self.preferences).audio.aec3_enabled = enabled;
                self.save_preferences_now()?;
                self.sync_audio_preferences();
                let engine_lbl = self.preferences.audio.aec_backend.label();
                self.logs.push(
                    LogLevel::Info,
                    "AUDIO",
                    if enabled {
                        format!("Echo cancellation enabled: {engine_lbl}")
                    } else {
                        "Echo cancellation disabled (clean direct audio)".to_string()
                    },
                );
                Ok(None)
            }
            UiCommand::SetAecBackend { backend } => {
                let p = Arc::make_mut(&mut self.preferences);
                p.audio.aec_backend = backend;
                p.audio.aec3_enabled = true;
                self.save_preferences_now()?;
                self.sync_audio_preferences();
                self.logs.push(
                    LogLevel::Info,
                    "AUDIO",
                    format!("Echo cancellation engine switched to {}", backend.label()),
                );
                Ok(None)
            }
            UiCommand::SetMicAgc { level } => {
                Arc::make_mut(&mut self.preferences).audio.mic_agc = level;
                self.save_preferences_now()?;
                self.sync_audio_preferences();
                self.logs.push(
                    LogLevel::Info,
                    "AUDIO",
                    format!("Auto Mic Gain (AGC2 + limiter) -> {}", level.short_label()),
                );
                Ok(None)
            }
            UiCommand::SetMicNoiseSuppression { level } => {
                Arc::make_mut(&mut self.preferences)
                    .audio
                    .mic_noise_suppression = level;
                self.save_preferences_now()?;
                self.sync_audio_preferences();
                self.logs.push(
                    LogLevel::Info,
                    "AUDIO",
                    format!("Microphone Noise Suppression -> {}", level.short_label()),
                );
                Ok(None)
            }
            UiCommand::SetSpeakerAgc { level } => {
                Arc::make_mut(&mut self.preferences).audio.speaker_agc = level;
                self.save_preferences_now()?;
                self.sync_audio_preferences();
                self.logs.push(
                    LogLevel::Info,
                    "AUDIO",
                    format!(
                        "Speaker Voice Normalization (AGC2 + limiter) -> {}",
                        level.short_label()
                    ),
                );
                Ok(None)
            }
            UiCommand::SetDoNotDisturb { enabled } => {
                Arc::make_mut(&mut self.preferences).do_not_disturb = enabled;
                for acc in &mut self.accounts {
                    acc.do_not_disturb = enabled;
                }
                self.storage.save_accounts(&self.accounts)?;
                self.save_preferences_now()?;
                self.sync_tray_state();
                self.logs.push(
                    LogLevel::Info,
                    "APP",
                    format!(
                        "Do Not Disturb {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                );
                Ok(None)
            }
            UiCommand::SetAccountDnd {
                account_id,
                enabled,
            } => {
                let mut label_opt: Option<String> = None;
                for acc in &mut self.accounts {
                    if acc.id == account_id {
                        acc.do_not_disturb = enabled;
                        label_opt = Some(acc.label.clone());
                        break;
                    }
                }
                let label =
                    label_opt.ok_or_else(|| CoreError::AccountNotFound(account_id.0.clone()))?;
                self.storage.save_accounts(&self.accounts)?;
                let all_enabled_dnd = self.accounts.iter().any(|a| a.enabled)
                    && self
                        .accounts
                        .iter()
                        .filter(|a| a.enabled)
                        .all(|a| a.do_not_disturb);
                if self.preferences.do_not_disturb != all_enabled_dnd {
                    Arc::make_mut(&mut self.preferences).do_not_disturb = all_enabled_dnd;
                    self.save_preferences_now()?;
                }
                self.sync_tray_state();
                self.logs.push(
                    LogLevel::Info,
                    "APP",
                    format!(
                        "Do Not Disturb {} for '{label}'",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                );
                Ok(None)
            }
            UiCommand::ReconnectAccount { account_id } => {
                self.reconnect_single_account(&account_id)?;
                self.sync_tray_state();
                Ok(None)
            }
            UiCommand::SetLogFilterLevel { level } => {
                self.log_filter_level = level;
                Ok(None)
            }
            UiCommand::ClearLogs => {
                self.logs.clear();
                Ok(None)
            }
            UiCommand::RefreshAudioDevices => {
                if let Some(rt) = &self.audio_runtime {
                    rt.refresh_devices();
                }
                Ok(None)
            }
            UiCommand::StartMicEchoTest => {
                if let Some(rt) = &self.audio_runtime {
                    rt.start_mic_echo_test();
                }
                Ok(None)
            }
            UiCommand::PlaySpeakerTest => {
                if let Some(rt) = &self.audio_runtime {
                    rt.play_speaker_test();
                }
                Ok(None)
            }
            UiCommand::PreviewRingtone { ringtone_id } => {
                if let Some(rt) = &self.audio_runtime {
                    rt.preview_ringtone(ringtone_id);
                }
                Ok(None)
            }
            UiCommand::SetCustomRingtone { source_path } => {
                let (raw_bytes, ext, pcm) =
                    bmphone_audio::decode_custom_ringtone_file(&source_path)
                        .map_err(CoreError::Validation)?;
                let display_name = source_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("custom.{ext}"));
                self.install_decoded_custom_ringtone(display_name, &ext, &raw_bytes, pcm)?;
                Ok(None)
            }
            UiCommand::InstallDecodedCustomRingtone {
                display_name,
                extension,
                raw_bytes,
                pcm,
            } => {
                self.install_decoded_custom_ringtone(display_name, &extension, &raw_bytes, pcm)?;
                Ok(None)
            }
            UiCommand::ClearCustomRingtone => {
                let _ = self.storage.clear_custom_ringtone();
                let p = Arc::make_mut(&mut self.preferences);
                p.audio.custom_ringtone_path = None;
                p.audio.custom_ringtone_name = None;
                if p.audio.ringtone_id == bmphone_audio::CUSTOM_RINGTONE_ID {
                    p.audio.ringtone_id = bmphone_audio::RINGTONE_PRESETS[0].id.to_string();
                }
                self.custom_ringtone_pcm = None;
                self.save_preferences_now()?;
                self.sync_audio_preferences();
                self.logs.push(
                    LogLevel::Info,
                    "AUDIO",
                    "Removed custom ringtone (restored built-in preset)",
                );
                Ok(None)
            }
            UiCommand::StopAudioPreview => {
                if let Some(rt) = &self.audio_runtime {
                    rt.stop_tone_preview();
                }
                Ok(None)
            }
            UiCommand::SetAudioMonitorActive { active } => {
                if let Some(rt) = &self.audio_runtime {
                    rt.set_monitor_active(active);
                }
                Ok(None)
            }
            UiCommand::PlayDtmfFeedback { digit } => {
                if let Some(rt) = &self.audio_runtime {
                    rt.play_dtmf_tone(digit);
                }
                Ok(None)
            }
            UiCommand::SetAecDumpAuto { enabled } => {
                if let Some(rt) = &self.audio_runtime {
                    rt.set_aec_dump_auto(enabled);
                }
                self.logs.push(
                    LogLevel::Info,
                    "DIAG",
                    format!(
                        "AEC 5-WAV call auto-dump {}",
                        if enabled { "enabled" } else { "disabled" }
                    ),
                );
                Ok(None)
            }
            UiCommand::StartAecDump => {
                if let Some(rt) = &self.audio_runtime {
                    rt.start_aec_dump();
                }
                self.logs.push(
                    LogLevel::Info,
                    "DIAG",
                    "Started 5-WAV AEC diagnostic dump recording",
                );
                Ok(None)
            }
            UiCommand::StopAecDump => {
                if let Some(rt) = &self.audio_runtime {
                    rt.stop_and_save_aec_dump();
                }
                self.logs.push(
                    LogLevel::Info,
                    "DIAG",
                    "Saving 5-WAV AEC diagnostic dump stack…",
                );
                Ok(None)
            }
            UiCommand::DismissLastCallOutcome => {
                self.last_call_outcome = None;
                Ok(None)
            }
            UiCommand::ReconnectNetwork => {
                self.reconnect_all_networks();
                self.sync_tray_state();
                Ok(None)
            }
            UiCommand::Shutdown => {
                self.shutdown_all_engines();
                self.should_quit = true;
                Ok(None)
            }
        }
    }

    /// Produces an immutable [`AppStateSnapshot`] for UI rendering or test inspection.
    pub fn snapshot(&self) -> AppStateSnapshot {
        let mut account_summaries = Vec::with_capacity(self.accounts.len());
        let mut online_count = 0usize;

        for profile in &self.accounts {
            let (status, local_sip_addr) = if !profile.enabled {
                (AccountRegistrationStatus::Disabled, None)
            } else if let Some(running) = self.engines.get(&profile.id) {
                (running.status.clone(), Some(running.local_sip_addr))
            } else if let Some(failed) = self.failed_accounts.get(&profile.id) {
                (failed.clone(), None)
            } else {
                (AccountRegistrationStatus::Disabled, None)
            };

            if status.is_online() {
                online_count += 1;
            }
            let is_default_outbound =
                self.preferences.default_outbound_account.as_ref() == Some(&profile.id);
            account_summaries.push(AccountRuntimeSummary {
                profile: profile.clone(),
                status,
                local_sip_addr,
                is_default_outbound,
                has_password: self.accounts_with_password.contains(&profile.id),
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

        AppStateSnapshot {
            accounts: account_summaries,
            default_outbound_account: self.preferences.default_outbound_account.clone(),
            online_account_count: online_count,
            contacts: Arc::clone(&self.contacts),
            recents: Arc::clone(&self.recents),
            active_calls,
            focused_call: self.focused_call.clone(),
            last_call_outcome: self.last_call_outcome.clone(),
            last_black_box_call,
            muted: self.audio_hub.is_muted(),
            preferences: Arc::clone(&self.preferences),
            voice_vis: self.audio_hub.voice_telemetry(),
            audio_devices,
            mic_vu_level,
            mic_test_phase,
            tone_playing,
            aec_delay_ms,
            aec_erle_db,
            aec_dump,
            logs: self.logs.snapshot_arc(self.log_filter_level),
            tray_available: self.tray.is_available(),
        }
    }

    fn start_account_engine(&mut self, profile: &AccountProfile) {
        if let Err(err) = profile.validate() {
            let reason = err.to_string();
            self.logs.push(
                LogLevel::Error,
                "REG",
                format!("Account '{}' invalid: {reason}", profile.label),
            );
            self.failed_accounts.insert(
                profile.id.clone(),
                AccountRegistrationStatus::Failed {
                    status_code: None,
                    reason,
                },
            );
            return;
        }

        let password = match self.credentials.get_sip_password(profile.id.as_str()) {
            Ok(Some(secret)) => {
                self.logs.register_secret_token(secret.expose_secret());
                secret.expose_secret().to_string()
            }
            Ok(None) => String::new(),
            Err(err) => {
                self.logs.push(
                    LogLevel::Warn,
                    "KEYRING",
                    format!("Could not read password for '{}': {err}", profile.label),
                );
                String::new()
            }
        };

        let registrar_addr = match resolve_registrar_addr(
            &profile.registrar_host,
            profile.registrar_port,
            self.bind_ip,
        ) {
            Ok(addr) => addr,
            Err(err) => {
                let reason = err.to_string();
                self.logs.push(
                    LogLevel::Error,
                    "NET",
                    format!("Account '{}' DNS error: {reason}", profile.label),
                );
                self.failed_accounts.insert(
                    profile.id.clone(),
                    AccountRegistrationStatus::Failed {
                        status_code: None,
                        reason,
                    },
                );
                return;
            }
        };

        let effective_domain = profile.effective_domain().to_string();
        let registrar_uri = SipUri::new(effective_domain.clone()).with_port(profile.registrar_port);

        let sip_transport = match profile.transport {
            SipTransportKind::Udp => SipTransport::Udp,
            SipTransportKind::Tcp => SipTransport::Tcp,
            SipTransportKind::Tls => SipTransport::Tls,
        };

        let mut ua_config = UaConfig::new(
            profile.username.clone(),
            password,
            effective_domain,
            registrar_uri,
            self.bind_ip.to_string(),
            0,
        )
        .with_transport(sip_transport)
        .with_user_agent(format!(
            "bmphone/{} (bmsip/{})",
            env!("CARGO_PKG_VERSION"),
            bmsip_core::core_version()
        ));
        ua_config.display_name = profile.display_name.clone();
        ua_config.expires_secs = profile.expires_secs;
        ua_config.srtp_mode = match profile.srtp_policy {
            SrtpPolicy::Disabled => SrtpMode::Disabled,
            SrtpPolicy::SdesOptional => SrtpMode::SdesOptional,
            SrtpPolicy::SdesRequired => SrtpMode::SdesRequired,
        };
        ua_config.allow_insecure_cleartext_sdes = profile.allow_lab_cleartext_sdes;
        ua_config.supported_codecs = build_codec_list(&profile.preferred_codecs);

        let mut tls_config = TlsConfig::new();
        tls_config.accept_invalid_certs = profile.tls_accept_invalid_certs;
        tls_config.server_name = profile.tls_server_name.clone();
        tls_config.ca_cert_pem = profile.tls_ca_cert_pem.clone();

        let engine_cfg = EngineConfig::new(ua_config, registrar_addr, self.bind_ip, 0)
            .with_tls_config(tls_config);
        let audio_bridge = self.audio_hub.create_engine_bridge(profile.id.as_str());

        match SipEngine::spawn(engine_cfg, audio_bridge) {
            Ok(engine) => {
                let local_addr = engine.local_sip_addr();
                let initial_status = if profile.expires_secs > 0 {
                    let _ = engine.send_command(EngineCommand::Register);
                    AccountRegistrationStatus::Registering
                } else {
                    AccountRegistrationStatus::Registered { expires_secs: 0 }
                };
                self.logs.push(
                    LogLevel::Info,
                    "SIP",
                    format!(
                        "Started '{}' ({}) bound at {local_addr}",
                        profile.label,
                        profile.transport.label()
                    ),
                );
                self.failed_accounts.remove(&profile.id);
                self.engines.insert(
                    profile.id.clone(),
                    RunningAccount {
                        engine,
                        status: initial_status,
                        local_sip_addr: local_addr,
                        registrar_addr,
                        pending_outbound: VecDeque::new(),
                    },
                );
            }
            Err(err) => {
                let reason = err.to_string();
                self.logs.push(
                    LogLevel::Error,
                    "SIP",
                    format!("Failed to start '{}': {reason}", profile.label),
                );
                self.failed_accounts.insert(
                    profile.id.clone(),
                    AccountRegistrationStatus::Failed {
                        status_code: None,
                        reason,
                    },
                );
            }
        }
    }

    fn stop_account_engine(&mut self, account_id: &AccountId) {
        if let Some(running) = self.engines.remove(account_id) {
            let _ = running.engine.send_command(EngineCommand::Unregister);
            let _ = running.engine.shutdown();
        }
    }

    fn hangup_all_on_account(&mut self, account_id: &AccountId) {
        let call_ids: Vec<String> = self
            .calls
            .iter()
            .filter(|c| &c.account_id == account_id)
            .map(|c| c.call_id.clone())
            .collect();
        if let Some(running) = self.engines.get(account_id) {
            for cid in &call_ids {
                let _ = running.engine.send_command(EngineCommand::Hangup {
                    call_id: cid.clone(),
                });
            }
        }
        for cid in &call_ids {
            self.notifications
                .dismiss_incoming_call(account_id.as_str(), cid);
            self.audio_hub
                .release_focus_if_matches(account_id.as_str(), cid);
        }
        self.calls.retain(|c| &c.account_id != account_id);
        if self
            .focused_call
            .as_ref()
            .is_some_and(|(a, _)| a == account_id)
        {
            self.focused_call = None;
        }
    }

    /// Places every non-held active/early-media call except `keep` onto SIP `Hold`.
    fn hold_all_except(&mut self, keep: Option<(&AccountId, &str)>) {
        let mut to_hold: Vec<(AccountId, String)> = Vec::new();
        for call in &mut self.calls {
            let is_keep = keep.is_some_and(|(ka, kc)| &call.account_id == ka && call.call_id == kc);
            if is_keep || call.local_hold {
                continue;
            }
            if matches!(
                call.phase,
                CallLinePhase::Active
                    | CallLinePhase::EarlyMedia
                    | CallLinePhase::OnHold {
                        local_hold: false,
                        ..
                    }
            ) {
                call.local_hold = true;
                call.phase = CallLinePhase::OnHold {
                    local_hold: true,
                    remote_hold: call.remote_hold,
                };
                to_hold.push((call.account_id.clone(), call.call_id.clone()));
            }
        }

        for (acc_id, cid) in to_hold {
            if let Some(running) = self.engines.get(&acc_id) {
                let _ = running.engine.send_command(EngineCommand::Hold {
                    call_id: cid.clone(),
                });
            }
            self.audio_hub
                .release_focus_if_matches(acc_id.as_str(), &cid);
            self.logs.push(
                LogLevel::Info,
                "CALL",
                format!("Auto-placed call {cid} on Hold for single-focus audio arbitration"),
            );
        }
    }

    fn grant_audio_focus(&mut self, account_id: &AccountId, call_id: &str) {
        self.focused_call = Some((account_id.clone(), call_id.to_string()));
        self.audio_hub.acquire_focus(account_id.as_str(), call_id);
    }

    fn process_engine_event(&mut self, account_id: &AccountId, event: EngineEvent) {
        let account_label = self
            .accounts
            .iter()
            .find(|a| &a.id == account_id)
            .map(|a| a.label.clone())
            .unwrap_or_else(|| account_id.0.clone());
        let srtp_configured = self
            .accounts
            .iter()
            .find(|a| &a.id == account_id)
            .is_some_and(|a| a.srtp_policy != SrtpPolicy::Disabled);

        match event {
            EngineEvent::RegistrationChanged(reg) => {
                let mapped = match reg {
                    RegistrationState::Unregistered => AccountRegistrationStatus::Disabled,
                    RegistrationState::Registering => AccountRegistrationStatus::Registering,
                    RegistrationState::Registered { expires_secs, .. } => {
                        self.logs.push(
                            LogLevel::Info,
                            "REG",
                            format!("'{account_label}' registered ({expires_secs}s)"),
                        );
                        AccountRegistrationStatus::Registered { expires_secs }
                    }
                    RegistrationState::Unregistering => AccountRegistrationStatus::Unregistering,
                    RegistrationState::Failed {
                        status_code,
                        reason,
                    } => {
                        self.logs.push(
                            LogLevel::Warn,
                            "REG",
                            format!(
                                "'{account_label}' registration failed ({:?}): {reason}",
                                status_code
                            ),
                        );
                        AccountRegistrationStatus::Failed {
                            status_code,
                            reason,
                        }
                    }
                };
                if let Some(running) = self.engines.get_mut(account_id) {
                    running.status = mapped;
                }
            }
            EngineEvent::OutboundCallStarted { call_id } => {
                let (peer_display, peer_target) = self
                    .engines
                    .get_mut(account_id)
                    .and_then(|r| r.pending_outbound.pop_front())
                    .unwrap_or_else(|| (None, call_id.clone()));

                self.calls.push(TrackedCall {
                    account_id: account_id.clone(),
                    account_label,
                    call_id: call_id.clone(),
                    direction: CallDirectionRecord::Outbound,
                    peer_display,
                    peer_target,
                    phase: CallLinePhase::Dialing,
                    local_hold: false,
                    remote_hold: false,
                    started_at_epoch_ms: now_epoch_ms(),
                    connected_at_epoch_ms: None,
                    negotiated_codec: None,
                    srtp_active: srtp_configured,
                    locally_declined: false,
                    locally_cancelled: false,
                    locally_hung_up: false,
                    tx_dtmf: String::new(),
                    rx_dtmf: String::new(),
                    last_transfer_status: None,
                });
                self.grant_audio_focus(account_id, &call_id);
            }
            EngineEvent::IncomingCall {
                call_id,
                from,
                to: _,
            } => {
                let (peer_display, peer_target) = extract_peer_identity(&from, &self.contacts);
                let now_ms = now_epoch_ms();
                let account_dnd = self
                    .accounts
                    .iter()
                    .find(|a| &a.id == account_id)
                    .is_some_and(|a| a.do_not_disturb);

                if self.preferences.do_not_disturb || account_dnd || self.calls.len() >= 2 {
                    if let Some(running) = self.engines.get(account_id) {
                        let _ = running.engine.send_command(EngineCommand::Hangup {
                            call_id: call_id.clone(),
                        });
                    }
                    let auto_reject_reason = if self.calls.len() >= 2 {
                        "Busy (2 lines active)"
                    } else {
                        "Declined (DND)"
                    };
                    let entry = CallHistoryEntry {
                        id: format!("rec-{}", self.next_unique_token()),
                        account_id: account_id.clone(),
                        account_label: account_label.clone(),
                        peer_display,
                        peer_target: peer_target.clone(),
                        direction: CallDirectionRecord::Inbound,
                        outcome: CallOutcomeRecord::Declined,
                        end_reason: Some(auto_reject_reason.to_string()),
                        started_at_epoch_ms: now_ms,
                        duration_secs: 0,
                        negotiated_codec: None,
                        srtp_active: false,
                    };
                    if let Ok(updated) = self.storage.prepend_recent(&self.recents, entry) {
                        self.recents = updated.into();
                    }
                    let reason = if self.calls.len() >= 2 {
                        "2 call lines already active"
                    } else {
                        "DND active"
                    };
                    self.logs.push(
                        LogLevel::Info,
                        "CALL",
                        format!(
                            "{reason} on '{account_label}': declined incoming call from {peer_target}"
                        ),
                    );
                    return;
                }

                self.last_call_outcome = None;

                if let Some(running) = self.engines.get(account_id) {
                    let _ = running.engine.send_command(EngineCommand::Ring {
                        call_id: call_id.clone(),
                    });
                }

                let caller_banner = peer_display.clone().unwrap_or_else(|| peer_target.clone());
                self.notifications
                    .show_incoming_call(&IncomingCallNotification {
                        account_id: account_id.0.clone(),
                        account_label: account_label.clone(),
                        call_id: call_id.clone(),
                        caller_display: caller_banner,
                        caller_uri: peer_target.clone(),
                    });
                self.window_raise_requested = true;

                self.logs.push(
                    LogLevel::Info,
                    "CALL",
                    format!("Incoming call from {peer_target} on '{account_label}'"),
                );

                self.calls.push(TrackedCall {
                    account_id: account_id.clone(),
                    account_label,
                    call_id,
                    direction: CallDirectionRecord::Inbound,
                    peer_display,
                    peer_target,
                    phase: CallLinePhase::Incoming,
                    local_hold: false,
                    remote_hold: false,
                    started_at_epoch_ms: now_ms,
                    connected_at_epoch_ms: None,
                    negotiated_codec: None,
                    srtp_active: srtp_configured,
                    locally_declined: false,
                    locally_cancelled: false,
                    locally_hung_up: false,
                    tx_dtmf: String::new(),
                    rx_dtmf: String::new(),
                    last_transfer_status: None,
                });
            }
            EngineEvent::CallRinging {
                call_id,
                status_code: _,
            } => {
                if let Some(call) = self
                    .calls
                    .iter_mut()
                    .find(|c| &c.account_id == account_id && c.call_id == call_id)
                {
                    if call.phase == CallLinePhase::Dialing {
                        call.phase = CallLinePhase::Ringing;
                    }
                }
            }
            EngineEvent::EarlyMediaStarted {
                call_id,
                codec,
                remote_rtp: _,
            } => {
                if let Some(call) = self
                    .calls
                    .iter_mut()
                    .find(|c| &c.account_id == account_id && c.call_id == call_id)
                {
                    call.phase = CallLinePhase::EarlyMedia;
                    call.negotiated_codec = Some(codec);
                }
            }
            EngineEvent::CallEstablished {
                call_id,
                codec,
                remote_rtp,
            } => {
                self.notifications
                    .dismiss_incoming_call(account_id.as_str(), &call_id);
                let mut claim_focus = false;
                if let Some(call) = self
                    .calls
                    .iter_mut()
                    .find(|c| &c.account_id == account_id && c.call_id == call_id)
                {
                    call.connected_at_epoch_ms = Some(now_epoch_ms());
                    call.negotiated_codec = Some(codec.clone());
                    if !call.local_hold {
                        call.phase = CallLinePhase::Active;
                        claim_focus = self.focused_call.is_none()
                            || self
                                .focused_call
                                .as_ref()
                                .is_some_and(|(a, c)| a == account_id && c == &call_id);
                    }
                }
                if claim_focus {
                    self.grant_audio_focus(account_id, &call_id);
                }
                self.logs.push(
                    LogLevel::Info,
                    "RTP",
                    format!("Call {call_id} established ({codec}, peer={remote_rtp})"),
                );
            }
            EngineEvent::CallHoldChanged {
                call_id,
                local_hold,
                remote_hold,
            } => {
                if let Some(call) = self
                    .calls
                    .iter_mut()
                    .find(|c| &c.account_id == account_id && c.call_id == call_id)
                {
                    call.local_hold = local_hold;
                    call.remote_hold = remote_hold;
                    call.phase = if local_hold || remote_hold {
                        CallLinePhase::OnHold {
                            local_hold,
                            remote_hold,
                        }
                    } else {
                        CallLinePhase::Active
                    };
                }
                if local_hold {
                    self.audio_hub
                        .release_focus_if_matches(account_id.as_str(), &call_id);
                }
            }
            EngineEvent::CallTerminated {
                call_id,
                status_code,
                reason,
                black_box_json,
            } => {
                self.notifications
                    .dismiss_incoming_call(account_id.as_str(), &call_id);
                self.audio_hub
                    .release_focus_if_matches(account_id.as_str(), &call_id);
                if self
                    .focused_call
                    .as_ref()
                    .is_some_and(|(a, c)| a == account_id && c == &call_id)
                {
                    self.focused_call = None;
                }

                if !black_box_json.is_empty() {
                    self.cache_black_box(account_id.clone(), call_id.clone(), black_box_json);
                }

                if let Some(pos) = self
                    .calls
                    .iter()
                    .position(|c| &c.account_id == account_id && c.call_id == call_id)
                {
                    let finished = self.calls.remove(pos);
                    let now_ms = now_epoch_ms();
                    let was_connected = finished.connected_at_epoch_ms.is_some();
                    let duration_secs = finished
                        .connected_at_epoch_ms
                        .map(|conn| (now_ms.saturating_sub(conn) / 1_000) as u32)
                        .unwrap_or(0);

                    if let Some(term_state) = classify_terminal_call_state(
                        was_connected,
                        finished.direction,
                        finished.locally_declined,
                        finished.locally_cancelled,
                        status_code,
                        &reason,
                    ) {
                        if self.calls.is_empty()
                            || (!was_connected && term_state != TerminalCallState::Cancelled)
                        {
                            self.outcome_seq = self.outcome_seq.saturating_add(1);
                            self.last_call_outcome = Some(LastCallOutcome {
                                seq: self.outcome_seq,
                                account_id: finished.account_id.clone(),
                                account_label: finished.account_label.clone(),
                                peer_display: finished.peer_display.clone(),
                                peer_target: finished.peer_target.clone(),
                                direction: finished.direction,
                                state: term_state,
                                status_code,
                                reason: reason.clone(),
                                duration_secs,
                                ended_at_epoch_ms: now_ms,
                            });
                        }
                    }

                    // If a 2nd line failed before connecting (or any call ended while 1 line remains),
                    // restore focus to the remaining line (and automatically resume it if the 2nd line failed to connect).
                    if self.calls.len() == 1 && self.focused_call.is_none() {
                        let rem_acc = self.calls[0].account_id.clone();
                        let rem_cid = self.calls[0].call_id.clone();
                        let should_auto_resume = !was_connected
                            && self.calls[0].local_hold
                            && !finished.locally_cancelled;
                        if should_auto_resume {
                            if let Some(running) = self.engines.get(&rem_acc) {
                                let _ = running.engine.send_command(EngineCommand::ResumeCall {
                                    call_id: rem_cid.clone(),
                                });
                                let _ = running.engine.send_command(EngineCommand::SetActiveCall {
                                    call_id: rem_cid.clone(),
                                });
                            }
                            self.calls[0].local_hold = false;
                            self.calls[0].phase = if self.calls[0].remote_hold {
                                CallLinePhase::OnHold {
                                    local_hold: false,
                                    remote_hold: true,
                                }
                            } else if self.calls[0].connected_at_epoch_ms.is_some() {
                                CallLinePhase::Active
                            } else {
                                self.calls[0].phase.clone()
                            };
                        }
                        self.grant_audio_focus(&rem_acc, &rem_cid);
                    }

                    let end_reason = describe_call_end_reason(
                        was_connected,
                        finished.direction,
                        finished.locally_declined,
                        finished.locally_cancelled,
                        finished.locally_hung_up,
                        status_code,
                        &reason,
                    );

                    let outcome = if was_connected {
                        CallOutcomeRecord::Answered
                    } else if finished.direction == CallDirectionRecord::Inbound {
                        if finished.locally_declined {
                            CallOutcomeRecord::Declined
                        } else {
                            let caller = finished
                                .peer_display
                                .clone()
                                .unwrap_or_else(|| finished.peer_target.clone());
                            self.notifications
                                .notify_missed_call(&caller, &finished.account_label);
                            CallOutcomeRecord::Missed
                        }
                    } else {
                        CallOutcomeRecord::Failed {
                            status_code,
                            reason: reason.clone(),
                        }
                    };

                    let entry = CallHistoryEntry {
                        id: format!("rec-{}", self.next_unique_token()),
                        account_id: finished.account_id,
                        account_label: finished.account_label,
                        peer_display: finished.peer_display,
                        peer_target: finished.peer_target.clone(),
                        direction: finished.direction,
                        outcome,
                        end_reason: Some(end_reason),
                        started_at_epoch_ms: finished.started_at_epoch_ms,
                        duration_secs,
                        negotiated_codec: finished.negotiated_codec,
                        srtp_active: finished.srtp_active,
                    };
                    if let Ok(updated) = self.storage.prepend_recent(&self.recents, entry) {
                        self.recents = updated.into();
                    }
                    self.logs.push(
                        LogLevel::Info,
                        "SIP",
                        format!(
                            "Call with {} ended ({reason}, {duration_secs}s)",
                            finished.peer_target
                        ),
                    );
                }
            }
            EngineEvent::TelemetryExported { call_id, json } => {
                let cid = call_id.unwrap_or_else(|| "snapshot".to_string());
                self.cache_black_box(account_id.clone(), cid.clone(), json.clone());
                if let Ok(saved) = self
                    .storage
                    .save_black_box_trace(&cid, now_epoch_ms(), &json)
                {
                    self.logs.push(
                        LogLevel::Info,
                        "DIAG",
                        format!("Saved Black-Box JSON to {}", saved.display()),
                    );
                }
            }
            EngineEvent::NetworkUpdated { local_sip_addr }
            | EngineEvent::Resumed { local_sip_addr } => {
                if let Some(running) = self.engines.get_mut(account_id) {
                    running.local_sip_addr = local_sip_addr;
                }
            }
            EngineEvent::CallMediaUpdated {
                call_id,
                remote_rtp,
            } => {
                self.logs.push(
                    LogLevel::Info,
                    "RTP",
                    format!("Call {call_id} media updated (peer={remote_rtp})"),
                );
            }
            EngineEvent::CallTransferRequested { call_id, refer_to } => {
                self.logs.push(
                    LogLevel::Info,
                    "XFER",
                    format!("Following remote REFER for {call_id} -> {refer_to}"),
                );
                if let Some(profile) = self.accounts.iter().find(|a| &a.id == account_id).cloned() {
                    if let Ok((target_uri, canonical)) =
                        resolve_dial_target_uri(&refer_to, &profile)
                    {
                        if let Some(running) = self.engines.get_mut(account_id) {
                            let _ = running
                                .engine
                                .send_command(EngineCommand::Hangup { call_id });
                            let _ = running
                                .engine
                                .send_command(EngineCommand::Dial { target_uri });
                            running.pending_outbound.push_back((None, canonical));
                        }
                    }
                }
            }
            EngineEvent::TransferStatus {
                call_id,
                status_code,
                reason,
                terminated,
            } => {
                let xfer_seq = self.next_id_seq;
                self.next_id_seq = self.next_id_seq.wrapping_add(1);
                if let Some(call) = self
                    .calls
                    .iter_mut()
                    .find(|c| &c.account_id == account_id && c.call_id == call_id)
                {
                    let prev_target = call
                        .last_transfer_status
                        .as_ref()
                        .and_then(|s| s.target.clone());
                    let mut progress =
                        classify_transfer_progress(status_code, &reason, prev_target);
                    progress.seq = xfer_seq;
                    call.last_transfer_status = Some(progress);
                }
                self.logs.push(
                    LogLevel::Info,
                    "XFER",
                    format!("Transfer status for {call_id}: {status_code} {reason}"),
                );
                if terminated && (200..300).contains(&status_code) {
                    if let Some(running) = self.engines.get(account_id) {
                        let _ = running
                            .engine
                            .send_command(EngineCommand::Hangup { call_id });
                    }
                }
            }
            EngineEvent::DtmfReceived { call_id, digit } => {
                let ch = digit.to_char();
                self.audio_hub.record_rx_dtmf(account_id.as_str(), ch);
                if let Some(call) = self
                    .calls
                    .iter_mut()
                    .find(|c| &c.account_id == account_id && c.call_id == call_id)
                {
                    append_dtmf_char(&mut call.rx_dtmf, ch);
                }
                self.logs.push(
                    LogLevel::Info,
                    "DTMF",
                    format!("Received '{ch}' on call {call_id}"),
                );
            }
            EngineEvent::Warning(msg) => {
                self.logs
                    .push(LogLevel::Warn, "ENGINE", format!("[{account_label}] {msg}"));
            }
            EngineEvent::Suspended | EngineEvent::Stopped => {}
        }
    }

    fn cache_black_box(&mut self, account_id: AccountId, call_id: String, json: String) {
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

    fn sync_tray_state(&self) {
        let total_enabled = self.accounts.iter().filter(|a| a.enabled).count();
        let online_accounts = self
            .engines
            .values()
            .filter(|r| r.status.is_online())
            .count();
        let has_error =
            !self.failed_accounts.is_empty() || self.engines.values().any(|r| r.status.is_error());
        let active_outbound_label = self
            .preferences
            .default_outbound_account
            .as_ref()
            .and_then(|id| self.accounts.iter().find(|a| &a.id == id && a.enabled))
            .or_else(|| self.accounts.iter().find(|a| a.enabled))
            .map(|a| format!("{} ({})", a.label, a.username))
            .unwrap_or_else(|| "No Active Line".to_string());

        self.tray.update_state(&TrayState {
            active_outbound_label,
            online_accounts,
            total_enabled_accounts: total_enabled,
            has_error,
            do_not_disturb: self.preferences.do_not_disturb,
            in_call: !self.calls.is_empty(),
        });
    }

    fn next_unique_token(&mut self) -> String {
        let seq = self.next_id_seq;
        self.next_id_seq = self.next_id_seq.saturating_add(1);
        format!("{}-{seq}", now_epoch_ms())
    }

    fn sync_audio_preferences(&self) {
        if let Some(rt) = &self.audio_runtime {
            let a = &self.preferences.audio;
            let aec_engine = match a.aec_backend {
                bmphone_storage::EchoCancellerBackend::BuiltIn => {
                    bmphone_audio::AecEngineKind::BuiltIn
                }
                bmphone_storage::EchoCancellerBackend::Sonora => {
                    bmphone_audio::AecEngineKind::Sonora
                }
                bmphone_storage::EchoCancellerBackend::WebrtcAec3 => {
                    bmphone_audio::AecEngineKind::WebrtcAec3
                }
            };
            let map_lvl = |lvl: bmphone_storage::VoiceDspLevel| match lvl {
                bmphone_storage::VoiceDspLevel::Off => bmphone_audio::DspLevel::Off,
                bmphone_storage::VoiceDspLevel::Low => bmphone_audio::DspLevel::Low,
                bmphone_storage::VoiceDspLevel::Medium => bmphone_audio::DspLevel::Medium,
                bmphone_storage::VoiceDspLevel::High => bmphone_audio::DspLevel::High,
            };
            rt.apply_settings(AudioEngineSettings {
                input_device: a.input_device.clone(),
                output_device: a.output_device.clone(),
                ringtone_id: a.ringtone_id.clone(),
                custom_ringtone_pcm: self.custom_ringtone_pcm.clone(),
                aec3_enabled: a.aec3_enabled,
                aec_engine,
                mic_gain_db: a.mic_gain_db,
                speaker_gain_db: a.speaker_gain_db,
                mic_agc: map_lvl(a.mic_agc),
                mic_noise_suppression: map_lvl(a.mic_noise_suppression),
                speaker_agc: map_lvl(a.speaker_agc),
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

    fn sync_audio_call_state(&mut self) {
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

    fn probe_outbound_route_change(&mut self) {
        if self.bind_ip.is_loopback() {
            return;
        }
        let now = Instant::now();
        if now.duration_since(self.last_route_probe_at) < Duration::from_secs(5) {
            return;
        }
        self.last_route_probe_at = now;
        let Some(reg_addr) = self.engines.values().next().map(|r| r.registrar_addr) else {
            return;
        };
        let detected_ip = UdpSocket::bind((self.bind_ip, 0))
            .and_then(|sock| {
                sock.connect(reg_addr)?;
                sock.local_addr().map(|a| a.ip())
            })
            .ok();
        if let Some(new_ip) = detected_ip {
            if let Some(old_ip) = self.last_route_ip {
                if old_ip != new_ip {
                    self.logs.push(
                        LogLevel::Info,
                        "NET",
                        format!("Local route IP changed ({old_ip} -> {new_ip})"),
                    );
                    self.last_route_ip = Some(new_ip);
                    self.reconnect_all_networks();
                    self.sync_tray_state();
                    return;
                }
            }
            self.last_route_ip = Some(new_ip);
        }
    }

    fn reconnect_single_account(&mut self, account_id: &AccountId) -> Result<(), CoreError> {
        let profile = self
            .accounts
            .iter()
            .find(|a| &a.id == account_id)
            .cloned()
            .ok_or_else(|| CoreError::AccountNotFound(account_id.0.clone()))?;

        if !profile.enabled {
            return Ok(());
        }
        if let Some(running) = self.engines.get(&profile.id) {
            let _ = running.engine.send_command(EngineCommand::NetworkChanged {
                new_bind_ip: self.bind_ip,
                new_sip_port: 0,
            });
            if profile.expires_secs > 0 {
                let _ = running.engine.send_command(EngineCommand::Register);
            }
        } else {
            self.failed_accounts.remove(&profile.id);
            self.start_account_engine(&profile);
        }
        self.logs.push(
            LogLevel::Info,
            "NET",
            format!("Triggered SIP reconnect for '{}'", profile.label),
        );
        Ok(())
    }

    fn reconnect_all_networks(&mut self) {
        let profiles = self.accounts.clone();
        for profile in &profiles {
            if !profile.enabled {
                continue;
            }
            if let Some(running) = self.engines.get(&profile.id) {
                let _ = running.engine.send_command(EngineCommand::NetworkChanged {
                    new_bind_ip: self.bind_ip,
                    new_sip_port: 0,
                });
                if profile.expires_secs > 0 {
                    let _ = running.engine.send_command(EngineCommand::Register);
                }
            } else {
                self.start_account_engine(profile);
            }
        }
        self.logs.push(
            LogLevel::Info,
            "NET",
            "Triggered SIP network transport recovery",
        );
    }

    fn install_decoded_custom_ringtone(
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

    fn shutdown_all_engines(&mut self) {
        let _ = self.flush_dirty_preferences();
        let ids: Vec<AccountId> = self.engines.keys().cloned().collect();
        for id in ids {
            self.stop_account_engine(&id);
        }
        self.audio_hub.clear_focus();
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

fn append_dtmf_char(history: &mut String, ch: char) {
    history.push(ch);
    while history.chars().count() > 24 {
        let mut chars = history.chars();
        chars.next();
        *history = chars.as_str().to_string();
    }
}

fn format_dtmf_history(tx: &str, rx: &str) -> String {
    match (tx.is_empty(), rx.is_empty()) {
        (true, true) => String::new(),
        (false, true) => tx.to_string(),
        (true, false) => format!("Rx {rx}"),
        (false, false) => format!("{tx} (Rx {rx})"),
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn resolve_registrar_addr(host: &str, port: u16, bind_ip: IpAddr) -> Result<SocketAddr, CoreError> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| CoreError::NetworkResolution(format!("{host}:{port}: {e}")))?
        .collect();
    if addrs.is_empty() {
        return Err(CoreError::NetworkResolution(format!(
            "no socket addresses resolved for {host}:{port}"
        )));
    }
    let want_v4 = bind_ip.is_ipv4();
    Ok(addrs
        .iter()
        .copied()
        .find(|a| a.is_ipv4() == want_v4)
        .unwrap_or(addrs[0]))
}

fn build_codec_list(choices: &[CodecChoice]) -> Vec<RtpCodec> {
    let mut codecs = Vec::with_capacity(choices.len() + 3);
    let mut has_opus = false;
    for choice in choices {
        match choice {
            CodecChoice::Opus => {
                has_opus = true;
                codecs.push(RtpCodec::opus());
            }
            CodecChoice::G722 => codecs.push(RtpCodec::g722()),
            CodecChoice::Pcmu => codecs.push(RtpCodec::pcmu()),
            CodecChoice::Pcma => codecs.push(RtpCodec::pcma()),
        }
    }
    if codecs.is_empty() {
        codecs.push(RtpCodec::pcmu());
    }
    if has_opus {
        codecs.push(RtpCodec::telephone_event_48k(102));
    }
    codecs.push(RtpCodec::cn());
    codecs.push(RtpCodec::telephone_event(101));
    codecs
}

pub(crate) fn classify_transfer_progress(
    status_code: u16,
    reason: &str,
    target: Option<String>,
) -> CallTransferProgress {
    let target_label = target.as_deref().unwrap_or("target");
    match status_code {
        100 | 202 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Pending,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Transferring to {target_label}…"),
            detail: format!("SIP {status_code} {reason}"),
        },
        180 | 183 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Ringing,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Target {target_label} is ringing…"),
            detail: format!("SIP {status_code} {reason}"),
        },
        200..=299 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Succeeded,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Transfer to {target_label} completed"),
            detail: format!("SIP {status_code} {reason}"),
        },
        404 | 410 | 484 | 604 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Failed,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Transfer failed: {target_label} not found"),
            detail: format!("SIP {status_code} · Number does not exist"),
        },
        486 | 600 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Failed,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Transfer failed: {target_label} is busy"),
            detail: format!("SIP {status_code} · Subscriber is on another call"),
        },
        408 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Failed,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Transfer failed: {target_label} did not answer"),
            detail: format!("SIP {status_code} · Request timed out"),
        },
        480 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Failed,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Transfer failed: {target_label} unavailable"),
            detail: format!("SIP {status_code} · Subscriber offline or unreachable"),
        },
        603 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Failed,
            status_code: Some(status_code),
            target: target.clone(),
            summary: format!("Transfer declined by {target_label}"),
            detail: format!("SIP {status_code} · Target rejected the call"),
        },
        403 | 405 | 488 | 501 => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Failed,
            status_code: Some(status_code),
            target: target.clone(),
            summary: "Transfer rejected by server".to_string(),
            detail: format!("SIP {status_code} {reason}"),
        },
        _ => CallTransferProgress {
            seq: 0,
            state: TransferProgressState::Failed,
            status_code: Some(status_code),
            target,
            summary: format!("Transfer failed ({status_code})"),
            detail: format!("SIP {status_code} {reason}"),
        },
    }
}

pub(crate) fn classify_terminal_call_state(
    was_connected: bool,
    direction: CallDirectionRecord,
    locally_declined: bool,
    locally_cancelled: bool,
    status_code: Option<u16>,
    reason: &str,
) -> Option<TerminalCallState> {
    if was_connected {
        return Some(TerminalCallState::Ended);
    }
    if direction == CallDirectionRecord::Inbound {
        return if locally_declined {
            None
        } else {
            Some(TerminalCallState::Missed)
        };
    }
    if locally_cancelled || status_code == Some(487) {
        return Some(TerminalCallState::Cancelled);
    }
    match status_code {
        Some(486 | 600) => Some(TerminalCallState::Busy),
        Some(603) => Some(TerminalCallState::Declined),
        Some(408) => Some(TerminalCallState::NoAnswer),
        Some(404 | 410 | 480 | 484 | 502 | 503 | 604) => Some(TerminalCallState::Unavailable),
        _ if reason.to_ascii_lowercase().contains("no answer") => Some(TerminalCallState::NoAnswer),
        _ => Some(TerminalCallState::Failed),
    }
}

#[allow(clippy::too_many_arguments)]
fn describe_call_end_reason(
    was_connected: bool,
    direction: CallDirectionRecord,
    locally_declined: bool,
    locally_cancelled: bool,
    locally_hung_up: bool,
    status_code: Option<u16>,
    reason: &str,
) -> String {
    let lower = reason.to_ascii_lowercase();
    if was_connected {
        if lower.contains("transfer") {
            return "Transferred".to_string();
        }
        if locally_hung_up {
            return "Ended by you".to_string();
        }
        if let Some(code) = status_code.filter(|&c| c >= 400) {
            return format!("Disconnected ({code})");
        }
        return "Ended by peer".to_string();
    }

    if direction == CallDirectionRecord::Inbound {
        return if locally_declined {
            "Declined".to_string()
        } else {
            "Missed".to_string()
        };
    }

    if locally_cancelled || status_code == Some(487) || lower == "cancelled" {
        return "Cancelled".to_string();
    }

    match status_code {
        Some(code @ (486 | 600)) => format!("Busy ({code})"),
        Some(603) => "Declined (603)".to_string(),
        Some(408) => "No answer (408)".to_string(),
        Some(code @ (404 | 410 | 484 | 604)) => format!("Not found ({code})"),
        Some(480) => "Unavailable (480)".to_string(),
        Some(code @ 502..=504) => format!("Service unavailable ({code})"),
        Some(code) => format!("Failed ({code})"),
        None if lower.contains("no answer") => "No answer".to_string(),
        None => {
            let trimmed = reason.trim();
            if trimmed.is_empty() {
                "Failed".to_string()
            } else {
                trimmed.to_string()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_end_reason_describes_answered_declined_and_sip_failures() {
        assert_eq!(
            describe_call_end_reason(
                true,
                CallDirectionRecord::Outbound,
                false,
                false,
                true,
                Some(200),
                "BYE"
            ),
            "Ended by you"
        );
        assert_eq!(
            describe_call_end_reason(
                true,
                CallDirectionRecord::Inbound,
                false,
                false,
                false,
                Some(200),
                "Remote BYE"
            ),
            "Ended by peer"
        );
        assert_eq!(
            describe_call_end_reason(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                false,
                Some(486),
                "Busy Here"
            ),
            "Busy (486)"
        );
        assert_eq!(
            describe_call_end_reason(
                false,
                CallDirectionRecord::Outbound,
                false,
                true,
                false,
                None,
                "Cancelled"
            ),
            "Cancelled"
        );
    }

    #[test]
    fn terminal_state_classification_covers_post_call_outcomes() {
        assert_eq!(
            classify_terminal_call_state(
                true,
                CallDirectionRecord::Outbound,
                false,
                false,
                Some(200),
                "BYE"
            ),
            Some(TerminalCallState::Ended)
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Outbound,
                false,
                true,
                Some(487),
                "Cancelled"
            ),
            Some(TerminalCallState::Cancelled)
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Inbound,
                true,
                false,
                Some(603),
                "Decline"
            ),
            None
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Inbound,
                false,
                false,
                Some(487),
                "Cancelled"
            ),
            Some(TerminalCallState::Missed)
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                Some(486),
                "Busy Here"
            ),
            Some(TerminalCallState::Busy)
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                Some(600),
                "Busy Everywhere"
            ),
            Some(TerminalCallState::Busy)
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                Some(408),
                "Request Timeout"
            ),
            Some(TerminalCallState::NoAnswer)
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                Some(603),
                "Decline"
            ),
            Some(TerminalCallState::Declined)
        );
        for code in [404, 480, 503] {
            assert_eq!(
                classify_terminal_call_state(
                    false,
                    CallDirectionRecord::Outbound,
                    false,
                    false,
                    Some(code),
                    "Unavailable"
                ),
                Some(TerminalCallState::Unavailable)
            );
        }
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                Some(500),
                "Server Internal Error"
            ),
            Some(TerminalCallState::Failed)
        );
        assert_eq!(
            classify_terminal_call_state(
                false,
                CallDirectionRecord::Outbound,
                false,
                false,
                None,
                "Transport timeout"
            ),
            Some(TerminalCallState::Failed)
        );
    }

    #[test]
    fn transfer_progress_classification_covers_pending_ringing_succeeded_and_errors() {
        let p = classify_transfer_progress(202, "Accepted", Some("7415".to_string()));
        assert_eq!(p.state, TransferProgressState::Pending);
        assert!(p.summary.contains("7415"));

        let r = classify_transfer_progress(180, "Ringing", Some("7415".to_string()));
        assert_eq!(r.state, TransferProgressState::Ringing);

        let ok = classify_transfer_progress(200, "OK", Some("7415".to_string()));
        assert_eq!(ok.state, TransferProgressState::Succeeded);

        let nf = classify_transfer_progress(404, "Not Found", Some("7415".to_string()));
        assert_eq!(nf.state, TransferProgressState::Failed);
        assert!(nf.summary.contains("not found"));

        let busy = classify_transfer_progress(486, "Busy Here", Some("7415".to_string()));
        assert_eq!(busy.state, TransferProgressState::Failed);
        assert!(busy.summary.contains("busy"));
    }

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
        assert!((storage.load_preferences().expect("load").audio.mic_gain_db - 6.0).abs() < 1e-4);

        drop(ctrl);
        assert!((storage.load_preferences().expect("load").audio.mic_gain_db - 9.5).abs() < 1e-4);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
