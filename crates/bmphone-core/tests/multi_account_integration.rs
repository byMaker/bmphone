//! MODULE_CONTRACT: Deterministic headless multi-account SIP integration tests verifying single-focus `SIP Hold` arbitration, Recents -> Contacts workflow, Black-Box export, and live Docker Asterisk PJSIP interoperability.
//! INVARIANTS: Uses isolated temporary storage directories and `InMemoryCredentialStore` so parallel test runs never share global state or host keyrings.
//! SAFETY_AND_RT: Headless integration harness; zero GUI or hardware audio dependencies.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bmphone_core::{
    AccountId, AccountProfile, AccountRegistrationStatus, AppLogBuffer, CallLinePhase,
    CallOutcomeRecord, CodecChoice, ContactBlfStatus, ContactEntry, ContactId, ControllerDeps,
    DtmfMode, InMemoryCredentialStore, IncomingCallNotification, LogLevel, NoopNotificationBackend,
    NoopTrayBackend, NotificationAction, NotificationBackend, PhoneController, RedactedSecret,
    SingleFocusAudioHub, SipTransportKind, SrtpPolicy, StorageManager, TrayAction, TrayBackend,
    TrayState, UiCommand,
};
use bmsip_core::dialog::UaConfig;
use bmsip_core::sdp::RtpCodec;
use bmsip_core::sip::SipUri;
use bmsip_engine::{
    EngineCommand, EngineConfig, EngineEvent, NullAudioPort, SipEngine, WavAudioPort,
};
use bmsip_media::{DtmfDigit, WavPcm16};

static LAB_TEST_MUTEX: Mutex<()> = Mutex::new(());

fn temp_test_root(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("bmphone-core-it-{name}-{nanos}"))
}

fn spawn_p2p_peer(username: &str, outbound_target_addr: SocketAddr) -> (SipEngine, SocketAddr) {
    let bind_ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let mut ua = UaConfig::new(
        username,
        "",
        "127.0.0.1",
        SipUri::new("127.0.0.1"),
        "127.0.0.1",
        0,
    );
    ua.expires_secs = 0;
    ua.supported_codecs = vec![
        RtpCodec::opus(),
        RtpCodec::g722(),
        RtpCodec::pcmu(),
        RtpCodec::pcma(),
        RtpCodec::telephone_event_48k(102),
        RtpCodec::cn(),
        RtpCodec::telephone_event(101),
    ];
    let cfg = EngineConfig::new(ua, outbound_target_addr, bind_ip, 0);
    let engine = SipEngine::spawn(cfg, Box::new(NullAudioPort::default())).unwrap();
    let addr = engine.local_sip_addr();
    (engine, addr)
}

fn wait_until<F>(controller: &mut PhoneController, timeout: Duration, mut pred: F) -> bool
where
    F: FnMut(&PhoneController) -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        controller.tick();
        if pred(controller) {
            return true;
        }
        thread::sleep(Duration::from_millis(15));
    }
    controller.tick();
    pred(controller)
}

