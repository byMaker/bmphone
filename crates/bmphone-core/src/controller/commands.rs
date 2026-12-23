//! MODULE_CONTRACT: `UiCommand` execution handlers (`handle_command`, `dispatch_command`) covering account CRUD, directory contacts/recents, call control, DTMF, Blind/Attended transfer, audio/DSP preferences, and custom ringtones.
//! INVARIANTS: `#![forbid(unsafe_code)]`; enforces `MAX_SIP_ACCOUNTS`, maximum 2 concurrent call lines, single-focus `SIP Hold` arbitration prior to `Dial`/`Answer`/`FocusCall`, and OS Keyring secret redaction.
//! SAFETY_AND_RT: Non-blocking command dispatch into `SipEngine` and `AudioRuntime` queues.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use bmphone_platform::LogLevel;
use bmphone_storage::{
    AccountId, AccountProfile, CallDirectionRecord, ContactId, DtmfMode, VoicemailMwiPolicy,
    MAX_SIP_ACCOUNTS,
};
use bmsip_engine::EngineCommand;
use bmsip_media::DtmfDigit;

use crate::error::CoreError;
use crate::state::{CallLinePhase, CallTransferProgress, TransferProgressState, UiCommand};
use crate::uri_util::{canonical_blf_key, extract_target_user_part, resolve_dial_target_uri};

use super::events::{append_dtmf_char, now_epoch_ms};
use super::{PendingOutboundMeta, PhoneController};

