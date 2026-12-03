//! MODULE_CONTRACT: Non-blocking Freedesktop (`org.freedesktop.Notifications`) backend (`LinuxNotificationBackend`) for incoming-call, missed-call, and voicemail MWI banners with `CloseNotification` lifecycle tracking and `NotificationClosed` synchronization.
//! INVARIANTS: `#![forbid(unsafe_code)]`; tracks notification IDs across incoming calls, missed calls, and per-account voicemails even after popup banners time out (`reason == 1`) into the GNOME notification shade so `CloseNotification` removes stale Ubuntu Dock unread badges cleanly.
//! SAFETY_AND_RT: Executes all D-Bus calls on a dedicated worker thread (`bmphone-notifications`) fed via non-blocking `mpsc` commands.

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
    DismissMissed,
    Voicemail {
        account_id: String,
        account_label: String,
        new_count: u32,
        urgent_count: u32,
    },
    DismissVoicemail {
        account_id: String,
    },
    DismissAll,
    Stop,
}

#[derive(Debug, Default)]
struct NotificationTracker {
    incoming_by_id: HashMap<u32, (String, String)>,
    incoming_by_call: HashMap<(String, String), u32>,
    missed_ids: Vec<u32>,
    vm_by_id: HashMap<u32, String>,
    vm_by_account: HashMap<String, u32>,
}

impl NotificationTracker {
    fn replaces_incoming_id(&self, account_id: &str, call_id: &str) -> u32 {
        self.incoming_by_call
            .iter()
            .find(|((acc, cid), _)| acc == account_id && cid == call_id)
            .map(|(_, &id)| id)
            .unwrap_or(0)
    }

    fn register_incoming(&mut self, id: u32, account_id: String, call_id: String) {
        if id == 0 {
            return;
        }
        let key = (account_id, call_id);
        if let Some(prev_id) = self.incoming_by_call.insert(key.clone(), id) {
            if prev_id != id {
                self.incoming_by_id.remove(&prev_id);
            }
        }
        self.incoming_by_id.insert(id, key);
    }

    fn take_incoming(&mut self, account_id: &str, call_id: &str) -> Option<u32> {
        let key = (account_id.to_string(), call_id.to_string());
        let id = self.incoming_by_call.remove(&key)?;
        self.incoming_by_id.remove(&id);
        Some(id)
    }

    fn register_missed(&mut self, id: u32) {
        if id != 0 && !self.missed_ids.contains(&id) {
            self.missed_ids.push(id);
        }
    }

    fn take_all_missed(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.missed_ids)
    }

    fn replaces_voicemail_id(&self, account_id: &str) -> u32 {
        self.vm_by_account.get(account_id).copied().unwrap_or(0)
    }

    fn register_voicemail(&mut self, id: u32, account_id: String) {
        if id == 0 {
            return;
        }
        if let Some(prev_id) = self.vm_by_account.insert(account_id.clone(), id) {
            if prev_id != id {
                self.vm_by_id.remove(&prev_id);
            }
        }
        self.vm_by_id.insert(id, account_id);
    }

    fn take_voicemail(&mut self, account_id: &str) -> Option<u32> {
        let id = self.vm_by_account.remove(account_id)?;
        self.vm_by_id.remove(&id);
        Some(id)
    }

    fn take_all(&mut self) -> Vec<u32> {
        let mut ids = Vec::new();
        for (_, id) in self.incoming_by_call.drain() {
            ids.push(id);
        }
        self.incoming_by_id.clear();
        Vec::append(&mut ids, &mut self.missed_ids);
        for (_, id) in self.vm_by_account.drain() {
            ids.push(id);
        }
        self.vm_by_id.clear();
        ids
    }

    fn handle_action_invoked(
        &mut self,
        notif_id: u32,
        action_key: &str,
    ) -> (Option<NotificationAction>, Vec<u32>) {
        if let Some((acc_id, cid)) = self.incoming_by_id.remove(&notif_id) {
            self.incoming_by_call.remove(&(acc_id.clone(), cid.clone()));
            let action = match action_key {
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
            return (Some(action), Vec::new());
        }

        if let Some(pos) = self.missed_ids.iter().position(|&id| id == notif_id) {
            let mut close_ids = std::mem::take(&mut self.missed_ids);
            close_ids.remove(pos);
            return (Some(NotificationAction::ShowMissedCalls), close_ids);
        }

        if let Some(acc_id) = self.vm_by_id.remove(&notif_id) {
            self.vm_by_account.remove(&acc_id);
            let action = match action_key {
                "listen" => NotificationAction::DialVoicemail { account_id: acc_id },
                _ => NotificationAction::FocusWindow,
            };
            return (Some(action), Vec::new());
        }

        (None, Vec::new())
    }

    fn handle_notification_closed(&mut self, notif_id: u32, reason: u32) {
        // Freedesktop spec: `reason == 1` means the popup expired by timeout (and remains in GNOME
        // Shell's notification center / Ubuntu Dock badge count), whereas `reason == 2` (dismissed
        // by user) or `reason == 3` (`CloseNotification`) actually removed it.
        if !matches!(reason, 2 | 3) {
            return;
        }
        if let Some(key) = self.incoming_by_id.remove(&notif_id) {
            self.incoming_by_call.remove(&key);
        }
        self.missed_ids.retain(|&id| id != notif_id);
        if let Some(acc_id) = self.vm_by_id.remove(&notif_id) {
            self.vm_by_account.remove(&acc_id);
        }
    }
}

