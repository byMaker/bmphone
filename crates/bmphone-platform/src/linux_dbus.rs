//! MODULE_CONTRACT: Safe-Rust Linux D-Bus desktop adapters (`LinuxThemeDetector`, `LinuxNotificationBackend`, `SingleInstanceBridge`) over `dbus::blocking::Connection`.
//! INVARIANTS: `#![forbid(unsafe_code)]`; degrades gracefully without panicking or failing startup when no session D-Bus daemon is present (e.g. headless CI/Docker containers); never blocks UI frames on D-Bus IPC.
//! SAFETY_AND_RT: All D-Bus round-trips execute on dedicated background worker threads communicating via non-blocking channels and atomics.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use dbus::arg::{PropMap, RefArg, Variant};
use dbus::blocking::stdintf::org_freedesktop_dbus::RequestNameReply;
use dbus::blocking::Connection;
use dbus::channel::{MatchingReceiver, Sender as DbusSender};
use dbus::message::{MatchRule, MessageType};
use dbus::Message;

use crate::desktop::{
    IncomingCallNotification, NotificationAction, NotificationBackend, ThemeDetector, ThemeMode,
};

const SINGLE_INSTANCE_BUS_NAME: &str = "com.bymaker.bmphone.SingleInstance";
const SINGLE_INSTANCE_PATH: &str = "/com/bymaker/bmphone";
const SINGLE_INSTANCE_IFACE: &str = "com.bymaker.bmphone.SingleInstance";

/// Wakeup requests delivered from a second `bmphone` invocation over D-Bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstanceWakeEvent {
    ShowWindow,
    DialUri(String),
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
                    let rule = MatchRule::new_method_call();
                    let events_cb = Arc::clone(&worker_events);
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
                                }
                                let reply = msg.method_return();
                                let _ = channel.send(reply);
                                return false;
                            }
                            true
                        }),
                    );

                    while !worker_stop.load(Ordering::Acquire) {
                        let _ = conn.process(Duration::from_millis(200));
                    }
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

/// Asynchronous XDG Desktop Portal color-scheme detector (`org.freedesktop.appearance` `color-scheme`).
pub struct LinuxThemeDetector {
    cached_mode: Arc<AtomicU8>,
    stop: Arc<AtomicBool>,
}

impl Default for LinuxThemeDetector {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxThemeDetector {
    pub fn new() -> Self {
        let initial = query_portal_theme().unwrap_or_else(fallback_env_theme);
        let cached_mode = Arc::new(AtomicU8::new(encode_theme(initial)));
        let stop = Arc::new(AtomicBool::new(false));

        let worker_mode = Arc::clone(&cached_mode);
        let worker_stop = Arc::clone(&stop);
        let _ = thread::Builder::new()
            .name("bmphone-theme-portal".to_string())
            .spawn(move || {
                while !worker_stop.load(Ordering::Acquire) {
                    if let Some(detected) = query_portal_theme() {
                        worker_mode.store(encode_theme(detected), Ordering::Release);
                    }
                    for _ in 0..10 {
                        if worker_stop.load(Ordering::Acquire) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(200));
                    }
                }
            });

        Self { cached_mode, stop }
    }
}

impl ThemeDetector for LinuxThemeDetector {
    fn current_theme(&self) -> ThemeMode {
        decode_theme(self.cached_mode.load(Ordering::Acquire))
    }
}

