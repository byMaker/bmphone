//! MODULE_CONTRACT: Non-blocking Freedesktop (`org.freedesktop.Notifications`) incoming/missed call notification backend (`LinuxNotificationBackend`) with `Answer` / `Decline` action buttons and `suppress-sound` hint.
//! INVARIANTS: `#![forbid(unsafe_code)]`; tracks active call notification IDs per `(account_id, call_id)` so `CloseNotification` dismisses banners immediately on local answer or remote `CANCEL`.
//! SAFETY_AND_RT: Executes all D-Bus calls on a dedicated worker thread (`bmphone-dbus-notify`) fed via `mpsc` commands.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use dbus::arg::{PropMap, RefArg, Variant};
use dbus::blocking::Connection;
use dbus::channel::MatchingReceiver;
use dbus::message::MatchRule;
use dbus::Message;

use crate::desktop::{IncomingCallNotification, NotificationAction, NotificationBackend};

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
    Voicemail {
        account_id: String,
        account_label: String,
        new_count: u32,
        urgent_count: u32,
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
                let vm_active_ids: Arc<Mutex<HashMap<u32, String>>> =
                    Arc::new(Mutex::new(HashMap::new()));
                let vm_reverse_ids: Arc<Mutex<HashMap<String, u32>>> =
                    Arc::new(Mutex::new(HashMap::new()));

                let mut rule =
                    MatchRule::new_signal("org.freedesktop.Notifications", "ActionInvoked");
                rule.path = Some("/org/freedesktop/Notifications".into());
                let cb_ids = Arc::clone(&active_ids);
                let cb_rev = Arc::clone(&reverse_ids);
                let cb_vm_ids = Arc::clone(&vm_active_ids);
                let cb_vm_rev = Arc::clone(&vm_reverse_ids);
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
                            } else if let Some(acc_id) = cb_vm_ids
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&notif_id)
                            {
                                cb_vm_rev
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&acc_id);
                                let mapped = match action_key.as_str() {
                                    "listen" => {
                                        NotificationAction::DialVoicemail { account_id: acc_id }
                                    }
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
                            NotifyWorkerCmd::Voicemail {
                                account_id,
                                account_label,
                                new_count,
                                urgent_count,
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
                                    "category".to_string(),
                                    Variant(Box::new("im.received".to_string()) as Box<dyn RefArg>),
                                );
                                let replaces_id = vm_reverse_ids
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .get(&account_id)
                                    .copied()
                                    .unwrap_or(0);
                                let summary = if urgent_count > 0 {
                                    format!("Urgent Voicemail ({new_count} new)")
                                } else if new_count == 1 {
                                    "New Voicemail Message".to_string()
                                } else {
                                    format!("{new_count} New Voicemails")
                                };
                                let body = if urgent_count > 0 {
                                    format!("Line: {account_label} · {urgent_count} urgent")
                                } else {
                                    format!("Line: {account_label}")
                                };
                                let actions_vec =
                                    vec!["listen", "Call Voicemail", "default", "Open bmphone"];
                                let res: Result<(u32,), _> = proxy.method_call(
                                    "org.freedesktop.Notifications",
                                    "Notify",
                                    (
                                        "bmphone",
                                        replaces_id,
                                        "mail-unread",
                                        summary.as_str(),
                                        body.as_str(),
                                        actions_vec,
                                        hints,
                                        8_000i32,
                                    ),
                                );
                                if let Ok((id,)) = res {
                                    vm_active_ids
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .insert(id, account_id.clone());
                                    vm_reverse_ids
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .insert(account_id, id);
                                }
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

    fn notify_voicemail(
        &self,
        account_id: &str,
        account_label: &str,
        new_count: u32,
        urgent_count: u32,
    ) {
        let _ = self.cmd_tx.send(NotifyWorkerCmd::Voicemail {
            account_id: account_id.to_string(),
            account_label: account_label.to_string(),
            new_count,
            urgent_count,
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
