//! MODULE_CONTRACT: Session D-Bus single-instance ownership (`com.bymaker.bmphone.SingleInstance`), `sip:` URI forwarding, and `StatusNotifierWatcher` availability probe.
//! INVARIANTS: `#![forbid(unsafe_code)]`; falls back cleanly to primary ownership when no session bus is available (headless Docker/CI).
//! SAFETY_AND_RT: Background session-bus listener (`bmphone-single-instance`) drained via non-blocking `poll_event`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use dbus::blocking::stdintf::org_freedesktop_dbus::RequestNameReply;
use dbus::blocking::Connection;
use dbus::channel::{MatchingReceiver, Sender as DbusSender};
use dbus::message::{MatchRule, MessageType};
use dbus::Message;

const SINGLE_INSTANCE_BUS_NAME: &str = "com.bymaker.bmphone.SingleInstance";
const SINGLE_INSTANCE_PATH: &str = "/com/bymaker/bmphone";
const SINGLE_INSTANCE_IFACE: &str = "com.bymaker.bmphone.SingleInstance";

/// Wakeup requests delivered from a second `bmphone` invocation over D-Bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstanceWakeEvent {
    ShowWindow,
    DialUri(String),
    Quit,
}

/// Outcome of single-instance D-Bus registration at process startup.
pub enum SingleInstanceOutcome {
    /// This process is the primary owner (or no D-Bus session exists) and should open the UI.
    Primary(SingleInstanceHandle),
    /// A running `bmphone` instance already owns the session name and received our activation request.
    ForwardedToExisting,
}

/// Non-blocking receiver handle polled by the primary `bmphone` UI loop.
pub struct SingleInstanceHandle {
    events: Arc<Mutex<VecDeque<InstanceWakeEvent>>>,
    stop: Arc<AtomicBool>,
}

impl SingleInstanceHandle {
    pub fn poll_event(&self) -> Option<InstanceWakeEvent> {
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
    }
}

impl Drop for SingleInstanceHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// Acquires `com.bymaker.bmphone.SingleInstance` on the session bus, or forwards `initial_uri` / `Activate` to an already running instance.
pub fn acquire_or_forward_single_instance(initial_uri: Option<&str>) -> SingleInstanceOutcome {
    let Ok(conn) = Connection::new_session() else {
        return SingleInstanceOutcome::Primary(SingleInstanceHandle {
            events: Arc::new(Mutex::new(VecDeque::new())),
            stop: Arc::new(AtomicBool::new(false)),
        });
    };

    match conn.request_name(SINGLE_INSTANCE_BUS_NAME, false, false, true) {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
            let events = Arc::new(Mutex::new(VecDeque::new()));
            if let Some(uri) = initial_uri {
                if !uri.trim().is_empty() {
                    events
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push_back(InstanceWakeEvent::DialUri(uri.trim().to_string()));
                }
            }
            let stop = Arc::new(AtomicBool::new(false));
            let worker_events = Arc::clone(&events);
            let worker_stop = Arc::clone(&stop);

            let _ = thread::Builder::new()
                .name("bmphone-single-instance".to_string())
                .spawn(move || {
                    let mut rule = MatchRule::new_method_call();
                    rule.interface = Some(SINGLE_INSTANCE_IFACE.into());
                    let events_cb = Arc::clone(&worker_events);
                    let quit_stop = Arc::clone(&worker_stop);
                    let _ = conn.start_receive(
                        rule,
                        Box::new(move |msg: Message, channel| {
                            if msg.msg_type() == MessageType::MethodCall
                                && msg
                                    .interface()
                                    .is_some_and(|i| &*i == SINGLE_INSTANCE_IFACE)
                            {
                                let member =
                                    msg.member().map(|m| m.to_string()).unwrap_or_default();
                                if member == "DialUri" {
                                    if let Ok(uri) = msg.read1::<String>() {
                                        events_cb
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .push_back(InstanceWakeEvent::DialUri(uri));
                                    }
                                    events_cb
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .push_back(InstanceWakeEvent::ShowWindow);
                                } else if member == "Activate" {
                                    events_cb
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .push_back(InstanceWakeEvent::ShowWindow);
                                } else if member == "Quit" {
                                    events_cb
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .push_back(InstanceWakeEvent::Quit);
                                    quit_stop.store(true, Ordering::Release);
                                }
                                let reply = msg.method_return();
                                let _ = channel.send(reply);
                            }
                            true
                        }),
                    );

                    while !worker_stop.load(Ordering::Acquire) {
                        let _ = conn.process(Duration::from_millis(80));
                    }
                    let _ = conn.release_name(SINGLE_INSTANCE_BUS_NAME);
                });

            SingleInstanceOutcome::Primary(SingleInstanceHandle { events, stop })
        }
        Ok(RequestNameReply::Exists | RequestNameReply::InQueue) => {
            let proxy = conn.with_proxy(
                SINGLE_INSTANCE_BUS_NAME,
                SINGLE_INSTANCE_PATH,
                Duration::from_millis(1_500),
            );
            let forwarded = if let Some(uri) = initial_uri.filter(|s| !s.trim().is_empty()) {
                proxy
                    .method_call::<(), _, _, _>(SINGLE_INSTANCE_IFACE, "DialUri", (uri,))
                    .is_ok()
            } else {
                proxy
                    .method_call::<(), _, _, _>(SINGLE_INSTANCE_IFACE, "Activate", ())
                    .is_ok()
            };
            if forwarded {
                SingleInstanceOutcome::ForwardedToExisting
            } else {
                SingleInstanceOutcome::Primary(SingleInstanceHandle {
                    events: Arc::new(Mutex::new(VecDeque::new())),
                    stop: Arc::new(AtomicBool::new(false)),
                })
            }
        }
        Err(_) => SingleInstanceOutcome::Primary(SingleInstanceHandle {
            events: Arc::new(Mutex::new(VecDeque::new())),
            stop: Arc::new(AtomicBool::new(false)),
        }),
    }
}