#[test]
fn multi_account_single_focus_auto_holds_previous_line_and_saves_recent_contact() {
    let root = temp_test_root("p2p-arbitration");
    let deps = ControllerDeps {
        storage: StorageManager::single_root(&root),
        credentials: Arc::new(InMemoryCredentialStore::new()),
        logs: Arc::new(AppLogBuffer::new(256)),
        audio_hub: Arc::new(SingleFocusAudioHub::new()),
        audio_runtime: None,
        tray: Arc::new(NoopTrayBackend),
        notifications: Arc::new(NoopNotificationBackend),
        bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
    };
    let mut controller = PhoneController::boot(deps).unwrap();

    // Peer 1 accepts calls dialed from Work Line.
    let placeholder_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 5060);
    let (peer1, peer1_addr) = spawn_p2p_peer("peer1", placeholder_addr);

    // Configure two concurrent direct P2P accounts (expires_secs = 0).
    let acc_work_id = AccountId::new("work").unwrap();
    let mut acc_work = AccountProfile::new(
        acc_work_id.clone(),
        "Work Line",
        "alice",
        "127.0.0.1",
        "127.0.0.1",
    );
    acc_work.registrar_port = peer1_addr.port();
    acc_work.expires_secs = 0;

    let acc_home_id = AccountId::new("home").unwrap();
    let mut acc_home = AccountProfile::new(
        acc_home_id.clone(),
        "Home Line",
        "bob",
        "127.0.0.1",
        "127.0.0.1",
    );
    acc_home.expires_secs = 0;

    controller
        .handle_command(UiCommand::UpsertAccount {
            profile: acc_work,
            password: None,
        })
        .unwrap();
    controller
        .handle_command(UiCommand::UpsertAccount {
            profile: acc_home,
            password: None,
        })
        .unwrap();

    let home_addr = controller.account_local_sip_addr(&acc_home_id).unwrap();
    // Peer 2 routes its outbound INVITEs directly to Home Line's bound socket.
    let (peer2, _peer2_addr) = spawn_p2p_peer("peer2", home_addr);
    assert_eq!(controller.snapshot().online_account_count, 2);

    // 1. Dial Peer 1 from Work Line; Peer 1 auto-answers.
    controller
        .handle_command(UiCommand::Dial {
            account_id: Some(acc_work_id.clone()),
            target: format!("sip:peer1@{peer1_addr}"),
        })
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        controller.tick();
        while let Some(ev) = peer1.try_recv_event() {
            if let EngineEvent::IncomingCall { call_id, .. } = ev {
                peer1
                    .send_command(EngineCommand::Answer { call_id })
                    .unwrap();
            }
        }
        if controller
            .snapshot()
            .active_calls
            .iter()
            .any(|c| c.account_id == acc_work_id && c.phase == CallLinePhase::Active)
        {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }

    let snap1 = controller.snapshot();
    assert_eq!(snap1.active_calls.len(), 1);
    let work_call_id = snap1.active_calls[0].call_id.clone();
    assert!(snap1.active_calls[0].has_audio_focus);

    // 2. Peer 2 places an inbound call to Home Line!
    let home_target = SipUri::parse(&format!("sip:bob@{home_addr}")).unwrap();
    peer2
        .send_command(EngineCommand::Dial {
            target_uri: home_target,
        })
        .unwrap();

    assert!(wait_until(&mut controller, Duration::from_secs(4), |c| {
        c.snapshot()
            .active_calls
            .iter()
            .any(|line| line.account_id == acc_home_id && line.phase == CallLinePhase::Incoming)
    }));

    let home_call_id = controller
        .snapshot()
        .active_calls
        .iter()
        .find(|line| line.account_id == acc_home_id)
        .unwrap()
        .call_id
        .clone();

    // 3. Answer Home Line -> Work Line must automatically transition to OnHold!
    controller
        .handle_command(UiCommand::Answer {
            account_id: acc_home_id.clone(),
            call_id: home_call_id.clone(),
        })
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        controller.tick();
        let _ = peer1.try_recv_event();
        let _ = peer2.try_recv_event();
        let s = controller.snapshot();
        let home_active = s
            .active_calls
            .iter()
            .any(|l| l.call_id == home_call_id && l.phase == CallLinePhase::Active);
        let work_held = s
            .active_calls
            .iter()
            .any(|l| l.call_id == work_call_id && l.phase.is_locally_held());
        if home_active && work_held {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }

    let snap2 = controller.snapshot();
    assert_eq!(
        snap2.focused_call,
        Some((acc_home_id.clone(), home_call_id.clone()))
    );
    assert!(snap2
        .active_calls
        .iter()
        .any(|l| l.call_id == work_call_id && l.phase.is_locally_held() && !l.has_audio_focus));
    assert!(snap2.active_calls.iter().any(|l| l.call_id == home_call_id
        && l.phase == CallLinePhase::Active
        && l.has_audio_focus));

    // 4. Switch focus back to Work Line -> Home Line is auto-held and Work Line resumes!
    controller
        .handle_command(UiCommand::FocusCall {
            account_id: acc_work_id.clone(),
            call_id: work_call_id.clone(),
        })
        .unwrap();

    assert!(wait_until(&mut controller, Duration::from_secs(4), |c| {
        let _ = peer1.try_recv_event();
        let _ = peer2.try_recv_event();
        let s = c.snapshot();
        s.active_calls
            .iter()
            .any(|l| l.call_id == work_call_id && l.phase == CallLinePhase::Active)
            && s.active_calls
                .iter()
                .any(|l| l.call_id == home_call_id && l.phase.is_locally_held())
    }));

    // 5. Hang up both calls, export Black-Box JSON, and save caller from Recents to Contacts!
    controller
        .handle_command(UiCommand::Hangup {
            account_id: acc_work_id.clone(),
            call_id: work_call_id.clone(),
        })
        .unwrap();
    controller
        .handle_command(UiCommand::Hangup {
            account_id: acc_home_id.clone(),
            call_id: home_call_id.clone(),
        })
        .unwrap();

    assert!(wait_until(&mut controller, Duration::from_secs(4), |c| {
        let _ = peer1.try_recv_event();
        let _ = peer2.try_recv_event();
        c.snapshot().active_calls.is_empty() && c.snapshot().recents.len() == 2
    }));

    let trace_file = controller
        .handle_command(UiCommand::ExportCallBlackBox {
            account_id: acc_work_id,
            call_id: work_call_id,
        })
        .unwrap()
        .expect("expected saved black-box file path");
    assert!(trace_file.exists());

    let recent_id = controller.snapshot().recents[0].id.clone();
    controller
        .handle_command(UiCommand::SaveRecentToContacts {
            recent_id,
            display_name: Some("Saved Peer".to_string()),
        })
        .unwrap();
    assert_eq!(controller.snapshot().contacts.len(), 1);
    assert_eq!(controller.snapshot().contacts[0].display_name, "Saved Peer");

    let _ = peer1.shutdown();
    let _ = peer2.shutdown();
    controller.handle_command(UiCommand::Shutdown).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn asterisk_multi_account_registration_and_tls_srtp_call_if_lab_available() {
    if ("asterisk", 5060).to_socket_addrs().is_err() {
        return;
    }
    let _lab_guard = LAB_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());

    let root = temp_test_root("asterisk-lab");
    let deps = ControllerDeps {
        storage: StorageManager::single_root(&root),
        credentials: Arc::new(InMemoryCredentialStore::new()),
        logs: Arc::new(AppLogBuffer::new(512)),
        audio_hub: Arc::new(SingleFocusAudioHub::new()),
        audio_runtime: None,
        tray: Arc::new(NoopTrayBackend),
        notifications: Arc::new(NoopNotificationBackend),
        bind_ip: PhoneController::default_bind_ip(),
    };
    let mut controller = PhoneController::boot(deps).unwrap();

    // Account 1: UDP 1001@asterisk
    let acc1_id = AccountId::new("ast-1001").unwrap();
    let acc1 = AccountProfile::new(
        acc1_id.clone(),
        "Asterisk UDP",
        "1001",
        "asterisk",
        "asterisk",
    );
    controller
        .handle_command(UiCommand::UpsertAccount {
            profile: acc1,
            password: Some(RedactedSecret::new("secret1001")),
        })
        .unwrap();

    // Account 2: TLS + SDES-SRTP 1004@asterisk:5061
    let acc4_id = AccountId::new("ast-1004").unwrap();
    let mut acc4 = AccountProfile::new(
        acc4_id.clone(),
        "Asterisk TLS",
        "1004",
        "asterisk",
        "asterisk",
    );
    acc4.transport = SipTransportKind::Tls;
    acc4.registrar_port = 5061;
    acc4.srtp_policy = SrtpPolicy::SdesRequired;
    acc4.tls_accept_invalid_certs = true;
    controller
        .handle_command(UiCommand::UpsertAccount {
            profile: acc4,
            password: Some(RedactedSecret::new("secret1004")),
        })
        .unwrap();

    assert!(
        wait_until(&mut controller, Duration::from_secs(8), |c| {
            c.snapshot().online_account_count == 2
                && c.snapshot()
                    .accounts
                    .iter()
                    .all(|a| matches!(a.status, AccountRegistrationStatus::Registered { .. }))
        }),
        "expected both UDP 1001 and TLS+SRTP 1004 accounts to register with Asterisk: {:?}",
        controller.snapshot().accounts
    );

    // Place a TLS + SDES-SRTP call from 1004 to extension 601 (Echo test) for ~600ms, then hang up!
    controller
        .handle_command(UiCommand::Dial {
            account_id: Some(acc4_id.clone()),
            target: "601".to_string(),
        })
        .unwrap();

    assert!(
        wait_until(&mut controller, Duration::from_secs(6), |c| {
            c.snapshot()
                .active_calls
                .iter()
                .any(|line| line.account_id == acc4_id && line.phase == CallLinePhase::Active)
        }),
        "expected TLS+SRTP call to 601 to establish; logs:\n{}",
        controller
            .log_buffer()
            .export_text(bmphone_core::LogLevel::Info)
    );

    let active_call_id = controller.snapshot().active_calls[0].call_id.clone();
    thread::sleep(Duration::from_millis(300));
    controller
        .handle_command(UiCommand::Hangup {
            account_id: acc4_id,
            call_id: active_call_id,
        })
        .unwrap();

    assert!(
        wait_until(&mut controller, Duration::from_secs(6), |c| {
            c.snapshot().active_calls.is_empty()
                && c.snapshot()
                    .recents
                    .iter()
                    .any(|r| r.outcome == CallOutcomeRecord::Answered && r.srtp_active)
        }),
        "expected TLS+SRTP call to terminate cleanly into Recents; logs:\n{}",
        controller
            .log_buffer()
            .export_text(bmphone_core::LogLevel::Info)
    );

    // Ensure passwords never leaked into AppLogBuffer!
    let exported_logs = controller
        .log_buffer()
        .export_text(bmphone_core::LogLevel::Info);
    assert!(!exported_logs.contains("secret1001"));
    assert!(!exported_logs.contains("secret1004"));

    controller.handle_command(UiCommand::Shutdown).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn multi_pbx_freeswitch_and_kamailio_proxy_routing_and_srtp_if_lab_available() {
    if ("asterisk", 5060).to_socket_addrs().is_err()
        || ("freeswitch", 5060).to_socket_addrs().is_err()
        || ("kamailio", 5060).to_socket_addrs().is_err()
    {
        return;
    }
    let _lab_guard = LAB_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());

    let root = temp_test_root("multi-pbx-lab");
    let deps = ControllerDeps {
        storage: StorageManager::single_root(&root),
        credentials: Arc::new(InMemoryCredentialStore::new()),
        logs: Arc::new(AppLogBuffer::new(512)),
        audio_hub: Arc::new(SingleFocusAudioHub::new()),
        audio_runtime: None,
        tray: Arc::new(NoopTrayBackend),
        notifications: Arc::new(NoopNotificationBackend),
        bind_ip: PhoneController::default_bind_ip(),
    };
    let mut controller = PhoneController::boot(deps).unwrap();

    // 1. Asterisk UDP + Lab Cleartext SDES-SRTP (1001@asterisk) -> dials 601.
    let ast_id = AccountId::new("ast-udp-srtp").unwrap();
    let mut ast_acc = AccountProfile::new(
        ast_id.clone(),
        "Asterisk SRTP",
        "1001",
        "asterisk",
        "asterisk",
    );
    ast_acc.srtp_policy = SrtpPolicy::SdesRequired;
    ast_acc.allow_lab_cleartext_sdes = true;
    controller
        .handle_command(UiCommand::UpsertAccount {
            profile: ast_acc,
            password: Some(RedactedSecret::new("secret1001")),
        })
        .unwrap();

    // 2. FreeSWITCH TLS + SDES-SRTP (1004@freeswitch:5061) -> dials 701.
    let fs_id = AccountId::new("fs-tls-srtp").unwrap();
    let mut fs_acc = AccountProfile::new(
        fs_id.clone(),
        "FreeSWITCH TLS",
        "1004",
        "freeswitch",
        "freeswitch",
    );
    fs_acc.transport = SipTransportKind::Tls;
    fs_acc.registrar_port = 5061;
    fs_acc.srtp_policy = SrtpPolicy::SdesRequired;
    fs_acc.tls_accept_invalid_certs = true;
    controller
        .handle_command(UiCommand::UpsertAccount {
            profile: fs_acc,
            password: Some(RedactedSecret::new("secret1004")),
        })
        .unwrap();

    // 3. Kamailio TCP Proxy (1002@kamailio:5060) -> dials 601 (Asterisk) and 701 (FreeSWITCH).
    let kam_id = AccountId::new("kam-tcp").unwrap();
    let mut kam_acc = AccountProfile::new(
        kam_id.clone(),
        "Kamailio Proxy",
        "1002",
        "kamailio",
        "kamailio",
    );
    kam_acc.transport = SipTransportKind::Tcp;
    kam_acc.registrar_port = 5060;
    kam_acc.srtp_policy = SrtpPolicy::SdesOptional;
    controller
        .handle_command(UiCommand::UpsertAccount {
            profile: kam_acc,
            password: Some(RedactedSecret::new("secret1002")),
        })
        .unwrap();

    assert!(
        wait_until(&mut controller, Duration::from_secs(10), |c| {
            c.snapshot().online_account_count == 3
                && c.snapshot()
                    .accounts
                    .iter()
                    .all(|a| matches!(a.status, AccountRegistrationStatus::Registered { .. }))
        }),
        "expected Asterisk UDP+SRTP, FreeSWITCH TLS+SRTP, and Kamailio TCP accounts to register: {:?}\nlogs:\n{}",
        controller.snapshot().accounts,
        controller.log_buffer().export_text(LogLevel::Info)
    );

    for (acc_id, ext) in [
        (&ast_id, "601"),
        (&fs_id, "701"),
        (&fs_id, "703"),
        (&fs_id, "704"),
        (&kam_id, "601"),
        (&kam_id, "701"),
    ] {
        controller
            .handle_command(UiCommand::Dial {
                account_id: Some(acc_id.clone()),
                target: ext.to_string(),
            })
            .unwrap();

        assert!(
            wait_until(&mut controller, Duration::from_secs(6), |c| {
                c.snapshot()
                    .active_calls
                    .iter()
                    .any(|line| &line.account_id == acc_id && line.phase == CallLinePhase::Active)
            }),
            "expected call from '{}' to '{}' to establish; logs:\n{}",
            acc_id.as_str(),
            ext,
            controller.log_buffer().export_text(LogLevel::Info)
        );

        let cid = controller.snapshot().active_calls[0].call_id.clone();
        thread::sleep(Duration::from_millis(200));
        controller
            .handle_command(UiCommand::Hangup {
                account_id: acc_id.clone(),
                call_id: cid,
            })
            .unwrap();

        assert!(
            wait_until(&mut controller, Duration::from_secs(6), |c| {
                c.snapshot().active_calls.is_empty()
            }),
            "expected call from '{}' to '{}' to hang up cleanly; logs:\n{}",
            acc_id.as_str(),
            ext,
            controller.log_buffer().export_text(LogLevel::Info)
        );
    }

    assert!(
        wait_until(&mut controller, Duration::from_secs(6), |c| {
            c.snapshot()
                .recents
                .iter()
                .filter(|r| r.outcome == CallOutcomeRecord::Answered)
                .count()
                >= 6
        }),
        "expected all 6 answered calls to flush into recents after background BYE completion; got {}",
        controller
            .snapshot()
            .recents
            .iter()
            .filter(|r| r.outcome == CallOutcomeRecord::Answered)
            .count()
    );

    controller.handle_command(UiCommand::Shutdown).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn stage4_codec_priority_dtmf_attended_transfer_and_network_recovery() {
    let root = temp_test_root("stage4-telephony");
    let deps = ControllerDeps {
        storage: StorageManager::single_root(&root),
        credentials: Arc::new(InMemoryCredentialStore::new()),
        logs: Arc::new(AppLogBuffer::new(512)),
        audio_hub: Arc::new(SingleFocusAudioHub::new()),
        audio_runtime: None,
        tray: Arc::new(NoopTrayBackend),
        notifications: Arc::new(NoopNotificationBackend),
        bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
    };
    let mut controller = PhoneController::boot(deps).unwrap();

    let placeholder_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 5060);
    let (peer1, peer1_addr) = spawn_p2p_peer("peer1", placeholder_addr);

    let acc_id = AccountId::new("pro-line").unwrap();
    let mut acc = AccountProfile::new(
        acc_id.clone(),
        "Pro Line",
        "alice",
        "127.0.0.1",
        "127.0.0.1",
    );
    acc.registrar_port = peer1_addr.port();
    acc.expires_secs = 0;
    acc.preferred_codecs = vec![CodecChoice::G722, CodecChoice::Pcmu];
    acc.dtmf_mode = DtmfMode::Dual;

    controller
        .handle_command(UiCommand::UpsertAccount {
            profile: acc,
            password: None,
        })
        .unwrap();

    let acc_local_addr = controller.account_local_sip_addr(&acc_id).unwrap();
    let (peer2, _peer2_addr) = spawn_p2p_peer("peer2", acc_local_addr);

    // 1. Dial Peer 1 and confirm G.722 priority wins negotiation.
    controller
        .handle_command(UiCommand::Dial {
            account_id: Some(acc_id.clone()),
            target: format!("sip:peer1@{peer1_addr}"),
        })
        .unwrap();

    assert!(wait_until(&mut controller, Duration::from_secs(4), |c| {
        while let Some(ev) = peer1.try_recv_event() {
            if let EngineEvent::IncomingCall { call_id, .. } = ev {
                peer1
                    .send_command(EngineCommand::Answer { call_id })
                    .unwrap();
            }
        }
        c.snapshot()
            .active_calls
            .iter()
            .any(|l| l.phase == CallLinePhase::Active)
    }));

    let call1 = controller.snapshot().active_calls[0].clone();
    assert_eq!(call1.negotiated_codec.as_deref(), Some("G722"));
    let call1_id = call1.call_id;

    // 2. Send DTMF '5' (Dual mode) and verify peer1 receives DtmfDigit::D5 + history recorded.
    controller
        .handle_command(UiCommand::SendDtmf {
            account_id: acc_id.clone(),
            call_id: call1_id.clone(),
            digit: '5',
        })
        .unwrap();

    let mut peer1_got_dtmf = false;
    assert!(wait_until(&mut controller, Duration::from_secs(4), |c| {
        while let Some(ev) = peer1.try_recv_event() {
            if let EngineEvent::DtmfReceived { digit, .. } = ev {
                if digit == DtmfDigit::D5 {
                    peer1_got_dtmf = true;
                }
            }
        }
        peer1_got_dtmf
            && c.snapshot()
                .active_calls
                .iter()
                .any(|l| l.call_id == call1_id && l.dtmf_history == "5")
    }));

    // 3. Peer 2 places an inbound consultation call to Pro Line; Answer -> auto-holds Peer 1!
    peer2
        .send_command(EngineCommand::Dial {
            target_uri: SipUri::parse(&format!("sip:alice@{acc_local_addr}")).unwrap(),
        })
        .unwrap();

    assert!(wait_until(&mut controller, Duration::from_secs(4), |c| {
        let _ = peer1.try_recv_event();
        let _ = peer2.try_recv_event();
        c.snapshot()
            .active_calls
            .iter()
            .any(|l| l.call_id != call1_id && l.phase == CallLinePhase::Incoming)
    }));

    let call2_id = controller
        .snapshot()
        .active_calls
        .iter()
        .find(|l| l.call_id != call1_id)
        .unwrap()
        .call_id
        .clone();

    controller
        .handle_command(UiCommand::Answer {
            account_id: acc_id.clone(),
            call_id: call2_id.clone(),
        })
        .unwrap();

    assert!(wait_until(&mut controller, Duration::from_secs(4), |c| {
        let _ = peer1.try_recv_event();
        let _ = peer2.try_recv_event();
        let s = c.snapshot();
        let call2_active = s
            .active_calls
            .iter()
            .any(|l| l.call_id == call2_id && l.phase == CallLinePhase::Active);
        let call1_held = s
            .active_calls
            .iter()
            .any(|l| l.call_id == call1_id && l.phase.is_locally_held());
        call2_active && call1_held
    }));

    // 4. Execute Attended Transfer (call2 -> call1) and confirm Peer 2 receives REFER w/ Replaces.
    controller
        .handle_command(UiCommand::AttendedTransfer {
            account_id: acc_id,
            call_id: call2_id,
            target_call_id: call1_id,
        })
        .unwrap();

    let mut peer2_saw_replaces_refer = false;
    assert!(wait_until(&mut controller, Duration::from_secs(4), |_c| {
        let _ = peer1.try_recv_event();
        while let Some(ev) = peer2.try_recv_event() {
            if let EngineEvent::CallTransferRequested { refer_to, .. } = ev {
                if refer_to.to_ascii_lowercase().contains("replaces") {
                    peer2_saw_replaces_refer = true;
                }
            }
        }
        peer2_saw_replaces_refer
    }));

    // 5. Trigger NetworkChanged recovery cleanly with zero ERROR logs.
    controller
        .handle_command(UiCommand::ReconnectNetwork)
        .unwrap();
    controller.tick();
    assert!(
        controller
            .log_buffer()
            .export_text(LogLevel::Error)
            .is_empty(),
        "unexpected ERROR logs during Stage 4 test:\n{}",
        controller.log_buffer().export_text(LogLevel::Error)
    );

    let _ = peer1.shutdown();
    let _ = peer2.shutdown();
    controller.handle_command(UiCommand::Shutdown).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[derive(Default)]