fn close_notification_id(conn: &Connection, id: u32) {
    if id == 0 {
        return;
    }
    let proxy = conn.with_proxy(
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        Duration::from_millis(500),
    );
    let _: Result<(), _> =
        proxy.method_call("org.freedesktop.Notifications", "CloseNotification", (id,));
}

/// Non-blocking Freedesktop (`org.freedesktop.Notifications`) backend supporting `Answer` / `Decline`,
/// actionable `Missed Call` / `Voicemail` banners, and automatic notification dismissal.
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
                let tracker = Arc::new(Mutex::new(NotificationTracker::default()));

                let mut action_rule =
                    MatchRule::new_signal("org.freedesktop.Notifications", "ActionInvoked");
                action_rule.path = Some("/org/freedesktop/Notifications".into());
                let cb_tracker = Arc::clone(&tracker);
                let cb_actions = Arc::clone(&worker_actions);
                let pending_close_ids: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
                let cb_close_ids = Arc::clone(&pending_close_ids);

                let _ = conn.start_receive(
                    action_rule,
                    Box::new(move |msg: Message, _| {
                        if let Ok((notif_id, action_key)) = msg.read2::<u32, String>() {
                            let (mapped, sibling_ids) = cb_tracker
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .handle_action_invoked(notif_id, action_key.as_str());
                            if let Some(action) = mapped {
                                cb_actions
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .push_back(action);
                            }
                            if !sibling_ids.is_empty() {
                                cb_close_ids
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .extend(sibling_ids);
                            }
                        }
                        true
                    }),
                );

                let mut closed_rule =
                    MatchRule::new_signal("org.freedesktop.Notifications", "NotificationClosed");
                closed_rule.path = Some("/org/freedesktop/Notifications".into());
                let closed_tracker = Arc::clone(&tracker);
                let _ = conn.start_receive(
                    closed_rule,
                    Box::new(move |msg: Message, _| {
                        if let Ok((notif_id, reason)) = msg.read2::<u32, u32>() {
                            closed_tracker
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .handle_notification_closed(notif_id, reason);
                        }
                        true
                    }),
                );

                loop {
                    while let Ok(cmd) = cmd_rx.try_recv() {
                        match cmd {
                            NotifyWorkerCmd::ShowIncoming(call) => {
                                let replaces_id = tracker
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .replaces_incoming_id(&call.account_id, &call.call_id);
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
                                        replaces_id,
                                        "call-start",
                                        summary.as_str(),
                                        body.as_str(),
                                        actions_vec,
                                        hints,
                                        0i32,
                                    ),
                                );
                                if let Ok((id,)) = res {
                                    tracker
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .register_incoming(id, call.account_id, call.call_id);
                                }
                            }
                            NotifyWorkerCmd::DismissIncoming {
                                account_id,
                                call_id,
                            } => {
                                let notif_id = tracker
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .take_incoming(&account_id, &call_id);
                                if let Some(id) = notif_id {
                                    close_notification_id(&conn, id);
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
                                    "category".to_string(),
                                    Variant(Box::new("call.missed".to_string()) as Box<dyn RefArg>),
                                );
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
                                let actions_vec = vec![
                                    "view_missed",
                                    "View Missed",
                                    "default",
                                    "Open Missed Calls",
                                ];
                                let res: Result<(u32,), _> = proxy.method_call(
                                    "org.freedesktop.Notifications",
                                    "Notify",
                                    (
                                        "bmphone",
                                        0u32,
                                        "call-missed",
                                        summary.as_str(),
                                        body.as_str(),
                                        actions_vec,
                                        hints,
                                        5_000i32,
                                    ),
                                );
                                if let Ok((id,)) = res {
                                    tracker
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .register_missed(id);
                                }
                            }
                            NotifyWorkerCmd::DismissMissed => {
                                let ids = tracker
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .take_all_missed();
                                for id in ids {
                                    close_notification_id(&conn, id);
                                }
                            }
                            NotifyWorkerCmd::Voicemail {
                                account_id,
                                account_label,
                                new_count,
                                urgent_count,
                            } => {
                                let replaces_id = tracker
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .replaces_voicemail_id(&account_id);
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
                                    tracker
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .register_voicemail(id, account_id);
                                }
                            }
                            NotifyWorkerCmd::DismissVoicemail { account_id } => {
                                let notif_id = tracker
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .take_voicemail(&account_id);
                                if let Some(id) = notif_id {
                                    close_notification_id(&conn, id);
                                }
                            }
                            NotifyWorkerCmd::DismissAll => {
                                let ids =
                                    tracker.lock().unwrap_or_else(|e| e.into_inner()).take_all();
                                for id in ids {
                                    close_notification_id(&conn, id);
                                }
                            }
                            NotifyWorkerCmd::Stop => return,
                        }
                    }
                    let _ = conn.process(Duration::from_millis(80));
                    let sibling_ids: Vec<u32> = pending_close_ids
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .drain(..)
                        .collect();
                    for id in sibling_ids {
                        close_notification_id(&conn, id);
                    }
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

    fn dismiss_missed_calls(&self) {
        let _ = self.cmd_tx.send(NotifyWorkerCmd::DismissMissed);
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

    fn dismiss_voicemail(&self, account_id: &str) {
        let _ = self.cmd_tx.send(NotifyWorkerCmd::DismissVoicemail {
            account_id: account_id.to_string(),
        });
    }

    fn dismiss_all(&self) {
        let _ = self.cmd_tx.send(NotifyWorkerCmd::DismissAll);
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
        let _ = self.cmd_tx.send(NotifyWorkerCmd::DismissAll);
        let _ = self.cmd_tx.send(NotifyWorkerCmd::Stop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missed_notifications_stay_tracked_across_banner_expiry_and_close_all_on_action_or_dismiss() {
        let mut tr = NotificationTracker::default();
        tr.register_missed(101);
        tr.register_missed(102);
        tr.register_missed(102); // duplicate ID ignored
        tr.register_missed(103);

        // `reason == 1` (popup banner timed out into GNOME shade) must NOT forget the IDs.
        tr.handle_notification_closed(101, 1);
        assert_eq!(tr.missed_ids, vec![101, 102, 103]);

        // `reason == 2` (explicitly swiped away by user) removes only that ID.
        tr.handle_notification_closed(102, 2);
        assert_eq!(tr.missed_ids, vec![101, 103]);

        // Clicking one missed notification emits ShowMissedCalls and schedules sibling closure.
        let (action, close_ids) = tr.handle_action_invoked(101, "default");
        assert_eq!(action, Some(NotificationAction::ShowMissedCalls));
        assert_eq!(close_ids, vec![103]);
        assert!(tr.missed_ids.is_empty());

        // Subsequent missed notifications can be cleared all at once when History opens.
        tr.register_missed(201);
        tr.register_missed(202);
        assert_eq!(tr.take_all_missed(), vec![201, 202]);
        assert!(tr.take_all_missed().is_empty());
    }

    #[test]
    fn voicemail_tracker_replaces_in_place_and_dismisses_by_account() {
        let mut tr = NotificationTracker::default();
        assert_eq!(tr.replaces_voicemail_id("acc-1"), 0);
        tr.register_voicemail(50, "acc-1".to_string());
        assert_eq!(tr.replaces_voicemail_id("acc-1"), 50);

        // Server issuing a new ID supersedes the previous mapping cleanly.
        tr.register_voicemail(51, "acc-1".to_string());
        assert_eq!(tr.replaces_voicemail_id("acc-1"), 51);
        assert_eq!(tr.vm_by_id.get(&50), None);

        tr.register_voicemail(60, "acc-2".to_string());
        let (act, close) = tr.handle_action_invoked(60, "listen");
        assert_eq!(
            act,
            Some(NotificationAction::DialVoicemail {
                account_id: "acc-2".to_string()
            })
        );
        assert!(close.is_empty());

        assert_eq!(tr.take_voicemail("acc-1"), Some(51));
        assert_eq!(tr.take_voicemail("acc-1"), None);
    }

    #[test]
    fn incoming_action_invoked_maps_answer_decline_and_focus() {
        let mut tr = NotificationTracker::default();
        tr.register_incoming(10, "acc-1".to_string(), "call-1".to_string());
        assert_eq!(tr.replaces_incoming_id("acc-1", "call-1"), 10);

        let (ans, _) = tr.handle_action_invoked(10, "answer");
        assert_eq!(
            ans,
            Some(NotificationAction::Answer {
                account_id: "acc-1".to_string(),
                call_id: "call-1".to_string()
            })
        );
        assert_eq!(tr.take_incoming("acc-1", "call-1"), None);

        tr.register_incoming(11, "acc-1".to_string(), "call-2".to_string());
        let (dec, _) = tr.handle_action_invoked(11, "decline");
        assert_eq!(
            dec,
            Some(NotificationAction::Decline {
                account_id: "acc-1".to_string(),
                call_id: "call-2".to_string()
            })
        );

        tr.register_incoming(12, "acc-1".to_string(), "call-3".to_string());
        let (foc, _) = tr.handle_action_invoked(12, "default");
        assert_eq!(foc, Some(NotificationAction::FocusWindow));
        assert!(tr.take_all().is_empty());
    }
}