impl PhoneController {
    pub(super) fn initiate_local_hangup(
        &mut self,
        account_id: &AccountId,
        call_id: &str,
    ) -> Result<(), CoreError> {
        let now_ms = now_epoch_ms();
        let mut play_end_tone = false;

        if let Some(pos) = self
            .calls
            .iter()
            .position(|c| &c.account_id == account_id && c.call_id == call_id)
        {
            let mut call = self.calls.remove(pos);
            call.hangup_at_epoch_ms = Some(now_ms);
            let was_connected = call.connected_at_epoch_ms.is_some();
            if was_connected {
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
            play_end_tone = self.preferences.audio.end_tone_enabled
                && (was_connected || call.direction == CallDirectionRecord::Outbound);
            if self.closing_calls.len() >= super::MAX_CLOSING_CALLS {
                self.closing_calls.remove(0);
            }
            self.closing_calls.push(call);
        }

        self.notifications
            .dismiss_incoming_call(account_id.as_str(), call_id);
        self.audio_hub
            .release_focus_if_matches(account_id.as_str(), call_id);
        if self
            .focused_call
            .as_ref()
            .is_some_and(|(a, c)| a == account_id && c == call_id)
        {
            self.focused_call = None;
        }
        if self.calls.is_empty() {
            self.audio_hub.set_muted(false);
        } else if self.calls.len() == 1 && self.focused_call.is_none() {
            let rem_acc = self.calls[0].account_id.clone();
            let rem_cid = self.calls[0].call_id.clone();
            self.grant_audio_focus(&rem_acc, &rem_cid);
        }
        if play_end_tone {
            if let Some(rt) = &self.audio_runtime {
                rt.play_call_end_tone();
            }
        }

        if let Some(running) = self.engines.get(account_id) {
            running.engine.send_command(EngineCommand::Hangup {
                call_id: call_id.to_string(),
            })?;
        }
        Ok(())
    }

    pub fn handle_command(&mut self, command: UiCommand) -> Result<Option<PathBuf>, CoreError> {
        let res = self.dispatch_command(command);
        self.sync_audio_call_state();
        if !self.should_quit {
            self.sync_tray_state();
        }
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
                if !profile.enabled || profile.voicemail_mwi == VoicemailMwiPolicy::Disabled {
                    self.voicemail_states.remove(&profile.id);
                    self.notifications.dismiss_voicemail(profile.id.as_str());
                }
                if profile.enabled {
                    self.start_account_engine(&profile);
                }
                self.sync_blf_subscriptions();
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
                    self.voicemail_states.remove(&account_id);
                    self.notifications.dismiss_voicemail(account_id.as_str());
                }
                self.sync_blf_subscriptions();
                self.sync_tray_state();
                Ok(None)
            }
            UiCommand::RemoveAccount { account_id } => {
                self.hangup_all_on_account(&account_id);
                self.stop_account_engine(&account_id);
                self.failed_accounts.remove(&account_id);
                self.accounts_with_password.remove(&account_id);
                self.voicemail_states.remove(&account_id);
                self.notifications.dismiss_voicemail(account_id.as_str());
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
                self.sync_blf_subscriptions();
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
                self.sync_blf_subscriptions();
                self.sync_tray_state();
                Ok(None)
            }
            UiCommand::UpsertContact { mut contact } => {
                if contact.blf_enabled
                    && contact
                        .preferred_account
                        .as_ref()
                        .is_none_or(|id| !self.accounts.iter().any(|a| &a.id == id))
                {
                    contact.preferred_account = self.default_concrete_account_id();
                }
                let updated = self.storage.upsert_contact(contact)?;
                self.set_sorted_contacts(updated);
                self.sync_blf_subscriptions();
                Ok(None)
            }
            UiCommand::DeleteContact { contact_id } => {
                let updated = self.storage.delete_contact(&contact_id)?;
                self.set_sorted_contacts(updated);
                self.sync_blf_subscriptions();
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
                self.unread_missed_calls = 0;
                self.notifications.dismiss_missed_calls();
                Ok(None)
            }
            UiCommand::ClearUnreadMissedCalls => {
                self.unread_missed_calls = 0;
                self.notifications.dismiss_missed_calls();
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
                let mwi_acc = self
                    .voicemail_states
                    .get(&chosen_id)
                    .and_then(|s| s.message_account.as_deref());
                let is_voicemail_call = profile
                    .resolve_voicemail_target(mwi_acc)
                    .and_then(|vm| resolve_dial_target_uri(&vm, &profile).ok())
                    .is_some_and(|(_, vm_canonical)| {
                        vm_canonical.eq_ignore_ascii_case(&canonical_target)
                    });
                let matched_display = self
                    .contacts
                    .iter()
                    .find(|c| {
                        c.target.eq_ignore_ascii_case(&canonical_target)
                            || c.target.eq_ignore_ascii_case(target.trim())
                    })
                    .map(|c| c.display_name.clone())
                    .or_else(|| is_voicemail_call.then(|| "Voicemail".to_string()));

                // Place any existing active call on Hold BEFORE starting the new outbound call.
                self.hold_all_except(None);

                let running = self
                    .engines
                    .get_mut(&chosen_id)
                    .ok_or_else(|| CoreError::AccountNotFound(chosen_id.0.clone()))?;
                running.engine.send_command(EngineCommand::Dial {
                    target_uri: target_uri.clone(),
                })?;
                running.pending_outbound.push_back(PendingOutboundMeta {
                    peer_display: matched_display,
                    peer_target: canonical_target.clone(),
                    is_voicemail_call,
                });
                self.last_call_outcome = None;
                if is_voicemail_call {
                    self.notifications.dismiss_voicemail(chosen_id.as_str());
                }

                self.logs.push(
                    LogLevel::Info,
                    "SIP",
                    format!("Dialing {canonical_target} via '{}'", profile.label),
                );
                Ok(None)
            }
            UiCommand::PickupBlfContact { contact_id } => {
                if self.calls.len() >= 2 {
                    return Err(CoreError::Validation(
                        "Maximum of 2 concurrent call lines reached".to_string(),
                    ));
                }
                let contact = self
                    .contacts
                    .iter()
                    .find(|c| c.id == contact_id)
                    .cloned()
                    .ok_or_else(|| {
                        CoreError::Validation(format!(
                            "contact '{}' not found",
                            contact_id.as_str()
                        ))
                    })?;

                let chosen_id = self.resolve_contact_account_id(&contact).ok_or_else(|| {
                    CoreError::Validation("no enabled SIP account available".to_string())
                })?;
                let profile = self
                    .accounts
                    .iter()
                    .find(|a| a.id == chosen_id)
                    .cloned()
                    .ok_or_else(|| CoreError::AccountNotFound(chosen_id.0.clone()))?;

                let stored = canonical_blf_key(&contact.target, &profile)
                    .and_then(|key| self.blf_states.get(&(chosen_id.clone(), key)).cloned());
                let ext_user = extract_target_user_part(&contact.target);
                let prefix = profile.pickup_prefix.trim().to_string();

                let (cmd, canonical_target) = if !prefix.is_empty() {
                    let user = ext_user.ok_or_else(|| {
                        CoreError::InvalidTarget(format!(
                            "cannot extract extension for pickup from '{}'",
                            contact.target
                        ))
                    })?;
                    let pickup_raw = format!("{prefix}{user}");
                    let (target_uri, canonical) = resolve_dial_target_uri(&pickup_raw, &profile)?;
                    (EngineCommand::Dial { target_uri }, canonical)
                } else if let Some(replaces) =
                    stored.as_ref().and_then(|s| s.pickup_replaces.clone())
                {
                    let raw_target = stored
                        .as_ref()
                        .map(|s| s.target_uri.as_str())
                        .unwrap_or(&contact.target);
                    let (target_uri, canonical) = resolve_dial_target_uri(raw_target, &profile)?;
                    (
                        EngineCommand::DialWithReplaces {
                            target_uri,
                            replaces,
                        },
                        canonical,
                    )
                } else {
                    let user = ext_user.ok_or_else(|| {
                        CoreError::InvalidTarget(format!(
                            "cannot extract extension for pickup from '{}'",
                            contact.target
                        ))
                    })?;
                    let fallback_raw = format!("{}{user}", bmphone_storage::DEFAULT_PICKUP_PREFIX);
                    let (target_uri, canonical) = resolve_dial_target_uri(&fallback_raw, &profile)?;
                    (EngineCommand::Dial { target_uri }, canonical)
                };

                self.hold_all_except(None);
                let running = self
                    .engines
                    .get_mut(&chosen_id)
                    .ok_or_else(|| CoreError::AccountNotFound(chosen_id.0.clone()))?;
                running.engine.send_command(cmd)?;
                running.pending_outbound.push_back(PendingOutboundMeta {
                    peer_display: Some(format!("Pickup {}", contact.display_name)),
                    peer_target: canonical_target.clone(),
                    is_voicemail_call: false,
                });
                self.last_call_outcome = None;
                self.logs.push(
                    LogLevel::Info,
                    "BLF",
                    format!(
                        "Directed pickup for '{}' ({canonical_target}) via '{}'",
                        contact.display_name, profile.label
                    ),
                );
                Ok(None)
            }
            UiCommand::DialVoicemail { account_id } => {
                if self.calls.len() >= 2 {
                    return Err(CoreError::Validation(
                        "Maximum of 2 concurrent call lines reached".to_string(),
                    ));
                }
                let has_unread = |acc: &AccountProfile| {
                    acc.enabled
                        && acc.voicemail_mwi != VoicemailMwiPolicy::Disabled
                        && self
                            .voicemail_states
                            .get(&acc.id)
                            .is_some_and(|s| s.unread_count() > 0)
                };
                let chosen_id = account_id
                    .filter(|id| self.accounts.iter().any(|a| &a.id == id && a.enabled))
                    .or_else(|| {
                        self.preferences
                            .default_outbound_account
                            .as_ref()
                            .filter(|id| {
                                self.accounts.iter().any(|a| &a.id == *id && has_unread(a))
                            })
                            .cloned()
                    })
                    .or_else(|| {
                        self.accounts
                            .iter()
                            .find(|a| has_unread(a))
                            .map(|a| a.id.clone())
                    })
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

                let mwi_acc = self
                    .voicemail_states
                    .get(&chosen_id)
                    .and_then(|s| s.message_account.as_deref());
                let raw_target = profile.resolve_voicemail_target(mwi_acc).ok_or_else(|| {
                    CoreError::Validation(format!(
                        "Voicemail number not set for '{}' (enter e.g. *97 in Account Settings)",
                        profile.label
                    ))
                })?;

                let (target_uri, canonical_target) =
                    resolve_dial_target_uri(&raw_target, &profile)?;

                self.hold_all_except(None);

                let running = self
                    .engines
                    .get_mut(&chosen_id)
                    .ok_or_else(|| CoreError::AccountNotFound(chosen_id.0.clone()))?;
                running.engine.send_command(EngineCommand::Dial {
                    target_uri: target_uri.clone(),
                })?;
                running.pending_outbound.push_back(PendingOutboundMeta {
                    peer_display: Some("Voicemail".to_string()),
                    peer_target: canonical_target.clone(),
                    is_voicemail_call: true,
                });
                self.last_call_outcome = None;
                self.notifications.dismiss_voicemail(chosen_id.as_str());

                self.logs.push(
                    LogLevel::Info,
                    "SIP",
                    format!(
                        "Dialing voicemail ({canonical_target}) via '{}'",
                        profile.label
                    ),
                );
                Ok(None)
            }
            UiCommand::RefreshVoicemail { account_id } => {
                let running = self
                    .engines
                    .get(&account_id)
                    .ok_or_else(|| CoreError::AccountNotFound(account_id.0.clone()))?;
                running
                    .engine
                    .send_command(EngineCommand::RefreshVoicemail)?;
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
                self.initiate_local_hangup(&account_id, &call_id)?;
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
                    let default_acc_changed = self.preferences.default_outbound_account
                        != preferences.default_outbound_account;
                    let tray_changed = self.preferences.do_not_disturb
                        != preferences.do_not_disturb
                        || default_acc_changed;
                    self.preferences = Arc::new(preferences);
                    self.dirty_prefs_since = Some(Instant::now());
                    if sort_changed {
                        let list = self.contacts.to_vec();
                        self.set_sorted_contacts(list);
                    }
                    if audio_changed {
                        self.sync_audio_preferences();
                    }
                    if default_acc_changed {
                        self.sync_blf_subscriptions();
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
            UiCommand::PlayCallCuePreview { connect } => {
                if let Some(rt) = &self.audio_runtime {
                    if connect {
                        rt.play_call_connect_tone();
                    } else {
                        rt.play_call_end_tone();
                    }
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
}