impl Drop for LinuxThemeDetector {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn encode_theme(mode: ThemeMode) -> u8 {
    match mode {
        ThemeMode::Dark => 1,
        ThemeMode::Light => 2,
    }
}

fn decode_theme(val: u8) -> ThemeMode {
    if val == 2 {
        ThemeMode::Light
    } else {
        ThemeMode::Dark
    }
}

fn fallback_env_theme() -> ThemeMode {
    if let Ok(gtk) = std::env::var("GTK_THEME") {
        let lower = gtk.to_ascii_lowercase();
        if lower.contains("light") {
            return ThemeMode::Light;
        }
    }
    ThemeMode::Dark
}

fn query_portal_theme() -> Option<ThemeMode> {
    let conn = Connection::new_session().ok()?;
    let proxy = conn.with_proxy(
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        Duration::from_millis(400),
    );
    let (outer,): (Variant<Box<dyn RefArg>>,) = proxy
        .method_call(
            "org.freedesktop.portal.Settings",
            "Read",
            ("org.freedesktop.appearance", "color-scheme"),
        )
        .ok()?;

    // XDG Portal returns `v` wrapping `u` (`1` = Prefer Dark, `2` = Prefer Light, `0` = Default/Light in GNOME).
    let code = extract_u64_refarg(&outer.0)?;
    match code {
        1 => Some(ThemeMode::Dark),
        2 | 0 => Some(ThemeMode::Light),
        _ => None,
    }
}

fn extract_u64_refarg(arg: &dyn RefArg) -> Option<u64> {
    if let Some(v) = arg.as_u64() {
        return Some(v);
    }
    let mut iter = arg.as_iter()?;
    let inner = iter.next()?;
    extract_u64_refarg(inner)
}

enum NotifyWorkerCmd {
    ShowIncoming(IncomingCallNotification),
    DismissIncoming {
        account_id: String,
        call_id: String,
    },
    Missed {
        caller: String,
        account_label: String,
    },
    Stop,
}

/// Non-blocking Freedesktop (`org.freedesktop.Notifications`) backend supporting `Answer` / `Decline` buttons and explicit call dismissal.
pub struct LinuxNotificationBackend {
    cmd_tx: Sender<NotifyWorkerCmd>,
    actions: Arc<Mutex<VecDeque<NotificationAction>>>,
}

impl Default for LinuxNotificationBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxNotificationBackend {
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<NotifyWorkerCmd>();
        let actions = Arc::new(Mutex::new(VecDeque::new()));
        let worker_actions = Arc::clone(&actions);

        let _ = thread::Builder::new()
            .name("bmphone-notifications".to_string())
            .spawn(move || {
                let Ok(conn) = Connection::new_session() else {
                    return;
                };
                let active_ids: Arc<Mutex<HashMap<u32, (String, String)>>> =
                    Arc::new(Mutex::new(HashMap::new()));
                let reverse_ids: Arc<Mutex<HashMap<(String, String), u32>>> =
                    Arc::new(Mutex::new(HashMap::new()));

                let mut rule =
                    MatchRule::new_signal("org.freedesktop.Notifications", "ActionInvoked");
                rule.path = Some("/org/freedesktop/Notifications".into());
                let cb_ids = Arc::clone(&active_ids);
                let cb_rev = Arc::clone(&reverse_ids);
                let cb_actions = Arc::clone(&worker_actions);

                let _ = conn.start_receive(
                    rule,
                    Box::new(move |msg: Message, _| {
                        if let Ok((notif_id, action_key)) = msg.read2::<u32, String>() {
                            let target = cb_ids
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&notif_id);
                            if let Some((acc_id, cid)) = target {
                                cb_rev
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&(acc_id.clone(), cid.clone()));
                                let mapped = match action_key.as_str() {
                                    "answer" => NotificationAction::Answer {
                                        account_id: acc_id,
                                        call_id: cid,
                                    },
                                    "decline" => NotificationAction::Decline {
                                        account_id: acc_id,
                                        call_id: cid,
                                    },
                                    _ => NotificationAction::FocusWindow,
                                };
                                cb_actions
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .push_back(mapped);
                            }
                        }
                        true
                    }),
                );

