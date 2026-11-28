//! MODULE_CONTRACT: Linux `StatusNotifierItem` + `com.canonical.dbusmenu` system tray backend (`LinuxTrayBackend`) powered by `ksni` with live ARGB32 status badge synthesis.
//! INVARIANTS: `#![forbid(unsafe_code)]`; checks `has_status_notifier_watcher` dynamically so vanilla GNOME without tray extensions gracefully reports `is_available() == false`; spawns `ksni` in a panic-free named background thread.
//! SAFETY_AND_RT: Non-blocking `update_state` (change-deduplicated) and `poll_action` queue; zero blocking D-Bus calls on UI render threads.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ksni::menu::{CheckmarkItem, MenuItem, StandardItem};
use ksni::{Category, Handle, Icon, Status, ToolTip, Tray, TrayService};

use crate::desktop::{TrayAction, TrayBackend, TrayState};
use crate::linux_dbus::has_status_notifier_watcher;

/// Tray status badge RGB colors synchronized with `GnomeYaruPalette` status tokens.
const TRAY_IN_CALL_RGB: (u8, u8, u8) = (98, 160, 234);
const TRAY_ALERT_RGB: (u8, u8, u8) = (198, 46, 36);
const TRAY_ONLINE_RGB: (u8, u8, u8) = (46, 194, 126);
const TRAY_REGISTERING_RGB: (u8, u8, u8) = (245, 194, 17);
const TRAY_OFFLINE_RGB: (u8, u8, u8) = (158, 157, 154);

struct SniTrayModel {
    state: TrayState,
    actions: Arc<Mutex<VecDeque<TrayAction>>>,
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
        if self.state.in_call || self.state.has_error {
            Status::NeedsAttention
        } else {
            Status::Active
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.actions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(TrayAction::ShowWindow);
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        let (r, g, b) = if self.state.in_call {
            TRAY_IN_CALL_RGB
        } else if self.state.do_not_disturb || self.state.has_error {
            TRAY_ALERT_RGB
        } else if self.state.online_accounts > 0 {
            TRAY_ONLINE_RGB
        } else if self.state.total_enabled_accounts > 0 {
            TRAY_REGISTERING_RGB
        } else {
            TRAY_OFFLINE_RGB
        };
        vec![
            build_argb32_badge_icon(24, r, g, b),
            build_argb32_badge_icon(48, r, g, b),
        ]
    }

    fn tool_tip(&self) -> ToolTip {
        let mut subtitle = if self.state.do_not_disturb {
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
        if !self.state.do_not_disturb && self.state.unread_voicemails > 0 {
            subtitle.push_str(&format!(" · {} voicemail", self.state.unread_voicemails));
        }
        ToolTip {
            icon_name: String::new(),
            icon_pixmap: Vec::new(),
            title: "bmphone".to_string(),
            description: subtitle,
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let status_label = if self.state.do_not_disturb {
            format!("{} — Do Not Disturb", self.state.active_outbound_label)
        } else if self.state.total_enabled_accounts == 0 {
            "bmphone — Offline".to_string()
        } else {
            format!(
                "{} ({}/{} online)",
                self.state.active_outbound_label,
                self.state.online_accounts,
                self.state.total_enabled_accounts
            )
        };

        let mut items = vec![
            StandardItem {
                label: status_label,
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Show Window".to_string(),
                activate: Box::new(|this: &mut Self| {
                    this.actions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push_back(TrayAction::ShowWindow);
                }),
                ..Default::default()
            }
            .into(),
        ];

        if self.state.unread_voicemails > 0 {
            items.push(
                StandardItem {
                    label: format!("Call Voicemail ({})", self.state.unread_voicemails),
                    activate: Box::new(|this: &mut Self| {
                        this.actions
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push_back(TrayAction::CallVoicemail);
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }

        items.extend([
            CheckmarkItem {
                label: "Do Not Disturb".to_string(),
                checked: self.state.do_not_disturb,
                activate: Box::new(|this: &mut Self| {
                    this.actions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push_back(TrayAction::ToggleDoNotDisturb);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit bmphone".to_string(),
                activate: Box::new(|this: &mut Self| {
                    this.actions
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push_back(TrayAction::QuitApplication);
                }),
                ..Default::default()
            }
            .into(),
        ]);

        items
    }
}

/// Production Linux `StatusNotifierItem` tray backend for Ubuntu AppIndicator, KDE, XFCE, and Waybar.
pub struct LinuxTrayBackend {
    handle: Handle<SniTrayModel>,
    last_state: Mutex<TrayState>,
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
            actions: Arc::clone(&actions),
        };
        let service = TrayService::new(model);
        let handle = service.handle();

        let _ = thread::Builder::new()
            .name("bmphone-sni-tray".to_string())
            .spawn(move || {
                let _ = service.run();
            });

        let watcher_available = Arc::new(AtomicBool::new(has_status_notifier_watcher()));
        let stop_watcher = Arc::new(AtomicBool::new(false));
        let watcher_flag = Arc::clone(&watcher_available);
        let watcher_stop = Arc::clone(&stop_watcher);
        let _ = thread::Builder::new()
            .name("bmphone-sni-watcher".to_string())
            .spawn(move || {
                while !watcher_stop.load(Ordering::Acquire) {
                    for _ in 0..12 {
                        if watcher_stop.load(Ordering::Acquire) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(250));
                    }
                    watcher_flag.store(has_status_notifier_watcher(), Ordering::Release);
                }
            });

        Self {
            handle,
            last_state: Mutex::new(TrayState::default()),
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
        {
            let mut prev = self.last_state.lock().unwrap_or_else(|e| e.into_inner());
            if &*prev == state {
                return;
            }
            *prev = state.clone();
        }
        let cloned = state.clone();
        self.handle.update(move |tray| {
            tray.state = cloned;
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

/// Synthesizes a clean ARGB32 (network byte order `[A, R, G, B]`) circular status badge icon.
fn build_argb32_badge_icon(side: i32, r: u8, g: u8, b: u8) -> Icon {
    let s = side.max(16) as usize;
    let center = (s as f32) * 0.5;
    let outer_r = center - 1.5;
    let mut data = vec![0u8; s * s * 4];

    for y in 0..s {
        for x in 0..s {
            let dx = (x as f32 + 0.5) - center;
            let dy = (y as f32 + 0.5) - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = (y * s + x) * 4;
            if dist <= outer_r {
                let alpha = ((outer_r - dist) * 255.0).clamp(0.0, 255.0) as u8;
                let inner_dot = dist <= outer_r * 0.34;
                data[idx] = alpha;
                if inner_dot {
                    data[idx + 1] = 255;
                    data[idx + 2] = 255;
                    data[idx + 3] = 255;
                } else {
                    data[idx + 1] = r;
                    data[idx + 2] = g;
                    data[idx + 3] = b;
                }
            }
        }
    }

    Icon {
        width: s as i32,
        height: s as i32,
        data,
    }
}
