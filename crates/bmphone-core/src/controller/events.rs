//! MODULE_CONTRACT: `SipEngine` event processor (`process_engine_event`), single-focus audio `SIP Hold` arbitration (`hold_all_except`, `grant_audio_focus`), DND screening, and `CallHistoryEntry` recording.
//! INVARIANTS: `#![forbid(unsafe_code)]`; at most one call across all accounts holds audio focus; failed 2nd consultation lines automatically restore focus and resume the primary held line.
//! SAFETY_AND_RT: Non-blocking state machine transitions invoked from `PhoneController::tick`.

use std::time::{SystemTime, UNIX_EPOCH};

use bmphone_platform::{IncomingCallNotification, LogLevel};
use bmphone_storage::{
    AccountId, CallDirectionRecord, CallHistoryEntry, CallOutcomeRecord, SrtpPolicy,
    VoicemailMwiPolicy,
};
use bmsip_core::dialog::RegistrationState;
use bmsip_engine::{EngineCommand, EngineEvent};

use crate::state::{AccountRegistrationStatus, CallLinePhase, LastCallOutcome, TerminalCallState};
use crate::uri_util::{
    canonical_blf_key, extract_peer_identity, extract_target_user_part, resolve_dial_target_uri,
};

use super::classify::{
    classify_terminal_call_state, classify_transfer_progress, describe_call_end_reason,
};
use super::{AccountMwiState, PendingOutboundMeta, PhoneController, StoredBlfState, TrackedCall};