struct RecordingNotificationBackend {
    voicemails: Mutex<Vec<(String, String, u32, u32)>>,
}

impl NotificationBackend for RecordingNotificationBackend {
    fn show_incoming_call(&self, _call: &IncomingCallNotification) {}
    fn dismiss_incoming_call(&self, _account_id: &str, _call_id: &str) {}
    fn notify_missed_call(&self, _caller_display: &str, _account_label: &str) {}
    fn notify_voicemail(
        &self,
        account_id: &str,
        account_label: &str,
        new_count: u32,
        urgent_count: u32,
    ) {
        self.voicemails.lock().unwrap().push((
            account_id.to_string(),
            account_label.to_string(),
            new_count,
            urgent_count,
        ));
    }
    fn poll_action(&self) -> Option<NotificationAction> {
        None
    }
}

#[derive(Default)]
struct RecordingTrayBackend {
    states: Mutex<Vec<TrayState>>,
}

impl TrayBackend for RecordingTrayBackend {
    fn is_available(&self) -> bool {
        true
    }
    fn update_state(&self, state: &TrayState) {
        self.states.lock().unwrap().push(state.clone());
    }
    fn poll_action(&self) -> Option<TrayAction> {
        None
    }
}

fn spawn_tone_asterisk_caller(
    username: &str,
    password: &str,
    asterisk_addr: SocketAddr,
) -> SipEngine {
    let bind_ip = PhoneController::default_bind_ip();
    let mut ua = UaConfig::new(
        username,
        password,
        "asterisk",
        SipUri::new("asterisk").with_port(asterisk_addr.port()),
        bind_ip.to_string(),
        0,
    );
    ua.expires_secs = 60;
    ua.supported_codecs = vec![
        RtpCodec::pcmu(),
        RtpCodec::pcma(),
        RtpCodec::telephone_event(101),
    ];
    let mut samples = Vec::with_capacity(8_000);
    for idx in 0..8_000 {
        let t = (idx as f32) / 8_000.0;
        let sample = ((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 12_000.0) as i16;
        samples.push(sample);
    }
    let (port, _) = WavAudioPort::new(WavPcm16::new(8_000, samples), true);
    let cfg = EngineConfig::new(ua, asterisk_addr, bind_ip, 0);
    let eng = SipEngine::spawn(cfg, Box::new(port)).unwrap();
    eng.send_command(EngineCommand::Register).unwrap();
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut registered = false;
    while Instant::now() < deadline {
        while let Some(ev) = eng.try_recv_event() {
            if matches!(
                ev,
                EngineEvent::RegistrationChanged(
                    bmsip_core::dialog::RegistrationState::Registered { .. }
                )
            ) {
                registered = true;
            }
        }
        if registered {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(registered, "helper caller {username} failed to register");
    eng
}

fn leave_voicemail_via_helper(caller: &SipEngine, target_ext: &str, asterisk_addr: SocketAddr) {
    let target_uri = SipUri::new(asterisk_addr.ip().to_string())
        .with_user(target_ext)
        .with_port(asterisk_addr.port());
    caller
        .send_command(EngineCommand::Dial { target_uri })
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(8);
    let mut established_id: Option<String> = None;
    while Instant::now() < deadline {
        while let Some(ev) = caller.try_recv_event() {
            if let EngineEvent::CallEstablished { call_id, .. } = ev {
                established_id = Some(call_id);
            }
        }
        if established_id.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let call_id = established_id.unwrap_or_else(|| {
        panic!("expected voicemail deposit call to {target_ext} to establish");
    });

    // Wait past Asterisk prompt/beep + minsecs=1 while streaming 440 Hz PCM tone.
    thread::sleep(Duration::from_millis(2_500));
    caller
        .send_command(EngineCommand::Hangup {
            call_id: call_id.clone(),
        })
        .unwrap();

    let end_dl = Instant::now() + Duration::from_secs(5);
    let mut terminated = false;
    while Instant::now() < end_dl {
        while let Some(ev) = caller.try_recv_event() {
            if matches!(ev, EngineEvent::CallTerminated { call_id: cid, .. } if cid == call_id) {
                terminated = true;
            }
        }
        if terminated {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(terminated, "deposit call to {target_ext} did not terminate");
}

#[test]
fn asterisk_voicemail_unsolicited_and_solicited_mwi_and_retrieval_if_lab_available() {
    let Ok(mut addrs) = ("asterisk", 5060).to_socket_addrs() else {
        return;
    };
    let Some(asterisk_addr) = addrs.next() else {
        return;
    };
    let _lab_guard = LAB_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());

    let root = temp_test_root("asterisk-voicemail");
    let notifs = Arc::new(RecordingNotificationBackend::default());
    let tray = Arc::new(RecordingTrayBackend::default());
    let deps = ControllerDeps {
        storage: StorageManager::single_root(&root),
        credentials: Arc::new(InMemoryCredentialStore::new()),
        logs: Arc::new(AppLogBuffer::new(512)),
        audio_hub: Arc::new(SingleFocusAudioHub::new()),
        audio_runtime: None,
        tray: Arc::clone(&tray) as Arc<dyn TrayBackend>,
        notifications: Arc::clone(&notifs) as Arc<dyn NotificationBackend>,
        bind_ip: PhoneController::default_bind_ip(),
    };
    let mut controller = PhoneController::boot(deps).unwrap();

    // 1001: Unsolicited MWI in Asterisk (`mailboxes` on endpoint) with `VoicemailMwiPolicy::Auto`.
    let acc1_id = AccountId::new("ast-1001").unwrap();
    let acc1 = AccountProfile::new(
        acc1_id.clone(),
        "Asterisk 1001",
        "1001",
        "asterisk",
        "asterisk",
    );
    controller
        .handle_command(UiCommand::UpsertAccount {
            profile: acc1,
            password: Some(RedactedSecret::new("secret1001")),
        })
        .unwrap();

    // 1002: Solicited MWI in Asterisk (`mailboxes` on aor) with `VoicemailMwiPolicy::Auto`.
    let acc2_id = AccountId::new("ast-1002").unwrap();
    let acc2 = AccountProfile::new(
        acc2_id.clone(),
        "Asterisk 1002",
        "1002",
        "asterisk",
        "asterisk",
    );
    controller
        .handle_command(UiCommand::UpsertAccount {
            profile: acc2,
            password: Some(RedactedSecret::new("secret1002")),
        })
        .unwrap();

    assert!(
        wait_until(&mut controller, Duration::from_secs(10), |c| {
            let s = c.snapshot();
            s.online_account_count == 2
                && s.accounts
                    .iter()
                    .all(|a| matches!(a.status, AccountRegistrationStatus::Registered { .. }))
        }),
        "expected 1001 and 1002 to register cleanly; logs:\n{}",
        controller.log_buffer().export_text(LogLevel::Info)
    );

    // Wait briefly so both Unsolicited (1001) and Auto Solicited SUBSCRIBE (1002, after 1.5s) settle.
    wait_until(&mut controller, Duration::from_secs(4), |c| {
        c.snapshot()
            .accounts
            .iter()
            .all(|a| a.voicemail.message_account.is_some())
    });

    // Clear any pre-existing messages from prior aborted runs on 1001 & 1002 before counting fresh deposits,
    // or assert strictly relative/exact after cleanup: let's drain up to 1 message if already waiting.
    for (acc_id, pin) in [(&acc1_id, "1001"), (&acc2_id, "1002")] {
        while controller
            .snapshot()
            .accounts
            .iter()
            .find(|a| &a.profile.id == acc_id)
            .is_some_and(|a| a.voicemail.unread_count() > 0)
        {
            controller
                .handle_command(UiCommand::DialVoicemail {
                    account_id: Some(acc_id.clone()),
                })
                .unwrap();
            assert!(wait_until(&mut controller, Duration::from_secs(6), |c| {
                c.snapshot()
                    .active_calls
                    .iter()
                    .any(|l| &l.account_id == acc_id && l.phase == CallLinePhase::Active)
            }));
            let cid = controller.snapshot().active_calls[0].call_id.clone();
            thread::sleep(Duration::from_millis(800));
            for digit in pin.chars().chain(std::iter::once('#')) {
                controller
                    .handle_command(UiCommand::SendDtmf {
                        account_id: acc_id.clone(),
                        call_id: cid.clone(),
                        digit,
                    })
                    .unwrap();
                thread::sleep(Duration::from_millis(160));
            }
            thread::sleep(Duration::from_millis(1_800));
            controller
                .handle_command(UiCommand::SendDtmf {
                    account_id: acc_id.clone(),
                    call_id: cid.clone(),
                    digit: '1',
                })
                .unwrap();
            thread::sleep(Duration::from_millis(900));
            controller
                .handle_command(UiCommand::SendDtmf {
                    account_id: acc_id.clone(),
                    call_id: cid.clone(),
                    digit: '7',
                })
                .unwrap();
            thread::sleep(Duration::from_millis(500));
            controller
                .handle_command(UiCommand::Hangup {
                    account_id: acc_id.clone(),
                    call_id: cid,
                })
                .unwrap();
            assert!(wait_until(&mut controller, Duration::from_secs(6), |c| {
                c.snapshot().active_calls.is_empty()
            }));
            wait_until(&mut controller, Duration::from_secs(3), |c| {
                c.snapshot()
                    .accounts
                    .iter()
                    .find(|a| &a.profile.id == acc_id)
                    .is_some_and(|a| !a.voicemail.messages_waiting)
            });
        }
    }

    notifs.voicemails.lock().unwrap().clear();

    // Caller 1003 leaves one real voice tone message in *1001 and *1002.
    let caller = spawn_tone_asterisk_caller("1003", "secret1003", asterisk_addr);
    leave_voicemail_via_helper(&caller, "*1001", asterisk_addr);
    leave_voicemail_via_helper(&caller, "*1002", asterisk_addr);
    let _ = caller.shutdown();

    // Both accounts (1001 Unsolicited + 1002 Solicited) must receive RFC 3842 MWI NOTIFY!
    assert!(
        wait_until(&mut controller, Duration::from_secs(10), |c| {
            let s = c.snapshot();
            let a1 = s.accounts.iter().find(|a| a.profile.id == acc1_id).unwrap();
            let a2 = s.accounts.iter().find(|a| a.profile.id == acc2_id).unwrap();
            a1.voicemail.messages_waiting
                && a1.voicemail.new_messages >= 1
                && a2.voicemail.messages_waiting
                && a2.voicemail.new_messages >= 1
                && s.total_unread_voicemails >= 2
        }),
        "expected both Unsolicited (1001) and Solicited (1002) MWI NOTIFYs; accounts={:?}\nlogs:\n{}",
        controller.snapshot().accounts,
        controller.log_buffer().export_text(LogLevel::Info)
    );

    let snap_after_deposit = controller.snapshot();
    for acc in &snap_after_deposit.accounts {
        assert!(
            acc.voicemail
                .effective_target
                .as_deref()
                .is_some_and(|t| t.contains("*97")),
            "expected effective_target with *97 for {}, got {:?}",
            acc.profile.id.0,
            acc.voicemail.effective_target
        );
    }
    assert!(
        tray.states
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.unread_voicemails >= 2),
        "expected tray backend to observe unread_voicemails >= 2"
    );
    {
        let recorded = notifs.voicemails.lock().unwrap();
        assert!(
            recorded
                .iter()
                .any(|(id, _, n, _)| id == "ast-1001" && *n >= 1),
            "expected desktop notification for 1001, got {recorded:?}"
        );
        assert!(
            recorded
                .iter()
                .any(|(id, _, n, _)| id == "ast-1002" && *n >= 1),
            "expected desktop notification for 1002, got {recorded:?}"
        );
    }

    // Dial Voicemail on 1001 and 1002 via UiCommand::DialVoicemail, send PIN + 1 (listen) + 7 (delete),
    // and verify Asterisk resets `Messages-Waiting: no` / `new_messages == 0`.
    for (acc_id, pin) in [(&acc1_id, "1001"), (&acc2_id, "1002")] {
        controller
            .handle_command(UiCommand::DialVoicemail {
                account_id: Some(acc_id.clone()),
            })
            .unwrap();

        assert!(
            wait_until(&mut controller, Duration::from_secs(6), |c| {
                c.snapshot()
                    .active_calls
                    .iter()
                    .any(|l| &l.account_id == acc_id && l.phase == CallLinePhase::Active)
            }),
            "DialVoicemail call for {} did not become Active; logs:\n{}",
            acc_id.0,
            controller.log_buffer().export_text(LogLevel::Info)
        );

        let vm_call = controller
            .snapshot()
            .active_calls
            .into_iter()
            .find(|l| &l.account_id == acc_id)
            .unwrap();
        assert!(vm_call.is_voicemail_call);
        assert_eq!(vm_call.peer_display.as_deref(), Some("Voicemail"));

        thread::sleep(Duration::from_millis(800));
        for digit in pin.chars().chain(std::iter::once('#')) {
            controller
                .handle_command(UiCommand::SendDtmf {
                    account_id: acc_id.clone(),
                    call_id: vm_call.call_id.clone(),
                    digit,
                })
                .unwrap();
            thread::sleep(Duration::from_millis(160));
        }
        thread::sleep(Duration::from_millis(1_800));
        controller
            .handle_command(UiCommand::SendDtmf {
                account_id: acc_id.clone(),
                call_id: vm_call.call_id.clone(),
                digit: '1',
            })
            .unwrap();
        thread::sleep(Duration::from_millis(900));
        controller
            .handle_command(UiCommand::SendDtmf {
                account_id: acc_id.clone(),
                call_id: vm_call.call_id.clone(),
                digit: '7',
            })
            .unwrap();
        thread::sleep(Duration::from_millis(500));
        controller
            .handle_command(UiCommand::Hangup {
                account_id: acc_id.clone(),
                call_id: vm_call.call_id,
            })
            .unwrap();

        assert!(wait_until(&mut controller, Duration::from_secs(6), |c| {
            c.snapshot().active_calls.is_empty()
        }));

        assert!(
            wait_until(&mut controller, Duration::from_secs(8), |c| {
                c.snapshot()
                    .accounts
                    .iter()
                    .find(|a| &a.profile.id == acc_id)
                    .is_some_and(|a| !a.voicemail.messages_waiting && a.voicemail.new_messages == 0)
            }),
            "expected MWI counter for {} to reset to 0 after VoiceMailMain delete; accounts={:?}\nlogs:\n{}",
            acc_id.0,
            controller.snapshot().accounts,
            controller.log_buffer().export_text(LogLevel::Info)
        );
    }

    assert_eq!(controller.snapshot().total_unread_voicemails, 0);
    controller.handle_command(UiCommand::Shutdown).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

fn boot_lab_controller(tag: &str) -> (PhoneController, PathBuf) {
    let root = temp_test_root(tag);
    let deps = ControllerDeps {
        storage: StorageManager::single_root(&root),
        credentials: Arc::new(InMemoryCredentialStore::new()),
        logs: Arc::new(AppLogBuffer::new(1024)),
        audio_hub: Arc::new(SingleFocusAudioHub::new()),
        audio_runtime: None,
        tray: Arc::new(NoopTrayBackend),
        notifications: Arc::new(NoopNotificationBackend),
        bind_ip: PhoneController::default_bind_ip(),
    };
    let controller = PhoneController::boot(deps).expect("boot lab controller");
    (controller, root)
}

fn wait_until_all<F>(
    controllers: &mut [&mut PhoneController],
    timeout: Duration,
    mut pred: F,
) -> bool
where
    F: FnMut(&[&mut PhoneController]) -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        for ctrl in controllers.iter_mut() {
            ctrl.tick();
        }
        if pred(controllers) {
            return true;
        }
        thread::sleep(Duration::from_millis(15));
    }
    false
}

fn upsert_lab_account(
    ctrl: &mut PhoneController,
    id: &str,
    label: &str,
    ext: &str,
    host: &str,
    transport: SipTransportKind,
) -> AccountId {
    let acc_id = AccountId::new(id).expect("account id");
    let mut profile = AccountProfile::new(acc_id.clone(), label, ext, host, host);
    profile.transport = transport;
    profile.registrar_port = 5060;
    profile.srtp_policy = SrtpPolicy::Disabled;
    ctrl.handle_command(UiCommand::UpsertAccount {
        profile,
        password: Some(RedactedSecret::new(format!("secret{ext}"))),
    })
    .expect("upsert lab account");
    acc_id
}

fn upsert_blf_contact(
    ctrl: &mut PhoneController,
    id: &str,
    name: &str,
    target: &str,
    account_id: &AccountId,
) -> ContactId {
    let contact_id = ContactId::new(id).expect("contact id");
    let contact = ContactEntry {
        id: contact_id.clone(),
        display_name: name.to_string(),
        target: target.to_string(),
        group: None,
        preferred_account: Some(account_id.clone()),
        notes: None,
        blf_enabled: true,
        created_at_epoch_ms: 1_700_000_000_000,
    };
    ctrl.handle_command(UiCommand::UpsertContact { contact })
        .expect("upsert blf contact");
    contact_id
}

fn blf_status(ctrl: &PhoneController, contact_id: &ContactId) -> Option<ContactBlfStatus> {
    ctrl.snapshot()
        .contact_blf
        .get(contact_id)
        .map(|s| s.status)
}

#[test]
fn live_all_three_pbx_blf_dialog_presence_and_pickup() {
    if ("asterisk", 5060).to_socket_addrs().is_err()
        || ("freeswitch", 5060).to_socket_addrs().is_err()
        || ("kamailio", 5060).to_socket_addrs().is_err()
    {
        return;
    }
    let _lab_guard = LAB_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());

    let (mut watcher, root_watch) = boot_lab_controller("blf-watch");
    let (mut callee, root_callee) = boot_lab_controller("blf-callee");
    let (mut caller, root_caller) = boot_lab_controller("blf-caller");

    // Watcher accounts (`1001`) across all three PBXs.
    let w_ast = upsert_lab_account(
        &mut watcher,
        "w-ast",
        "Ast Watch",
        "1001",
        "asterisk",
        SipTransportKind::Udp,
    );
    let w_fs = upsert_lab_account(
        &mut watcher,
        "w-fs",
        "FS Watch",
        "1001",
        "freeswitch",
        SipTransportKind::Udp,
    );
    let w_kam = upsert_lab_account(
        &mut watcher,
        "w-kam",
        "Kam Watch",
        "1001",
        "kamailio",
        SipTransportKind::Udp,
    );

    // Callee (`1002`) and Caller (`1003`) across all three PBXs.
    let e_ast = upsert_lab_account(
        &mut callee,
        "e-ast",
        "Ast Callee",
        "1002",
        "asterisk",
        SipTransportKind::Udp,
    );
    let e_fs = upsert_lab_account(
        &mut callee,
        "e-fs",
        "FS Callee",
        "1002",
        "freeswitch",
        SipTransportKind::Udp,
    );
    let e_kam = upsert_lab_account(
        &mut callee,
        "e-kam",
        "Kam Callee",
        "1002",
        "kamailio",
        SipTransportKind::Udp,
    );

    let c_ast = upsert_lab_account(
        &mut caller,
        "c-ast",
        "Ast Caller",
        "1003",
        "asterisk",
        SipTransportKind::Udp,
    );
    let c_fs = upsert_lab_account(
        &mut caller,
        "c-fs",
        "FS Caller",
        "1003",
        "freeswitch",
        SipTransportKind::Udp,
    );
    let c_kam = upsert_lab_account(
        &mut caller,
        "c-kam",
        "Kam Caller",
        "1003",
        "kamailio",
        SipTransportKind::Udp,
    );

    let cid_ast_1004 = upsert_blf_contact(&mut watcher, "ast-1004", "Ast Unreg", "1004", &w_ast);
    let cid_ast_1002 = upsert_blf_contact(&mut watcher, "ast-1002", "Ast 1002", "1002", &w_ast);
    let cid_ast_610 = upsert_blf_contact(&mut watcher, "ast-610", "Ast BLF Sim", "610", &w_ast);
    let cid_ast_9999 = upsert_blf_contact(&mut watcher, "ast-9999", "Ast Missing", "9999", &w_ast);
    let cid_fs_1002 = upsert_blf_contact(&mut watcher, "fs-1002", "FS 1002", "1002", &w_fs);
    let cid_fs_710 = upsert_blf_contact(&mut watcher, "fs-710", "FS BLF Sim", "710", &w_fs);
    let cid_kam_1002 = upsert_blf_contact(&mut watcher, "kam-1002", "Kam 1002", "1002", &w_kam);

    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(12),
            |ctrls| {
                ctrls.iter().all(|c| {
                    c.snapshot().online_account_count == 3
                        && c.snapshot().accounts.iter().all(|a| {
                            matches!(a.status, AccountRegistrationStatus::Registered { .. })
                        })
                }) && blf_status(ctrls[0], &cid_ast_1004) == Some(ContactBlfStatus::Offline)
                    && blf_status(ctrls[0], &cid_ast_1002) == Some(ContactBlfStatus::Idle)
                    && blf_status(ctrls[0], &cid_ast_610) == Some(ContactBlfStatus::Idle)
                    && blf_status(ctrls[0], &cid_ast_9999) == Some(ContactBlfStatus::Unavailable)
                    && blf_status(ctrls[0], &cid_fs_1002) == Some(ContactBlfStatus::Idle)
                    && matches!(
                        blf_status(ctrls[0], &cid_fs_710),
                        Some(ContactBlfStatus::Offline | ContactBlfStatus::Idle)
                    )
                    && blf_status(ctrls[0], &cid_kam_1002) == Some(ContactBlfStatus::Idle)
            }
        ),
        "expected all 9 lab accounts registered and initial BLF/PIDF states:\nwatch={:?}\nlogs:\n{}",
        watcher.snapshot().contact_blf,
        watcher.log_buffer().export_text(LogLevel::Info)
    );

    // -------------------------------------------------------------------------
    // 1. Asterisk P2P BLF (1003 -> 1002): Idle -> Ringing -> Pickup (**1002) -> Active,
    //    plus answered call Busy -> Hangup -> Idle.
    // -------------------------------------------------------------------------
    caller
        .handle_command(UiCommand::Dial {
            account_id: Some(c_ast.clone()),
            target: "1002".to_string(),
        })
        .expect("ast caller dial 1002");

    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(8),
            |ctrls| {
                blf_status(ctrls[0], &cid_ast_1002) == Some(ContactBlfStatus::Ringing)
                    && ctrls[1]
                        .snapshot()
                        .active_calls
                        .iter()
                        .any(|l| l.account_id == e_ast && l.phase == CallLinePhase::Incoming)
            }
        ),
        "expected Asterisk BLF 1002 Ringing, got {:?}\nlogs:\n{}",
        watcher.snapshot().contact_blf.get(&cid_ast_1002),
        watcher.log_buffer().export_text(LogLevel::Info)
    );

    watcher
        .handle_command(UiCommand::PickupBlfContact {
            contact_id: cid_ast_1002.clone(),
        })
        .expect("ast pickup 1002");

    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(8),
            |ctrls| {
                ctrls[0]
                    .snapshot()
                    .active_calls
                    .iter()
                    .any(|l| l.account_id == w_ast && l.phase == CallLinePhase::Active)
                    && ctrls[2]
                        .snapshot()
                        .active_calls
                        .iter()
                        .any(|l| l.account_id == c_ast && l.phase == CallLinePhase::Active)
            }
        ),
        "expected Asterisk **1002 pickup to connect watcher and caller; watch={:?} caller={:?}",
        watcher.snapshot().active_calls,
        caller.snapshot().active_calls
    );

    let ast_pick_call = watcher.snapshot().active_calls[0].call_id.clone();
    watcher
        .handle_command(UiCommand::Hangup {
            account_id: w_ast.clone(),
            call_id: ast_pick_call,
        })
        .expect("hangup ast pickup");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(6),
            |ctrls| {
                ctrls[0].snapshot().active_calls.is_empty()
                    && ctrls[1].snapshot().active_calls.is_empty()
                    && ctrls[2].snapshot().active_calls.is_empty()
                    && blf_status(ctrls[0], &cid_ast_1002) == Some(ContactBlfStatus::Idle)
            }
        ),
        "expected Asterisk hangup & Idle for 1002; watch={:?} callee={:?} caller={:?} blf={:?}",
        watcher.snapshot().active_calls,
        callee.snapshot().active_calls,
        caller.snapshot().active_calls,
        watcher.snapshot().contact_blf.get(&cid_ast_1002)
    );
    assert_eq!(
        callee.snapshot().unread_missed_calls,
        0,
        "Asterisk pickup CANCEL (RFC 3326) must not mark callee as Missed"
    );
    assert_eq!(
        callee.snapshot().recents.first().map(|r| &r.outcome),
        Some(&CallOutcomeRecord::AnsweredElsewhere),
        "expected Asterisk pickup CANCEL to record AnsweredElsewhere on callee"
    );

    // Asterisk Busy check (`1003` -> `1002`, `1002` answers).
    caller
        .handle_command(UiCommand::Dial {
            account_id: Some(c_ast.clone()),
            target: "1002".to_string(),
        })
        .expect("ast busy dial");
    assert!(wait_until_all(
        &mut [&mut watcher, &mut callee, &mut caller],
        Duration::from_secs(6),
        |ctrls| {
            ctrls[1]
                .snapshot()
                .active_calls
                .iter()
                .any(|l| l.account_id == e_ast && l.phase == CallLinePhase::Incoming)
        }
    ));
    let e_ast_cid = callee
        .snapshot()
        .active_calls
        .iter()
        .find(|l| l.account_id == e_ast)
        .unwrap()
        .call_id
        .clone();
    callee
        .handle_command(UiCommand::Answer {
            account_id: e_ast.clone(),
            call_id: e_ast_cid.clone(),
        })
        .expect("ast callee answer");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(6),
            |ctrls| blf_status(ctrls[0], &cid_ast_1002) == Some(ContactBlfStatus::Busy)
        ),
        "expected Asterisk BLF 1002 Busy after Answer, got {:?}",
        watcher.snapshot().contact_blf.get(&cid_ast_1002)
    );
    callee
        .handle_command(UiCommand::Hangup {
            account_id: e_ast.clone(),
            call_id: e_ast_cid,
        })
        .expect("hangup ast busy");
    assert!(wait_until_all(
        &mut [&mut watcher, &mut callee, &mut caller],
        Duration::from_secs(6),
        |ctrls| {
            ctrls[1].snapshot().active_calls.is_empty()
                && ctrls[2].snapshot().active_calls.is_empty()
                && blf_status(ctrls[0], &cid_ast_1002) == Some(ContactBlfStatus::Idle)
        }
    ));

    // Verify graceful Digest de-REGISTER on account disable immediately transitions peer BLF to Offline.
    callee
        .handle_command(UiCommand::SetAccountEnabled {
            account_id: e_ast.clone(),
            enabled: false,
        })
        .expect("disable ast callee");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(6),
            |ctrls| blf_status(ctrls[0], &cid_ast_1002) == Some(ContactBlfStatus::Offline)
        ),
        "expected disabling Asterisk 1002 to immediately transition BLF to Offline, got {:?}",
        watcher.snapshot().contact_blf.get(&cid_ast_1002)
    );
    callee
        .handle_command(UiCommand::SetAccountEnabled {
            account_id: e_ast.clone(),
            enabled: true,
        })
        .expect("re-enable ast callee");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(8),
            |ctrls| blf_status(ctrls[0], &cid_ast_1002) == Some(ContactBlfStatus::Idle)
        ),
        "expected re-enabling Asterisk 1002 to return BLF to Idle, got {:?}",
        watcher.snapshot().contact_blf.get(&cid_ast_1002)
    );

    // -------------------------------------------------------------------------
    // 2. Asterisk Solo BLF Simulator (*610 -> 610 Ringing -> Pickup **610 -> Busy -> Hangup -> Idle).
    // -------------------------------------------------------------------------
    watcher
        .handle_command(UiCommand::Dial {
            account_id: Some(w_ast.clone()),
            target: "*610".to_string(),
        })
        .expect("trigger *610");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(8),
            |ctrls| blf_status(ctrls[0], &cid_ast_610) == Some(ContactBlfStatus::Ringing)
                && ctrls[0].snapshot().active_calls.is_empty()
        ),
        "expected Asterisk BLF 610 Ringing after *610, got {:?}",
        watcher.snapshot().contact_blf.get(&cid_ast_610)
    );
    watcher
        .handle_command(UiCommand::PickupBlfContact {
            contact_id: cid_ast_610.clone(),
        })
        .expect("pickup **610");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(8),
            |ctrls| {
                ctrls[0]
                    .snapshot()
                    .active_calls
                    .iter()
                    .any(|l| l.account_id == w_ast && l.phase == CallLinePhase::Active)
                    && blf_status(ctrls[0], &cid_ast_610) == Some(ContactBlfStatus::Busy)
            }
        ),
        "expected Asterisk **610 active & BLF Busy; calls={:?} blf={:?}",
        watcher.snapshot().active_calls,
        watcher.snapshot().contact_blf.get(&cid_ast_610)
    );
    let sim610_cid = watcher.snapshot().active_calls[0].call_id.clone();
    watcher
        .handle_command(UiCommand::Hangup {
            account_id: w_ast.clone(),
            call_id: sim610_cid,
        })
        .expect("hangup **610");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(6),
            |ctrls| {
                ctrls[0].snapshot().active_calls.is_empty()
                    && blf_status(ctrls[0], &cid_ast_610) == Some(ContactBlfStatus::Idle)
            }
        ),
        "expected Asterisk BLF 610 to return to Idle, got {:?}",
        watcher.snapshot().contact_blf.get(&cid_ast_610)
    );

    // -------------------------------------------------------------------------
    // 3. FreeSWITCH P2P BLF (1003 -> 1002): Idle -> Ringing -> Pickup (**1002) -> Active,
    //    plus answered call Busy -> Hangup -> Idle.
    // -------------------------------------------------------------------------
    caller
        .handle_command(UiCommand::Dial {
            account_id: Some(c_fs.clone()),
            target: "1002".to_string(),
        })
        .expect("fs caller dial 1002");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(8),
            |ctrls| {
                blf_status(ctrls[0], &cid_fs_1002) == Some(ContactBlfStatus::Ringing)
                    && ctrls[1]
                        .snapshot()
                        .active_calls
                        .iter()
                        .any(|l| l.account_id == e_fs && l.phase == CallLinePhase::Incoming)
            }
        ),
        "expected FreeSWITCH BLF 1002 Ringing, got {:?}\nlogs:\n{}",
        watcher.snapshot().contact_blf.get(&cid_fs_1002),
        watcher.log_buffer().export_text(LogLevel::Info)
    );
    watcher
        .handle_command(UiCommand::PickupBlfContact {
            contact_id: cid_fs_1002.clone(),
        })
        .expect("fs pickup 1002");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(8),
            |ctrls| {
                ctrls[0]
                    .snapshot()
                    .active_calls
                    .iter()
                    .any(|l| l.account_id == w_fs && l.phase == CallLinePhase::Active)
                    && ctrls[2]
                        .snapshot()
                        .active_calls
                        .iter()
                        .any(|l| l.account_id == c_fs && l.phase == CallLinePhase::Active)
            }
        ),
        "expected FreeSWITCH **1002 pickup to connect; watch={:?} caller={:?}",
        watcher.snapshot().active_calls,
        caller.snapshot().active_calls
    );
    let fs_pick_call = watcher.snapshot().active_calls[0].call_id.clone();
    // Allow SIP ACK / bridge state on FreeSWITCH to settle cleanly before hanging up the picked-up leg.
    let settle_until = Instant::now() + Duration::from_millis(120);
    while Instant::now() < settle_until {
        watcher.tick();
        callee.tick();
        caller.tick();
        thread::sleep(Duration::from_millis(15));
    }
    watcher
        .handle_command(UiCommand::Hangup {
            account_id: w_fs.clone(),
            call_id: fs_pick_call,
        })
        .expect("hangup fs pickup");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(6),
            |ctrls| {
                ctrls[0].snapshot().active_calls.is_empty()
                    && ctrls[1].snapshot().active_calls.is_empty()
                    && ctrls[2].snapshot().active_calls.is_empty()
                    && blf_status(ctrls[0], &cid_fs_1002) == Some(ContactBlfStatus::Idle)
            }
        ),
        "expected FreeSWITCH hangup & Idle for 1002; watch={:?} callee={:?} caller={:?} blf={:?}\nlogs:\n{}",
        watcher.snapshot().active_calls,
        callee.snapshot().active_calls,
        caller.snapshot().active_calls,
        watcher.snapshot().contact_blf.get(&cid_fs_1002),
        watcher.log_buffer().export_text(LogLevel::Info)
    );
    assert_eq!(
        callee.snapshot().unread_missed_calls,
        0,
        "FreeSWITCH pickup CANCEL (RFC 3326) must not mark callee as Missed"
    );
    assert_eq!(
        callee.snapshot().recents.first().map(|r| &r.outcome),
        Some(&CallOutcomeRecord::AnsweredElsewhere),
        "expected FreeSWITCH pickup CANCEL to record AnsweredElsewhere on callee"
    );

    // FreeSWITCH Busy check (`1003` -> `1002`, `1002` answers).
    caller
        .handle_command(UiCommand::Dial {
            account_id: Some(c_fs.clone()),
            target: "1002".to_string(),
        })
        .expect("fs busy dial");
    assert!(wait_until_all(
        &mut [&mut watcher, &mut callee, &mut caller],
        Duration::from_secs(6),
        |ctrls| {
            ctrls[1]
                .snapshot()
                .active_calls
                .iter()
                .any(|l| l.account_id == e_fs && l.phase == CallLinePhase::Incoming)
        }
    ));
    let e_fs_cid = callee
        .snapshot()
        .active_calls
        .iter()
        .find(|l| l.account_id == e_fs)
        .unwrap()
        .call_id
        .clone();
    callee
        .handle_command(UiCommand::Answer {
            account_id: e_fs.clone(),
            call_id: e_fs_cid.clone(),
        })
        .expect("fs callee answer");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(6),
            |ctrls| blf_status(ctrls[0], &cid_fs_1002) == Some(ContactBlfStatus::Busy)
        ),
        "expected FreeSWITCH BLF 1002 Busy after Answer, got {:?}",
        watcher.snapshot().contact_blf.get(&cid_fs_1002)
    );
    callee
        .handle_command(UiCommand::Hangup {
            account_id: e_fs.clone(),
            call_id: e_fs_cid,
        })
        .expect("hangup fs busy");
    assert!(wait_until_all(
        &mut [&mut watcher, &mut callee, &mut caller],
        Duration::from_secs(6),
        |ctrls| {
            ctrls[1].snapshot().active_calls.is_empty()
                && ctrls[2].snapshot().active_calls.is_empty()
                && blf_status(ctrls[0], &cid_fs_1002) == Some(ContactBlfStatus::Idle)
        }
    ));

    // -------------------------------------------------------------------------
    // 4. FreeSWITCH Solo BLF Simulator (*710 -> 710 Ringing -> Pickup **710 -> Busy -> Hangup -> Idle).
    // -------------------------------------------------------------------------
    watcher
        .handle_command(UiCommand::Dial {
            account_id: Some(w_fs.clone()),
            target: "*710".to_string(),
        })
        .expect("trigger *710");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(8),
            |ctrls| blf_status(ctrls[0], &cid_fs_710) == Some(ContactBlfStatus::Ringing)
                && ctrls[0].snapshot().active_calls.is_empty()
        ),
        "expected FreeSWITCH BLF 710 Ringing after *710, got {:?}\nlogs:\n{}",
        watcher.snapshot().contact_blf.get(&cid_fs_710),
        watcher.log_buffer().export_text(LogLevel::Info)
    );
    watcher
        .handle_command(UiCommand::PickupBlfContact {
            contact_id: cid_fs_710.clone(),
        })
        .expect("pickup **710");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(8),
            |ctrls| {
                ctrls[0]
                    .snapshot()
                    .active_calls
                    .iter()
                    .any(|l| l.account_id == w_fs && l.phase == CallLinePhase::Active)
                    && blf_status(ctrls[0], &cid_fs_710) == Some(ContactBlfStatus::Busy)
            }
        ),
        "expected FreeSWITCH **710 active & BLF Busy; calls={:?} blf={:?}",
        watcher.snapshot().active_calls,
        watcher.snapshot().contact_blf.get(&cid_fs_710)
    );
    let sim710_cid = watcher.snapshot().active_calls[0].call_id.clone();
    watcher
        .handle_command(UiCommand::Hangup {
            account_id: w_fs.clone(),
            call_id: sim710_cid,
        })
        .expect("hangup **710");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(6),
            |ctrls| {
                ctrls[0].snapshot().active_calls.is_empty()
                    && blf_status(ctrls[0], &cid_fs_710) == Some(ContactBlfStatus::Idle)
            }
        ),
        "expected FreeSWITCH BLF 710 to return to Idle (mod_sofia Available), got {:?}",
        watcher.snapshot().contact_blf.get(&cid_fs_710)
    );

    // -------------------------------------------------------------------------
    // 5. Kamailio P2P BLF (1003 -> 1002): Idle -> Ringing -> Answer -> Busy -> Hangup -> Idle.
    // -------------------------------------------------------------------------
    caller
        .handle_command(UiCommand::Dial {
            account_id: Some(c_kam.clone()),
            target: "1002".to_string(),
        })
        .expect("kam caller dial 1002");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(8),
            |ctrls| {
                blf_status(ctrls[0], &cid_kam_1002) == Some(ContactBlfStatus::Ringing)
                    && ctrls[1]
                        .snapshot()
                        .active_calls
                        .iter()
                        .any(|l| l.account_id == e_kam && l.phase == CallLinePhase::Incoming)
            }
        ),
        "expected Kamailio BLF 1002 Ringing, got {:?}\nlogs:\n{}",
        watcher.snapshot().contact_blf.get(&cid_kam_1002),
        watcher.log_buffer().export_text(LogLevel::Info)
    );
    let e_kam_cid = callee
        .snapshot()
        .active_calls
        .iter()
        .find(|l| l.account_id == e_kam)
        .unwrap()
        .call_id
        .clone();
    callee
        .handle_command(UiCommand::Answer {
            account_id: e_kam.clone(),
            call_id: e_kam_cid.clone(),
        })
        .expect("kam callee answer");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(6),
            |ctrls| blf_status(ctrls[0], &cid_kam_1002) == Some(ContactBlfStatus::Busy)
        ),
        "expected Kamailio BLF 1002 Busy after Answer, got {:?}",
        watcher.snapshot().contact_blf.get(&cid_kam_1002)
    );
    callee
        .handle_command(UiCommand::Hangup {
            account_id: e_kam.clone(),
            call_id: e_kam_cid,
        })
        .expect("hangup kam busy");
    assert!(
        wait_until_all(
            &mut [&mut watcher, &mut callee, &mut caller],
            Duration::from_secs(6),
            |ctrls| {
                ctrls[1].snapshot().active_calls.is_empty()
                    && ctrls[2].snapshot().active_calls.is_empty()
                    && blf_status(ctrls[0], &cid_kam_1002) == Some(ContactBlfStatus::Idle)
            }
        ),
        "expected Kamailio BLF 1002 to return to Idle, got {:?}",
        watcher.snapshot().contact_blf.get(&cid_kam_1002)
    );

    watcher.handle_command(UiCommand::Shutdown).unwrap();
    callee.handle_command(UiCommand::Shutdown).unwrap();
    caller.handle_command(UiCommand::Shutdown).unwrap();
    let _ = std::fs::remove_dir_all(&root_watch);
    let _ = std::fs::remove_dir_all(&root_callee);
    let _ = std::fs::remove_dir_all(&root_caller);
}