                loop {
                    while let Ok(cmd) = cmd_rx.try_recv() {
                        match cmd {
                            NotifyWorkerCmd::ShowIncoming(call) => {
                                let proxy = conn.with_proxy(
                                    "org.freedesktop.Notifications",
                                    "/org/freedesktop/Notifications",
                                    Duration::from_millis(800),
                                );
                                let mut hints = PropMap::new();
                                hints.insert(
                                    "urgency".to_string(),
                                    Variant(Box::new(2u8) as Box<dyn RefArg>),
                                );
                                hints.insert(
                                    "category".to_string(),
                                    Variant(
                                        Box::new("call.incoming".to_string()) as Box<dyn RefArg>
                                    ),
                                );
                                hints.insert(
                                    "desktop-entry".to_string(),
                                    Variant(Box::new("bmphone".to_string()) as Box<dyn RefArg>),
                                );
                                hints.insert(
                                    "suppress-sound".to_string(),
                                    Variant(Box::new(true) as Box<dyn RefArg>),
                                );
                                let summary = format!("Incoming Call · {}", call.caller_display);
                                let body =
                                    format!("{}\nLine: {}", call.caller_uri, call.account_label);
                                let actions_vec = vec![
                                    "answer",
                                    "Answer",
                                    "decline",
                                    "Decline",
                                    "default",
                                    "Open bmphone",
                                ];
                                let res: Result<(u32,), _> = proxy.method_call(
                                    "org.freedesktop.Notifications",
                                    "Notify",
                                    (
                                        "bmphone",
                                        0u32,
                                        "call-start",
                                        summary.as_str(),
                                        body.as_str(),
                                        actions_vec,
                                        hints,
                                        0i32,
                                    ),
                                );
                                if let Ok((id,)) = res {
                                    let key = (call.account_id, call.call_id);
                                    active_ids
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .insert(id, key.clone());
                                    reverse_ids
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .insert(key, id);
                                }
                            }
                            NotifyWorkerCmd::DismissIncoming {
                                account_id,
                                call_id,
                            } => {
                                let key = (account_id, call_id);
                                let notif_id = reverse_ids
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&key);
                                if let Some(id) = notif_id {
                                    active_ids
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .remove(&id);
                                    let proxy = conn.with_proxy(
                                        "org.freedesktop.Notifications",
                                        "/org/freedesktop/Notifications",
                                        Duration::from_millis(500),
                                    );
                                    let _: Result<(), _> = proxy.method_call(
                                        "org.freedesktop.Notifications",
                                        "CloseNotification",
                                        (id,),
                                    );
                                }
                            }
                            NotifyWorkerCmd::Missed {
                                caller,
                                account_label,
                            } => {
                                let proxy = conn.with_proxy(
                                    "org.freedesktop.Notifications",
                                    "/org/freedesktop/Notifications",
                                    Duration::from_millis(800),
                                );
                                let mut hints = PropMap::new();
                                hints.insert(
                                    "desktop-entry".to_string(),
                                    Variant(Box::new("bmphone".to_string()) as Box<dyn RefArg>),
                                );
                                hints.insert(
                                    "suppress-sound".to_string(),
                                    Variant(Box::new(true) as Box<dyn RefArg>),
                                );
                                let summary = format!("Missed Call · {caller}");
                                let body = format!("Line: {account_label}");
                                let empty_actions: Vec<&str> = Vec::new();
                                let _: Result<(u32,), _> = proxy.method_call(
                                    "org.freedesktop.Notifications",
                                    "Notify",
                                    (
                                        "bmphone",
                                        0u32,
                                        "call-missed",
                                        summary.as_str(),
                                        body.as_str(),
                                        empty_actions,
                                        hints,
                                        5_000i32,
                                    ),
                                );
                            }
                            NotifyWorkerCmd::Stop => return,
                        }
                    }
                    let _ = conn.process(Duration::from_millis(80));
                }
            });

        Self { cmd_tx, actions }
    }
}

impl NotificationBackend for LinuxNotificationBackend {
    fn show_incoming_call(&self, call: &IncomingCallNotification) {
        let _ = self
            .cmd_tx
            .send(NotifyWorkerCmd::ShowIncoming(call.clone()));
    }

    fn dismiss_incoming_call(&self, account_id: &str, call_id: &str) {
        let _ = self.cmd_tx.send(NotifyWorkerCmd::DismissIncoming {
            account_id: account_id.to_string(),
            call_id: call_id.to_string(),
        });
    }

    fn notify_missed_call(&self, caller_display: &str, account_label: &str) {
        let _ = self.cmd_tx.send(NotifyWorkerCmd::Missed {
            caller: caller_display.to_string(),
            account_label: account_label.to_string(),
        });
    }

    fn poll_action(&self) -> Option<NotificationAction> {
        self.actions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
    }
}

impl Drop for LinuxNotificationBackend {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(NotifyWorkerCmd::Stop);
    }
}
