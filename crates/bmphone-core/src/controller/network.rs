//! MODULE_CONTRACT: Per-account `SipEngine` startup/shutdown (`start_account_engine`, `stop_account_engine`), `TlsConfig` & codec negotiation setup, and UDP outbound route-change probing (`probe_outbound_route_change`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; validates `AccountProfile` security rules before spawning `SipEngine`; advertises `User-Agent: bmphone/<ver> (bmsip/<ver>)` and `25 s` RFC 5626 UDP keep-alives.
//! SAFETY_AND_RT: Control-plane socket/engine lifecycle operations; never called from audio callbacks.

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use bmphone_platform::LogLevel;
use bmphone_storage::{
    AccountId, AccountProfile, CodecChoice, SipTransportKind, SrtpPolicy, VoicemailMwiPolicy,
};
use bmsip_core::dialog::{MwiMode, UaConfig};
use bmsip_core::sdp::{RtpCodec, SrtpMode};
use bmsip_core::sip::{SipTransport, SipUri};
use bmsip_engine::{EngineCommand, EngineConfig, SipEngine, TlsConfig};

use crate::error::CoreError;
use crate::state::AccountRegistrationStatus;

use super::{DnsResolveOutcome, PhoneController, RunningAccount};

impl PhoneController {
    pub(super) fn start_account_engine(&mut self, profile: &AccountProfile) {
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

        let trimmed_host = profile.registrar_host.trim();
        let literal_ip = trimmed_host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(trimmed_host)
            .parse::<IpAddr>()
            .ok();

        if let Some(ip) = literal_ip {
            let registrar_addr = SocketAddr::new(ip, profile.registrar_port);
            self.pending_dns.remove(&profile.id);
            self.spawn_account_engine_with_addr(profile, password, registrar_addr);
            return;
        }

        let generation = self.next_id_seq;
        self.next_id_seq = self.next_id_seq.wrapping_add(1);
        self.failed_accounts.remove(&profile.id);
        self.pending_dns.insert(profile.id.clone(), generation);

        let tx = self.dns_tx.clone();
        let acc_id = profile.id.clone();
        let prof_bg = profile.clone();
        let host_bg = trimmed_host.to_string();
        let port_bg = profile.registrar_port;
        let bind_ip = self.bind_ip;
        let spawned = std::thread::Builder::new()
            .name("bmphone-dns".to_string())
            .spawn(move || {
                let result = resolve_registrar_addr(&host_bg, port_bg, bind_ip);
                let _ = tx.send(DnsResolveOutcome {
                    account_id: acc_id,
                    generation,
                    profile: prof_bg,
                    password,
                    result,
                });
            });
        if let Err(err) = spawned {
            self.pending_dns.remove(&profile.id);
            let reason = format!("DNS worker spawn failed: {err}");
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
        }
    }

    pub(super) fn spawn_account_engine_with_addr(
        &mut self,
        profile: &AccountProfile,
        password: String,
        registrar_addr: SocketAddr,
    ) {
        let effective_domain = profile.effective_domain().to_string();
        let registrar_uri = SipUri::new(effective_domain.clone()).with_port(profile.registrar_port);

        let sip_transport = match profile.transport {
            SipTransportKind::Udp => SipTransport::Udp,
            SipTransportKind::Tcp => SipTransport::Tcp,
            SipTransportKind::Tls => SipTransport::Tls,
        };
        let mwi_mode = match profile.voicemail_mwi {
            VoicemailMwiPolicy::Auto => MwiMode::Auto,
            VoicemailMwiPolicy::Subscribe => MwiMode::Solicited,
            VoicemailMwiPolicy::Unsolicited => MwiMode::UnsolicitedOnly,
            VoicemailMwiPolicy::Disabled => MwiMode::Disabled,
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
        .with_mwi_mode(mwi_mode)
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
                        last_route_ip: (!local_addr.ip().is_unspecified())
                            .then_some(local_addr.ip()),
                        pending_outbound: VecDeque::new(),
                        subscribed_blf_targets: Vec::new(),
                    },
                );
                self.sync_blf_subscriptions();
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

    pub(super) fn stop_account_engine(&mut self, account_id: &AccountId) {
        self.pending_dns.remove(account_id);
        self.blf_states.retain(|(acc, _), _| acc != account_id);
        if let Some(running) = self.engines.remove(account_id) {
            let _ = running.engine.send_command(EngineCommand::Unregister);
            let _ = running.engine.shutdown();
        }
    }

    pub(super) fn hangup_all_on_account(&mut self, account_id: &AccountId) {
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
        self.closing_calls.retain(|c| &c.account_id != account_id);
        if self.calls.is_empty() {
            self.audio_hub.set_muted(false);
        }
        if self
            .focused_call
            .as_ref()
            .is_some_and(|(a, _)| a == account_id)
        {
            self.focused_call = None;
        }
    }

    pub(super) fn probe_outbound_route_change(&mut self) -> bool {
        if self.bind_ip.is_loopback() {
            return false;
        }
        let now = Instant::now();
        if now.duration_since(self.last_route_probe_at) < Duration::from_secs(5) {
            return false;
        }
        self.last_route_probe_at = now;

        let targets: Vec<(AccountId, SocketAddr, Option<IpAddr>)> = self
            .engines
            .iter()
            .map(|(id, r)| (id.clone(), r.registrar_addr, r.last_route_ip))
            .collect();

        let mut changed_accounts: Vec<(AccountId, IpAddr, IpAddr)> = Vec::new();
        for (acc_id, reg_addr, prev_ip) in targets {
            let detected_ip = UdpSocket::bind((self.bind_ip, 0))
                .and_then(|sock| {
                    sock.connect(reg_addr)?;
                    sock.local_addr().map(|a| a.ip())
                })
                .ok();
            if let Some(new_ip) = detected_ip {
                if let Some(running) = self.engines.get_mut(&acc_id) {
                    running.last_route_ip = Some(new_ip);
                }
                if let Some(old_ip) = prev_ip {
                    if old_ip != new_ip {
                        changed_accounts.push((acc_id, old_ip, new_ip));
                    }
                }
            }
        }

        if changed_accounts.is_empty() {
            return false;
        }

        for (acc_id, old_ip, new_ip) in changed_accounts {
            let label = self
                .accounts
                .iter()
                .find(|a| a.id == acc_id)
                .map(|a| a.label.clone())
                .unwrap_or_else(|| acc_id.0.clone());
            let expires_secs = self
                .accounts
                .iter()
                .find(|a| a.id == acc_id)
                .map_or(0, |a| a.expires_secs);
            self.logs.push(
                LogLevel::Info,
                "NET",
                format!("Local route IP changed for '{label}' ({old_ip} -> {new_ip})"),
            );
            if let Some(running) = self.engines.get(&acc_id) {
                let _ = running.engine.send_command(EngineCommand::NetworkChanged {
                    new_bind_ip: self.bind_ip,
                    new_sip_port: 0,
                });
                if expires_secs > 0 {
                    let _ = running.engine.send_command(EngineCommand::Register);
                }
            }
        }
        self.sync_tray_state();
        true
    }

    pub(super) fn reconnect_single_account(
        &mut self,
        account_id: &AccountId,
    ) -> Result<(), CoreError> {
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

    pub(super) fn reconnect_all_networks(&mut self) {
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