#[test]
fn live_freeswitch_udp_ip_blf_710() {
    let Ok(mut addrs) = ("freeswitch", 5060).to_socket_addrs() else {
        return;
    };
    let Some(fs_addr) = addrs.next() else {
        return;
    };
    let _lab_guard = LAB_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let fs_ip = fs_addr.ip().to_string();

    let (mut ctrl, root) = boot_lab_controller("fs-udp-ip-blf");
    let acc_id = AccountId::new("fs-ip-udp").unwrap();
    let mut profile =
        AccountProfile::new(acc_id.clone(), "FreeSWITCH IP UDP", "1003", &fs_ip, &fs_ip);
    profile.transport = SipTransportKind::Udp;
    profile.registrar_port = 5060;
    profile.srtp_policy = SrtpPolicy::Disabled;
    ctrl.handle_command(UiCommand::UpsertAccount {
        profile,
        password: Some(RedactedSecret::new("secret1003")),
    })
    .unwrap();

    let cid_710 = upsert_blf_contact(&mut ctrl, "fs-ip-710", "FS Sim 710", "710", &acc_id);

    assert!(
        wait_until(&mut ctrl, Duration::from_secs(10), |c| {
            c.snapshot().online_account_count == 1
                && matches!(
                    blf_status(c, &cid_710),
                    Some(ContactBlfStatus::Offline | ContactBlfStatus::Idle)
                )
        }),
        "expected FreeSWITCH IP+UDP BLF 710 initial status; blf={:?}\nlogs:\n{}",
        ctrl.snapshot().contact_blf.get(&cid_710),
        ctrl.log_buffer().export_text(LogLevel::Info)
    );

    ctrl.handle_command(UiCommand::Dial {
        account_id: Some(acc_id.clone()),
        target: "*710".to_string(),
    })
    .unwrap();
    assert!(
        wait_until(&mut ctrl, Duration::from_secs(8), |c| {
            blf_status(c, &cid_710) == Some(ContactBlfStatus::Ringing)
                && c.snapshot().active_calls.is_empty()
        }),
        "expected FreeSWITCH IP+UDP BLF 710 Ringing after *710; blf={:?}\nlogs:\n{}",
        ctrl.snapshot().contact_blf.get(&cid_710),
        ctrl.log_buffer().export_text(LogLevel::Info)
    );

    ctrl.handle_command(UiCommand::PickupBlfContact {
        contact_id: cid_710.clone(),
    })
    .unwrap();
    assert!(
        wait_until(&mut ctrl, Duration::from_secs(8), |c| {
            c.snapshot()
                .active_calls
                .iter()
                .any(|l| l.account_id == acc_id && l.phase == CallLinePhase::Active)
                && blf_status(c, &cid_710) == Some(ContactBlfStatus::Busy)
        }),
        "expected FreeSWITCH IP+UDP **710 Active & Busy; calls={:?} blf={:?}",
        ctrl.snapshot().active_calls,
        ctrl.snapshot().contact_blf.get(&cid_710)
    );

    let call_id = ctrl.snapshot().active_calls[0].call_id.clone();
    ctrl.handle_command(UiCommand::Hangup {
        account_id: acc_id,
        call_id,
    })
    .unwrap();
    assert!(
        wait_until(&mut ctrl, Duration::from_secs(6), |c| {
            c.snapshot().active_calls.is_empty()
                && blf_status(c, &cid_710) == Some(ContactBlfStatus::Idle)
        }),
        "expected FreeSWITCH IP+UDP BLF 710 back to Idle (mod_sofia Available); blf={:?}",
        ctrl.snapshot().contact_blf.get(&cid_710)
    );

    ctrl.handle_command(UiCommand::Shutdown).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}