/// Checks whether a `StatusNotifierWatcher` (AppIndicator / KDE / Waybar tray host) is registered on the session bus.
pub fn has_status_notifier_watcher() -> bool {
    let Ok(conn) = Connection::new_session() else {
        return false;
    };
    let proxy = conn.with_proxy(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        Duration::from_millis(500),
    );
    proxy
        .method_call::<(bool,), _, _, _>(
            "org.freedesktop.DBus",
            "NameHasOwner",
            ("org.kde.StatusNotifierWatcher",),
        )
        .map(|(owned,)| owned)
        .unwrap_or(false)
}

/// Sends a graceful `Quit` request to any already-running `bmphone` instance over session D-Bus
/// and waits up to `wait_timeout` for the D-Bus bus name to be released.
/// Returns `true` if a running instance was found and signaled.
pub fn request_quit_running_instance(wait_timeout: Duration) -> bool {
    let Ok(conn) = Connection::new_session() else {
        return false;
    };
    let dbus_proxy = conn.with_proxy(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        Duration::from_millis(500),
    );
    let owned = dbus_proxy
        .method_call::<(bool,), _, _, _>(
            "org.freedesktop.DBus",
            "NameHasOwner",
            (SINGLE_INSTANCE_BUS_NAME,),
        )
        .map(|(has_owner,)| has_owner)
        .unwrap_or(false);
    if !owned {
        return false;
    }

    let app_proxy = conn.with_proxy(
        SINGLE_INSTANCE_BUS_NAME,
        SINGLE_INSTANCE_PATH,
        Duration::from_millis(1_500),
    );
    if app_proxy
        .method_call::<(), _, _, _>(SINGLE_INSTANCE_IFACE, "Quit", ())
        .is_err()
    {
        return false;
    }

    let deadline = std::time::Instant::now() + wait_timeout;
    while std::time::Instant::now() < deadline {
        let still_owned = dbus_proxy
            .method_call::<(bool,), _, _, _>(
                "org.freedesktop.DBus",
                "NameHasOwner",
                (SINGLE_INSTANCE_BUS_NAME,),
            )
            .map(|(has_owner,)| has_owner)
            .unwrap_or(false);
        if !still_owned {
            break;
        }
        thread::sleep(Duration::from_millis(40));
    }
    true
}
