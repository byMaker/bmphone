//! MODULE_CONTRACT: Linux `StatusNotifierItem` + `com.canonical.dbusmenu` system tray backend (`LinuxTrayBackend`) powered by `ksni` with contextual call/line/missed-call menus and live ARGB32 status badge synthesis.
//! INVARIANTS: `#![forbid(unsafe_code)]`; checks `has_status_notifier_watcher` dynamically so vanilla GNOME without tray extensions gracefully reports `is_available() == false`; escapes `_` -> `__` on all dynamic labels so `dbusmenu` never strips mnemonic underscores.
//! SAFETY_AND_RT: Non-blocking `update_state` (change-deduplicated) and `poll_action` queue; zero blocking D-Bus calls on UI render threads.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ksni::menu::{CheckmarkItem, Disposition, MenuItem, StandardItem, SubMenu};
use ksni::{Category, Handle, Icon, Status, ToolTip, Tray, TrayService};

use crate::desktop::{TrayAction, TrayBackend, TrayCallPhase, TrayCallSummary, TrayState};
use crate::icon::{
    primary_call_phase, render_tray_handset_argb32, resolve_tray_handset_visual,
    tray_state_needs_animation,
};
use crate::linux_dbus::has_status_notifier_watcher;

/// Maximum number of enabled accounts shown as a flat root list before collapsing into a submenu.
const FLAT_ACCOUNT_LIMIT: usize = 4;

struct SniTrayModel {
    state: TrayState,
    anim_tick: u8,
    actions: Arc<Mutex<VecDeque<TrayAction>>>,
}

impl SniTrayModel {
    fn push_action(&self, action: TrayAction) {
        self.actions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(action);
    }
    fn render_icons(&self) -> Vec<Icon> {
        let visual = resolve_tray_handset_visual(&self.state, self.anim_tick);
        vec![
            Icon {
                width: 24,
                height: 24,
                data: render_tray_handset_argb32(24, &visual),
            },
            Icon {
                width: 48,
                height: 48,
                data: render_tray_handset_argb32(48, &visual),
            },
        ]
    }
}

impl Tray for SniTrayModel {
    fn id(&self) -> String {
        "bmphone".to_string()
    }

    fn category(&self) -> Category {
        Category::Communications
    }

    fn title(&self) -> String {
        "bmphone".to_string()
    }

    fn status(&self) -> Status {
        // Always stay `Status::Active`: `ubuntu-appindicators` switches away from live
        // `IconPixmap` when `Status::NeedsAttention` is emitted, which can freeze or blank icons.
        Status::Active
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.push_action(TrayAction::ShowWindow);
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.render_icons()
    }

    fn attention_icon_pixmap(&self) -> Vec<Icon> {
        self.render_icons()
    }