impl PhoneController {
    /// Places every non-held active/early-media call except `keep` onto SIP `Hold`.
    pub(super) fn hold_all_except(&mut self, keep: Option<(&AccountId, &str)>) {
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

    pub(super) fn grant_audio_focus(&mut self, account_id: &AccountId, call_id: &str) {
        self.focused_call = Some((account_id.clone(), call_id.to_string()));
        self.audio_hub.acquire_focus(account_id.as_str(), call_id);
    }

    pub(super) fn process_engine_event(&mut self, account_id: &AccountId, event: EngineEvent) {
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
                self.sync_blf_subscriptions();
            }
            EngineEvent::OutboundCallStarted { call_id } => {
                let meta = self
                    .engines
                    .get_mut(account_id)
                    .and_then(|r| r.pending_outbound.pop_front())
                    .unwrap_or_else(|| PendingOutboundMeta {
                        peer_display: None,
                        peer_target: call_id.clone(),
                        is_voicemail_call: false,
                    });

                self.calls.push(TrackedCall {
                    account_id: account_id.clone(),
                    account_label,
                    call_id: call_id.clone(),
                    direction: CallDirectionRecord::Outbound,
                    peer_display: meta.peer_display,
                    peer_target: meta.peer_target,
                    is_voicemail_call: meta.is_voicemail_call,
                    phase: CallLinePhase::Dialing,
                    local_hold: false,
                    remote_hold: false,
                    started_at_epoch_ms: now_epoch_ms(),
                    connected_at_epoch_ms: None,
                    hangup_at_epoch_ms: None,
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
                    is_voicemail_call: false,
                    phase: CallLinePhase::Incoming,
                    local_hold: false,
                    remote_hold: false,
                    started_at_epoch_ms: now_ms,
                    connected_at_epoch_ms: None,
                    hangup_at_epoch_ms: None,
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
                if self.preferences.audio.connect_tone_enabled {
                    if let Some(rt) = &self.audio_runtime {
                        rt.play_call_connect_tone();
                    }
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
                answered_elsewhere,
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

                let (finished_opt, was_closing_locally) = if let Some(pos) = self
                    .calls
                    .iter()
                    .position(|c| &c.account_id == account_id && c.call_id == call_id)
                {
                    (Some(self.calls.remove(pos)), false)
                } else if let Some(pos) = self
                    .closing_calls
                    .iter()
                    .position(|c| &c.account_id == account_id && c.call_id == call_id)
                {
                    (Some(self.closing_calls.remove(pos)), true)
                } else {
                    (None, false)
                };

                let now_ms = now_epoch_ms();
                if !black_box_json.is_empty() {
                    let lower_reason = reason.to_ascii_lowercase();
                    let is_abnormal_teardown = if let Some(ref fin) = finished_opt {
                        let local_or_connected = fin.locally_cancelled
                            || fin.locally_hung_up
                            || fin.connected_at_epoch_ms.is_some();
                        (status_code == Some(408) && local_or_connected)
                            || (lower_reason.contains("timeout")
                                && (local_or_connected
                                    || lower_reason.contains("cancel")
                                    || lower_reason.contains("bye")
                                    || lower_reason.contains("ack")))
                    } else {
                        false
                    };
                    if is_abnormal_teardown {
                        if let Ok(saved) =
                            self.storage
                                .save_black_box_trace(&call_id, now_ms, &black_box_json)
                        {
                            self.logs.push(
                                LogLevel::Warn,
                                "DIAG",
                                format!(
                                    "Auto-saved Black-Box JSON for abnormal call teardown ({reason}) to {}",
                                    saved.display()
                                ),
                            );
                        }
                    }
                    self.cache_black_box(account_id.clone(), call_id.clone(), black_box_json);
                }

                if let Some(finished) = finished_opt {
                    if self.calls.is_empty() {
                        self.audio_hub.set_muted(false);
                    }
                    let was_connected = finished.connected_at_epoch_ms.is_some();
                    if !was_closing_locally
                        && self.preferences.audio.end_tone_enabled
                        && (was_connected || finished.direction == CallDirectionRecord::Outbound)
                    {
                        if let Some(rt) = &self.audio_runtime {
                            rt.play_call_end_tone();
                        }
                    }
                    let effective_end_ms = finished.hangup_at_epoch_ms.unwrap_or(now_ms);
                    let duration_secs = finished
                        .connected_at_epoch_ms
                        .map(|conn| (effective_end_ms.saturating_sub(conn) / 1_000) as u32)
                        .unwrap_or(0);

                    if !was_closing_locally {
                        if let Some(term_state) = classify_terminal_call_state(
                            was_connected,
                            finished.direction,
                            finished.locally_declined,
                            answered_elsewhere,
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
                                    ended_at_epoch_ms: effective_end_ms,
                                });
                            }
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
                        answered_elsewhere,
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
                        } else if answered_elsewhere {
                            CallOutcomeRecord::AnsweredElsewhere
                        } else {
                            let caller = finished
                                .peer_display
                                .clone()
                                .unwrap_or_else(|| finished.peer_target.clone());
                            self.notifications
                                .notify_missed_call(&caller, &finished.account_label);
                            self.unread_missed_calls = self.unread_missed_calls.saturating_add(1);
                            CallOutcomeRecord::Missed
                        }
                    } else if finished.locally_cancelled {
                        let norm_code = match status_code {
                            Some(408) | None => Some(487),
                            other => other,
                        };
                        let norm_reason = if status_code == Some(408) || status_code.is_none() {
                            "Request Terminated".to_string()
                        } else {
                            reason.clone()
                        };
                        CallOutcomeRecord::Failed {
                            status_code: norm_code,
                            reason: norm_reason,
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
                    let log_reason = if answered_elsewhere && !was_connected {
                        format!("{reason}, answered elsewhere")
                    } else {
                        reason.clone()
                    };
                    self.logs.push(
                        LogLevel::Info,
                        "SIP",
                        format!(
                            "Call with {} ended ({log_reason}, {duration_secs}s)",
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
                        let _ = self.initiate_local_hangup(account_id, &call_id);
                        if let Some(running) = self.engines.get_mut(account_id) {
                            let _ = running
                                .engine
                                .send_command(EngineCommand::Dial { target_uri });
                            running.pending_outbound.push_back(PendingOutboundMeta {
                                peer_display: None,
                                peer_target: canonical,
                                is_voicemail_call: false,
                            });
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
                    let _ = self.initiate_local_hangup(account_id, &call_id);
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
            EngineEvent::VoicemailUpdated {
                messages_waiting,
                message_account,
                new_messages,
                old_messages,
                urgent_new,
                urgent_old,
            } => {
                let Some(profile) = self.accounts.iter().find(|a| &a.id == account_id).cloned()
                else {
                    return;
                };
                if !profile.enabled || profile.voicemail_mwi == VoicemailMwiPolicy::Disabled {
                    return;
                }
                let next_unread = if messages_waiting {
                    new_messages.max(1)
                } else {
                    0
                };
                let prev_unread = self
                    .voicemail_states
                    .get(account_id)
                    .map_or(0, |s| s.prev_unread);
                self.voicemail_states.insert(
                    account_id.clone(),
                    AccountMwiState {
                        messages_waiting,
                        new_messages,
                        old_messages,
                        urgent_new,
                        urgent_old,
                        message_account,
                        prev_unread: next_unread,
                    },
                );
                self.logs.push(
                    LogLevel::Info,
                    "MWI",
                    format!(
                        "'{account_label}' MWI: waiting={messages_waiting}, new={new_messages}, saved={old_messages}, urgent={urgent_new}"
                    ),
                );
                if next_unread == 0 {
                    self.notifications.dismiss_voicemail(account_id.as_str());
                } else if next_unread > prev_unread
                    && !self.preferences.do_not_disturb
                    && !profile.do_not_disturb
                {
                    self.notifications.notify_voicemail(
                        account_id.as_str(),
                        &account_label,
                        next_unread,
                        urgent_new,
                    );
                }
            }
            EngineEvent::BlfUpdated {
                target_uri,
                status,
                remote_uri,
                remote_display,
                pickup_replaces,
                note,
            } => {
                let Some(profile) = self.accounts.iter().find(|a| &a.id == account_id) else {
                    return;
                };
                if !profile.enabled {
                    return;
                }
                let Some(raw_key) = canonical_blf_key(&target_uri, profile) else {
                    return;
                };
                // Many PBXs (e.g. FreeSWITCH with `force-subscription-domain`) emit `<dialog-info entity="sip:710@pbx-domain">`
                // even when the user configured the account by IP (`172.21.0.4`). When the NOTIFY resolves to `ext:<user>@<host>`
                // and no contact explicitly targets that external key, map it to `local:<user>` if this account monitors `<user>`.
                let key = if let Some(rest) = raw_key.strip_prefix("ext:") {
                    if let Some((user, _host)) = rest.split_once('@') {
                        let local_key = format!("local:{user}");
                        let has_explicit_ext = self.contacts.iter().any(|c| {
                            c.blf_enabled
                                && self.resolve_contact_account_id(c).as_ref() == Some(account_id)
                                && canonical_blf_key(&c.target, profile).as_deref()
                                    == Some(raw_key.as_str())
                        });
                        let has_local_contact = self.contacts.iter().any(|c| {
                            c.blf_enabled
                                && self.resolve_contact_account_id(c).as_ref() == Some(account_id)
                                && canonical_blf_key(&c.target, profile).as_deref()
                                    == Some(local_key.as_str())
                        });
                        if !has_explicit_ext && has_local_contact {
                            local_key
                        } else {
                            raw_key
                        }
                    } else {
                        raw_key
                    }
                } else {
                    raw_key
                };
                let remote_party = format_blf_remote_party(
                    remote_display.as_deref(),
                    remote_uri.as_deref(),
                    &self.contacts,
                );
                self.blf_states.insert(
                    (account_id.clone(), key),
                    StoredBlfState {
                        status,
                        remote_party,
                        pickup_replaces,
                        target_uri,
                        note,
                    },
                );
            }
            EngineEvent::Warning(msg) => {
                self.logs
                    .push(LogLevel::Warn, "ENGINE", format!("[{account_label}] {msg}"));
            }
            EngineEvent::Suspended | EngineEvent::Stopped => {}
        }
    }
}

pub(super) fn append_dtmf_char(history: &mut String, ch: char) {
    history.push(ch);
    while history.chars().count() > 24 {
        let mut chars = history.chars();
        chars.next();
        *history = chars.as_str().to_string();
    }
}

pub(super) fn format_dtmf_history(tx: &str, rx: &str) -> String {
    match (tx.is_empty(), rx.is_empty()) {
        (true, true) => String::new(),
        (false, true) => tx.to_string(),
        (true, false) => format!("Rx {rx}"),
        (false, false) => format!("{tx} (Rx {rx})"),
    }
}

pub(super) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_blf_remote_party(
    remote_display: Option<&str>,
    remote_uri: Option<&str>,
    contacts: &[bmphone_storage::ContactEntry],
) -> Option<String> {
    let uri_user = remote_uri.and_then(extract_target_user_part);
    if let Some(uri) = remote_uri {
        let (matched_disp, _) = extract_peer_identity(uri, contacts);
        if let Some(disp) = matched_disp {
            return Some(match uri_user {
                Some(ref u) if !u.eq_ignore_ascii_case(&disp) => format!("{disp} ({u})"),
                _ => disp,
            });
        }
    }
    if let Some(disp) = remote_display.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(match uri_user {
            Some(ref u) if !u.eq_ignore_ascii_case(disp) => format!("{disp} ({u})"),
            _ => disp.to_string(),
        });
    }
    uri_user.or_else(|| {
        remote_uri
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}