    fn tool_tip(&self) -> ToolTip {
        let mut parts: Vec<String> = Vec::new();
        if let Some(call) = self
            .state
            .calls
            .iter()
            .find(|c| c.phase == TrayCallPhase::Incoming)
            .or_else(|| self.state.calls.iter().find(|c| c.is_focused))
            .or_else(|| self.state.calls.first())
        {
            let prefix = match call.phase {
                TrayCallPhase::Incoming => "Incoming",
                TrayCallPhase::OutboundRinging => "Calling",
                TrayCallPhase::Active => "In Call",
                TrayCallPhase::OnHold {
                    local_hold: true, ..
                } => "On Hold",
                TrayCallPhase::OnHold {
                    local_hold: false, ..
                } => "Held by Peer",
            };
            parts.push(format!("{prefix}: {}", call.peer));
        }

        let line_summary = if self.state.do_not_disturb {
            "Do Not Disturb".to_string()
        } else if self.state.total_enabled_accounts == 0 {
            "No SIP accounts enabled".to_string()
        } else {
            format!(
                "{} · {}/{} online",
                self.state.active_outbound_label,
                self.state.online_accounts,
                self.state.total_enabled_accounts
            )
        };
        parts.push(line_summary);

        if self.state.unread_missed_calls > 0 {
            parts.push(format!("{} missed", self.state.unread_missed_calls));
        }
        if !self.state.do_not_disturb && self.state.unread_voicemails > 0 {
            parts.push(format!("{} voicemail", self.state.unread_voicemails));
        }

        ToolTip {
            icon_name: String::new(),
            icon_pixmap: Vec::new(),
            title: "bmphone".to_string(),
            description: parts.join(" · "),
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = Vec::new();

        // 1. Dynamic active / incoming call control block (hidden when idle).
        if !self.state.calls.is_empty() {
            let multi_accounts = self.state.total_enabled_accounts > 1;
            let incoming = self
                .state
                .calls
                .iter()
                .find(|c| c.phase == TrayCallPhase::Incoming);
            let active = self
                .state
                .calls
                .iter()
                .find(|c| c.is_focused && c.phase != TrayCallPhase::Incoming)
                .or_else(|| {
                    self.state
                        .calls
                        .iter()
                        .find(|c| c.phase != TrayCallPhase::Incoming)
                });

            if let Some(inc) = incoming {
                push_incoming_call_items(&mut items, inc, multi_accounts);
                if active.is_some() {
                    items.push(MenuItem::Separator);
                }
            }
            if let Some(call) = active {
                push_active_call_items(&mut items, call, self.state.muted);
            }
            items.push(MenuItem::Separator);
        }

        // 2. Main window focus & dynamic unread alerts.
        items.push(
            StandardItem {
                label: "Show bmphone".to_string(),
                activate: Box::new(|this: &mut Self| {
                    this.push_action(TrayAction::ShowWindow);
                }),
                ..Default::default()
            }
            .into(),
        );

        if self.state.unread_missed_calls > 0 {
            items.push(
                StandardItem {
                    label: format!("Missed Calls ({})", self.state.unread_missed_calls),
                    activate: Box::new(|this: &mut Self| {
                        this.push_action(TrayAction::ShowMissedCalls);
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }

        if self.state.unread_voicemails > 0 {
            items.push(
                StandardItem {
                    label: format!("Call Voicemail ({})", self.state.unread_voicemails),
                    activate: Box::new(|this: &mut Self| {
                        this.push_action(TrayAction::CallVoicemail);
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }

        items.push(MenuItem::Separator);

        // 3. Adaptive outbound SIP line selector (flat 1-4 lines, auto-submenu for 5+ lines).
        //    Uses explicit filled (`◉`) and empty (`○`) radio glyphs on `StandardItem` rows so
        //    every row shares exact column alignment in `ubuntu-appindicators` without the
        //    horizontal shift caused by `Ornament.DOT` vs `Ornament.NONE`.
        if self.state.accounts.is_empty() {
            items.push(
                StandardItem {
                    label: "No Active SIP Lines".to_string(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
        } else {
            let line_items: Vec<MenuItem<Self>> = self
                .state
                .accounts
                .iter()
                .map(|acc| {
                    let radio = if acc.is_active_outbound { "◉" } else { "○" };
                    let acc_id = acc.id.clone();
                    let is_active = acc.is_active_outbound;
                    StandardItem {
                        label: format!(
                            "{radio}  {} ({}) · {}",
                            compact_label(&acc.label, 18),
                            compact_label(&acc.username, 14),
                            acc.status.short_label()
                        ),
                        activate: Box::new(move |this: &mut Self| {
                            if !is_active {
                                this.push_action(TrayAction::SelectOutboundAccount(acc_id.clone()));
                            }
                        }),
                        ..Default::default()
                    }
                    .into()
                })
                .collect();

            if self.state.accounts.len() <= FLAT_ACCOUNT_LIMIT {
                items.extend(line_items);
            } else {
                let active_label = compact_label(&self.state.active_outbound_label, 20);
                items.push(
                    SubMenu {
                        label: format!(
                            "Outbound: {active_label} ({}/{} online)",
                            self.state.online_accounts, self.state.total_enabled_accounts
                        ),
                        submenu: line_items,
                        ..Default::default()
                    }
                    .into(),
                );
            }
        }

        items.push(MenuItem::Separator);

        // 4. Global quick controls & exit.
        items.push(
            CheckmarkItem {
                label: "Do Not Disturb".to_string(),
                checked: self.state.do_not_disturb,
                activate: Box::new(|this: &mut Self| {
                    this.push_action(TrayAction::ToggleDoNotDisturb);
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Reconnect SIP Lines".to_string(),
                enabled: self.state.total_enabled_accounts > 0,
                activate: Box::new(|this: &mut Self| {
                    this.push_action(TrayAction::ReconnectAllLines);
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Quit bmphone".to_string(),
                activate: Box::new(|this: &mut Self| {
                    this.push_action(TrayAction::QuitApplication);
                }),
                ..Default::default()
            }
            .into(),
        );

        items
    }
}

fn push_incoming_call_items(
    items: &mut Vec<MenuItem<SniTrayModel>>,
    inc: &TrayCallSummary,
    show_account_label: bool,
) {
    let mut header = format!("Incoming: {}", compact_label(&inc.peer, 26));
    if show_account_label && !inc.account_label.is_empty() {
        header.push_str(&format!(" · {}", compact_label(&inc.account_label, 14)));
    }
    items.push(
        StandardItem {
            label: header,
            enabled: false,
            ..Default::default()
        }
        .into(),
    );

    let ans_acc = inc.account_id.clone();
    let ans_cid = inc.call_id.clone();
    items.push(
        StandardItem {
            label: "Answer Call".to_string(),
            activate: Box::new(move |this: &mut SniTrayModel| {
                this.push_action(TrayAction::AnswerCall {
                    account_id: ans_acc.clone(),
                    call_id: ans_cid.clone(),
                });
            }),
            ..Default::default()
        }
        .into(),
    );

    let dec_acc = inc.account_id.clone();
    let dec_cid = inc.call_id.clone();
    items.push(
        StandardItem {
            label: "Decline Call".to_string(),
            disposition: Disposition::Alert,
            activate: Box::new(move |this: &mut SniTrayModel| {
                this.push_action(TrayAction::HangupCall {
                    account_id: dec_acc.clone(),
                    call_id: dec_cid.clone(),
                });
            }),
            ..Default::default()
        }
        .into(),
    );
}

fn push_active_call_items(
    items: &mut Vec<MenuItem<SniTrayModel>>,
    call: &TrayCallSummary,
    muted: bool,
) {
    let peer = compact_label(&call.peer, 26);
    let header = match call.phase {
        TrayCallPhase::OutboundRinging => format!("Calling · {peer}"),
        TrayCallPhase::Active => format!("In Call · {peer}"),
        TrayCallPhase::OnHold {
            local_hold: true, ..
        } => format!("On Hold · {peer}"),
        TrayCallPhase::OnHold {
            local_hold: false, ..
        } => format!("Held by Peer · {peer}"),
        TrayCallPhase::Incoming => format!("Incoming · {peer}"),
    };
    items.push(
        StandardItem {
            label: header,
            enabled: false,
            ..Default::default()
        }
        .into(),
    );

    items.push(
        CheckmarkItem {
            label: "Mute Microphone".to_string(),
            checked: muted,
            activate: Box::new(move |this: &mut SniTrayModel| {
                this.push_action(TrayAction::SetMuted(!muted));
            }),
            ..Default::default()
        }
        .into(),
    );

    if matches!(
        call.phase,
        TrayCallPhase::Active | TrayCallPhase::OnHold { .. }
    ) {
        let local_hold = matches!(
            call.phase,
            TrayCallPhase::OnHold {
                local_hold: true,
                ..
            }
        );
        let hold_acc = call.account_id.clone();
        let hold_cid = call.call_id.clone();
        items.push(
            CheckmarkItem {
                label: "Hold Call".to_string(),
                checked: local_hold,
                activate: Box::new(move |this: &mut SniTrayModel| {
                    this.push_action(TrayAction::SetCallHold {
                        account_id: hold_acc.clone(),
                        call_id: hold_cid.clone(),
                        hold: !local_hold,
                    });
                }),
                ..Default::default()
            }
            .into(),
        );
    }

    let end_label = if call.phase == TrayCallPhase::OutboundRinging {
        "Cancel Call"
    } else {
        "End Call"
    };
    let end_acc = call.account_id.clone();
    let end_cid = call.call_id.clone();
    items.push(
        StandardItem {
            label: end_label.to_string(),
            disposition: Disposition::Alert,
            activate: Box::new(move |this: &mut SniTrayModel| {
                this.push_action(TrayAction::HangupCall {
                    account_id: end_acc.clone(),
                    call_id: end_cid.clone(),
                });
            }),
            ..Default::default()
        }
        .into(),
    );
}

fn escape_dbusmenu_label(raw: &str) -> String {
    raw.replace('_', "__")
}

fn compact_label(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return escape_dbusmenu_label(trimmed);
    }
    let take = max_chars.saturating_sub(1);
    let mut out: String = trimmed.chars().take(take).collect();
    out.push('…');
    escape_dbusmenu_label(&out)
}

/// Production Linux `StatusNotifierItem` tray backend for Ubuntu AppIndicator, KDE, XFCE, and Waybar.
pub struct LinuxTrayBackend {
    handle: Handle<SniTrayModel>,
    last_state: Arc<Mutex<TrayState>>,
    actions: Arc<Mutex<VecDeque<TrayAction>>>,
    watcher_available: Arc<AtomicBool>,
    stop_watcher: Arc<AtomicBool>,
}

impl Default for LinuxTrayBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxTrayBackend {
    pub fn new() -> Self {
        let actions = Arc::new(Mutex::new(VecDeque::new()));
        let model = SniTrayModel {
            state: TrayState::default(),
            anim_tick: 0,
            actions: Arc::clone(&actions),
        };
        let service = TrayService::new(model);
        let handle = service.handle();

        let _ = thread::Builder::new()
            .name("bmphone-sni-tray".to_string())
            .spawn(move || {
                let _ = service.run();
            });

        let last_state = Arc::new(Mutex::new(TrayState::default()));
        let watcher_available = Arc::new(AtomicBool::new(has_status_notifier_watcher()));
        let stop_watcher = Arc::new(AtomicBool::new(false));
        let watcher_flag = Arc::clone(&watcher_available);
        let watcher_stop = Arc::clone(&stop_watcher);
        let state_for_worker = Arc::clone(&last_state);
        let handle_for_worker = handle.clone();
        let _ = thread::Builder::new()
            .name("bmphone-sni-watcher".to_string())
            .spawn(move || {
                while !watcher_stop.load(Ordering::Acquire) {
                    for step in 0..12u8 {
                        if watcher_stop.load(Ordering::Acquire) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(250));
                        let (needs_anim, is_ringing) = {
                            let guard = state_for_worker.lock().unwrap_or_else(|e| e.into_inner());
                            let anim = tray_state_needs_animation(&guard);
                            let ringing = anim
                                && guard.calls.iter().any(|c| {
                                    matches!(
                                        c.phase,
                                        TrayCallPhase::Incoming | TrayCallPhase::OutboundRinging
                                    )
                                });
                            (anim, ringing)
                        };
                        if needs_anim {
                            if !is_ringing {
                                handle_for_worker.update(|tray| {
                                    tray.anim_tick = (tray.anim_tick + 1) % 12;
                                });
                            } else if step.is_multiple_of(2) {
                                handle_for_worker.update(|tray| {
                                    tray.anim_tick = (tray.anim_tick + 2) % 4;
                                });
                            }
                        }
                    }
                    watcher_flag.store(has_status_notifier_watcher(), Ordering::Release);
                }
            });

        Self {
            handle,
            last_state,
            actions,
            watcher_available,
            stop_watcher,
        }
    }
}

impl TrayBackend for LinuxTrayBackend {
    fn is_available(&self) -> bool {
        self.watcher_available.load(Ordering::Acquire)
    }

    fn update_state(&self, state: &TrayState) {
        let reset_tick = {
            let mut prev = self.last_state.lock().unwrap_or_else(|e| e.into_inner());
            if &*prev == state {
                return;
            }
            let phase_changed = primary_call_phase(&prev) != primary_call_phase(state);
            *prev = state.clone();
            !tray_state_needs_animation(state) || phase_changed
        };
        let cloned = state.clone();
        self.handle.update(move |tray| {
            tray.state = cloned;
            if reset_tick {
                tray.anim_tick = 0;
            }
        });
    }

    fn poll_action(&self) -> Option<TrayAction> {
        self.actions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
    }
}

impl Drop for LinuxTrayBackend {
    fn drop(&mut self) {
        self.stop_watcher.store(true, Ordering::Release);
        self.handle.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::{TrayAccountStatus, TrayAccountSummary};
    use crate::icon::{
        BRAND_BLUE_M_RGBA, BRAND_ORANGE_B_RGBA, TRAY_DIM_GRAY_RGBA, TRAY_ERROR_RED_RGBA,
        TRAY_HOLD_AMBER_RGBA, TRAY_ONLINE_GREEN_RGBA,
    };

    fn sample_accounts(count: usize) -> Vec<TrayAccountSummary> {
        (0..count)
            .map(|idx| TrayAccountSummary {
                id: format!("acc-{idx}"),
                label: format!("Line_{idx}"),
                username: format!("ext_10{idx}"),
                status: TrayAccountStatus::Online,
                is_active_outbound: idx == 0,
            })
            .collect()
    }

    #[test]
    fn tray_badge_colors_sync_with_header_and_distinguish_call_from_dnd() {
        let online = TrayState {
            online_accounts: 1,
            total_enabled_accounts: 1,
            ..Default::default()
        };
        let v_on = resolve_tray_handset_visual(&online, 0);
        assert_eq!(v_on.handset_color, TRAY_ONLINE_GREEN_RGBA);
        assert!(!v_on.handset_filled);
        assert_eq!(v_on.badge_dot, None);

        let online_missed = TrayState {
            unread_missed_calls: 1,
            ..online.clone()
        };
        assert_eq!(
            resolve_tray_handset_visual(&online_missed, 0).badge_dot,
            Some(BRAND_ORANGE_B_RGBA)
        );

        let dnd = TrayState {
            do_not_disturb: true,
            online_accounts: 1,
            total_enabled_accounts: 1,
            ..Default::default()
        };
        assert_eq!(
            resolve_tray_handset_visual(&dnd, 0).handset_color,
            BRAND_BLUE_M_RGBA
        );

        let err = TrayState {
            has_error: true,
            do_not_disturb: true,
            online_accounts: 1,
            total_enabled_accounts: 2,
            ..Default::default()
        };
        assert_eq!(
            resolve_tray_handset_visual(&err, 0).handset_color,
            TRAY_ERROR_RED_RGBA
        );

        let reg = TrayState {
            online_accounts: 0,
            total_enabled_accounts: 1,
            ..Default::default()
        };
        assert_eq!(
            resolve_tray_handset_visual(&reg, 0).handset_color,
            TRAY_DIM_GRAY_RGBA
        );
        assert_eq!(
            resolve_tray_handset_visual(&reg, 3).handset_color,
            TRAY_ONLINE_GREEN_RGBA
        );

        let in_call = TrayState {
            in_call: true,
            online_accounts: 1,
            total_enabled_accounts: 1,
            ..Default::default()
        };
        let v_call = resolve_tray_handset_visual(&in_call, 0);
        assert_eq!(v_call.handset_color, BRAND_ORANGE_B_RGBA);
        assert!(v_call.handset_filled);
        assert_eq!(v_call.badge_dot, Some(BRAND_BLUE_M_RGBA));

        let muted_call = TrayState {
            muted: true,
            ..in_call.clone()
        };
        assert_eq!(
            resolve_tray_handset_visual(&muted_call, 0).badge_dot,
            Some(TRAY_ERROR_RED_RGBA)
        );

        let incoming = TrayState {
            online_accounts: 1,
            total_enabled_accounts: 1,
            calls: vec![TrayCallSummary {
                account_id: "a1".into(),
                account_label: "Line".into(),
                call_id: "c1".into(),
                peer: "100".into(),
                phase: TrayCallPhase::Incoming,
                is_focused: true,
            }],
            ..Default::default()
        };
        assert!(resolve_tray_handset_visual(&incoming, 0).handset_filled);
        assert_eq!(
            resolve_tray_handset_visual(&incoming, 0).badge_dot,
            Some(BRAND_BLUE_M_RGBA)
        );
        assert!(!resolve_tray_handset_visual(&incoming, 2).handset_filled);
        assert_eq!(resolve_tray_handset_visual(&incoming, 2).badge_dot, None);

        let hold = TrayState {
            online_accounts: 1,
            total_enabled_accounts: 1,
            calls: vec![TrayCallSummary {
                account_id: "a1".into(),
                account_label: "Line".into(),
                call_id: "c1".into(),
                peer: "100".into(),
                phase: TrayCallPhase::OnHold {
                    local_hold: true,
                    remote_hold: false,
                },
                is_focused: true,
            }],
            ..Default::default()
        };
        let v_hold = resolve_tray_handset_visual(&hold, 0);
        assert_eq!(v_hold.handset_color, TRAY_HOLD_AMBER_RGBA);
        assert!(v_hold.handset_filled);
        assert_eq!(v_hold.badge_dot, Some(TRAY_HOLD_AMBER_RGBA));

        let model = SniTrayModel {
            state: in_call,
            anim_tick: 0,
            actions: Arc::new(Mutex::new(VecDeque::new())),
        };
        assert_eq!(model.status(), Status::Active);
        assert_eq!(
            model
                .icon_pixmap()
                .into_iter()
                .map(|i| (i.width, i.height, i.data))
                .collect::<Vec<_>>(),
            model
                .attention_icon_pixmap()
                .into_iter()
                .map(|i| (i.width, i.height, i.data))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn dbusmenu_escapes_underscores_without_stripping_text() {
        assert_eq!(escape_dbusmenu_label("support_line_1"), "support__line__1");
        let truncated = compact_label("very_long_sip_account_name_12345", 12);
        assert!(truncated.contains("__"));
        assert!(truncated.ends_with('…'));
    }

    #[test]
    fn menu_adapts_line_switcher_for_flat_vs_submenu_and_dispatches_actions() {
        let mut flat_model = SniTrayModel {
            state: TrayState {
                active_outbound_label: "Line_0 (ext_100)".to_string(),
                online_accounts: 3,
                total_enabled_accounts: 3,
                unread_missed_calls: 2,
                unread_voicemails: 1,
                accounts: sample_accounts(3),
                ..Default::default()
            },
            anim_tick: 0,
            actions: Arc::new(Mutex::new(VecDeque::new())),
        };
        let flat_menu = flat_model.menu();
        assert!(!flat_menu
            .iter()
            .any(|item| matches!(item, MenuItem::RadioGroup(_))));
        assert!(!flat_menu
            .iter()
            .any(|item| matches!(item, MenuItem::SubMenu(_))));

        let mut line_labels = Vec::new();
        for item in flat_menu {
            if let MenuItem::Standard(s) = item {
                if s.label.starts_with("◉  ") || s.label.starts_with("○  ") {
                    line_labels.push(s.label.clone());
                }
                if s.label == "Show bmphone"
                    || s.label == "Missed Calls (2)"
                    || s.label.starts_with("○  Line__1")
                {
                    (s.activate)(&mut flat_model);
                }
            }
        }
        assert_eq!(line_labels.len(), 3);
        assert!(line_labels[0].starts_with("◉  Line__0"));
        assert!(line_labels[1].starts_with("○  Line__1"));
        assert!(line_labels[2].starts_with("○  Line__2"));

        let queued: Vec<_> = flat_model.actions.lock().unwrap().iter().cloned().collect();
        assert_eq!(
            queued,
            vec![
                TrayAction::ShowWindow,
                TrayAction::ShowMissedCalls,
                TrayAction::SelectOutboundAccount("acc-1".to_string()),
            ]
        );

        let five_model = SniTrayModel {
            state: TrayState {
                active_outbound_label: "Line_0 (ext_100)".to_string(),
                online_accounts: 5,
                total_enabled_accounts: 5,
                accounts: sample_accounts(5),
                ..Default::default()
            },
            anim_tick: 0,
            actions: Arc::new(Mutex::new(VecDeque::new())),
        };
        let sub_menu = five_model.menu();
        assert!(!sub_menu
            .iter()
            .any(|item| matches!(item, MenuItem::RadioGroup(_))));
        assert!(sub_menu.iter().any(|item| matches!(
            item,
            MenuItem::SubMenu(SubMenu { label, submenu, .. })
                if label.starts_with("Outbound:") && submenu.len() == 5
        )));
    }

    #[test]
    fn menu_includes_contextual_call_controls_for_incoming_and_active_calls() {
        let mut model = SniTrayModel {
            state: TrayState {
                in_call: true,
                muted: true,
                online_accounts: 1,
                total_enabled_accounts: 1,
                accounts: sample_accounts(1),
                calls: vec![
                    TrayCallSummary {
                        account_id: "acc-0".to_string(),
                        account_label: "Line_0".to_string(),
                        call_id: "call-inc".to_string(),
                        peer: "Alice_Test".to_string(),
                        phase: TrayCallPhase::Incoming,
                        is_focused: false,
                    },
                    TrayCallSummary {
                        account_id: "acc-0".to_string(),
                        account_label: "Line_0".to_string(),
                        call_id: "call-act".to_string(),
                        peer: "Bob_Support".to_string(),
                        phase: TrayCallPhase::OnHold {
                            local_hold: true,
                            remote_hold: false,
                        },
                        is_focused: true,
                    },
                ],
                ..Default::default()
            },
            anim_tick: 0,
            actions: Arc::new(Mutex::new(VecDeque::new())),
        };
        let menu = model.menu();
        let mut labels: Vec<String> = Vec::new();
        for item in menu {
            match item {
                MenuItem::Standard(s) => {
                    labels.push(s.label.clone());
                    if s.label == "Answer Call" {
                        (s.activate)(&mut model);
                    }
                }
                MenuItem::Checkmark(c) => {
                    labels.push(format!("{}:{}", c.label, c.checked));
                    if c.label == "Hold Call" {
                        (c.activate)(&mut model);
                    }
                }
                _ => {}
            }
        }
        assert!(labels.iter().any(|l| l == "Incoming: Alice__Test"));
        assert!(labels.iter().any(|l| l == "On Hold · Bob__Support"));
        assert!(labels.iter().any(|l| l == "Mute Microphone:true"));
        assert!(labels.iter().any(|l| l == "Hold Call:true"));
        assert!(labels.iter().any(|l| l == "End Call"));

        let actions: Vec<_> = model.actions.lock().unwrap().iter().cloned().collect();
        assert_eq!(
            actions,
            vec![
                TrayAction::AnswerCall {
                    account_id: "acc-0".to_string(),
                    call_id: "call-inc".to_string(),
                },
                TrayAction::SetCallHold {
                    account_id: "acc-0".to_string(),
                    call_id: "call-act".to_string(),
                    hold: false,
                },
            ]
        );
    }
}
