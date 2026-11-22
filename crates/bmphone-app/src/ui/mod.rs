//! MODULE_CONTRACT: Top-level `BmphoneApp` state shell, `eframe::App` frame loop, section cross-fade router, UI zoom/scale controller, and 8-direction frameless window resize grips.
//! INVARIANTS: `#![forbid(unsafe_code)]`; `eframe::App::update` never performs blocking network, disk, or keyring I/O directly—all mutations dispatch typed `UiCommand` intents to `PhoneController`; background visualizer paints exclusively on the active call screen.
//! SAFETY_AND_RT: Immediate-mode rendering over immutable `AppStateSnapshot`; background D-Bus/SIP wakeups unhide and focus the window cleanly across Wayland and X11.

mod call_view;
mod contacts_view;
mod dialpad_view;
mod header;
mod recents_view;
mod settings_view;

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bmphone_core::{
    AccountId, AppStateSnapshot, CodecChoice, ContactId, DtmfMode, InstanceWakeEvent,
    LastCallOutcome, LogLevel, PhoneController, RecentsFilter, SingleInstanceHandle,
    SipTransportKind, SrtpPolicy, TerminalCallState, ThemeDetector, ThemeMode,
    TransferProgressState, UiCommand, MAX_UI_SCALE, MIN_UI_SCALE,
};
use egui::{
    CornerRadius, CursorIcon, Frame, Id, LayerId, Margin, Order, ResizeDirection, Stroke,
    StrokeKind, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::{
    bottom_nav_bar, confirm_modal, floating_toast_overlay, ConfirmModalOutcome, ToastKind,
};
use crate::theme::{apply_gnome_yaru_theme, GnomeYaruPalette, TOKENS};
use crate::ui::call_view::compute_post_call_duration_secs;
use crate::visualizer::{paint_background_visualizer, VisualizerMotionState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PrimaryTab {
    Contacts,
    Dialpad,
    Recents,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsSection {
    Accounts,
    Audio,
    Logs,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ContactDraft {
    pub(super) editing_id: Option<ContactId>,
    pub(super) display_name: String,
    pub(super) target: String,
    pub(super) preferred_account: Option<AccountId>,
}

#[derive(Debug, Clone)]
pub(super) struct AccountDraft {
    pub(super) editing_id: Option<AccountId>,
    pub(super) label: String,
    pub(super) display_name: String,
    pub(super) username: String,
    pub(super) password: String,
    pub(super) domain: String,
    pub(super) registrar_host: String,
    pub(super) registrar_port: String,
    pub(super) transport: SipTransportKind,
    pub(super) srtp_policy: SrtpPolicy,
    pub(super) allow_lab_cleartext_sdes: bool,
    pub(super) tls_accept_invalid_certs: bool,
    pub(super) tls_server_name: String,
    pub(super) tls_ca_cert_pem: Option<String>,
    pub(super) expires_secs: u32,
    pub(super) dtmf_mode: DtmfMode,
    pub(super) preferred_codecs: Vec<CodecChoice>,
    pub(super) enabled: bool,
    pub(super) do_not_disturb: bool,
}

impl Default for AccountDraft {
    fn default() -> Self {
        Self {
            editing_id: None,
            label: String::new(),
            display_name: String::new(),
            username: String::new(),
            password: String::new(),
            domain: String::new(),
            registrar_host: String::new(),
            registrar_port: "5060".to_string(),
            transport: SipTransportKind::Udp,
            srtp_policy: SrtpPolicy::Disabled,
            allow_lab_cleartext_sdes: false,
            tls_accept_invalid_certs: false,
            tls_server_name: String::new(),
            tls_ca_cert_pem: None,
            expires_secs: 300,
            dtmf_mode: DtmfMode::Rfc4733,
            preferred_codecs: CodecChoice::default_priority(),
            enabled: true,
            do_not_disturb: false,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum PendingConfirm {
    DeleteContact {
        contact_id: ContactId,
        title: String,
        target: String,
    },
    RemoveAccount {
        account_id: AccountId,
        label: String,
        aor: String,
    },
    ClearRecents {
        count: usize,
    },
}

#[derive(Debug, Clone)]
pub(super) struct ActiveToast {
    pub kind: ToastKind,
    pub title: String,
    pub detail: Option<String>,
    pub shown_at_ms: u64,
    pub duration_ms: u64,
}

/// Top-level `eframe::App` state for the compact frameless `bmphone` desktop window.
pub struct BmphoneApp {
    pub(super) controller: PhoneController,
    theme_detector: Arc<dyn ThemeDetector>,
    single_instance: SingleInstanceHandle,
    applied_theme: Option<ThemeMode>,
    pub(super) palette: GnomeYaruPalette,
    pub(super) tab: PrimaryTab,
    pub(super) settings_section: SettingsSection,
    was_in_audio_settings: bool,
    pub(super) header_menu_open: bool,
    pub(super) dismiss_call_overlay: bool,
    pub(super) show_incall_dtmf: bool,
    pub(super) show_incall_transfer: bool,
    pub(super) show_transfer_keypad: bool,
    pub(super) transfer_target: String,
    pub(super) search_or_uri: String,
    pub(super) dialpad_input: String,
    pub(super) recents_filter: RecentsFilter,
    pub(super) recents_missed_cache_ptr: usize,
    pub(super) recents_missed_indices: Vec<usize>,
    pub(super) contact_form_open: bool,
    pub(super) contact_draft: ContactDraft,
    pub(super) account_form_open: bool,
    pub(super) account_draft: AccountDraft,
    pub(super) log_level_filter: LogLevel,
    call_vis_motion: VisualizerMotionState,
    pub(super) header_pill_rect: Option<egui::Rect>,
    pub(super) confirm_modal: Option<PendingConfirm>,
    post_call_seen_seq: u64,
    post_call_shown_at: f64,
    transfer_seen_seq: u64,
    last_primary_view_key: u8,
    primary_fade_start: Option<f64>,
    pub(super) last_settings_section: SettingsSection,
    pub(super) settings_fade_start: Option<f64>,
    applied_ui_scale: f32,
    pending_viewport_rescale: Option<Vec2>,
    pub(super) active_toast: Option<ActiveToast>,
    last_dispatch_ms: u64,
    pub(super) allow_close_now: bool,
}

impl BmphoneApp {
    pub fn new(
        ctx: &egui::Context,
        controller: PhoneController,
        theme_detector: Arc<dyn ThemeDetector>,
        single_instance: SingleInstanceHandle,
    ) -> Self {
        let initial_mode = theme_detector.current_theme();
        let palette = apply_gnome_yaru_theme(ctx, initial_mode);
        let initial_scale = controller
            .snapshot()
            .preferences
            .ui_scale
            .clamp(MIN_UI_SCALE, MAX_UI_SCALE);
        Self {
            controller,
            theme_detector,
            single_instance,
            applied_theme: Some(initial_mode),
            palette,
            tab: PrimaryTab::Contacts,
            settings_section: SettingsSection::Accounts,
            was_in_audio_settings: false,
            header_menu_open: false,
            dismiss_call_overlay: false,
            show_incall_dtmf: false,
            show_incall_transfer: false,
            show_transfer_keypad: false,
            transfer_target: String::new(),
            search_or_uri: String::new(),
            dialpad_input: String::new(),
            recents_filter: RecentsFilter::All,
            recents_missed_cache_ptr: 0,
            recents_missed_indices: Vec::new(),
            contact_form_open: false,
            contact_draft: ContactDraft::default(),
            account_form_open: false,
            account_draft: AccountDraft::default(),
            log_level_filter: LogLevel::Info,
            call_vis_motion: VisualizerMotionState::default(),
            header_pill_rect: None,
            confirm_modal: None,
            post_call_seen_seq: 0,
            post_call_shown_at: 0.0,
            transfer_seen_seq: 0,
            last_primary_view_key: 0,
            primary_fade_start: None,
            last_settings_section: SettingsSection::Accounts,
            settings_fade_start: None,
            applied_ui_scale: initial_scale,
            pending_viewport_rescale: None,
            active_toast: None,
            last_dispatch_ms: 0,
            allow_close_now: false,
        }
    }

    pub(super) fn push_toast(
        &mut self,
        kind: ToastKind,
        title: impl Into<String>,
        detail: Option<String>,
    ) {
        let duration_ms = match kind {
            ToastKind::Error => 4200,
            ToastKind::Warning | ToastKind::Info => 3000,
            ToastKind::Success => 2600,
        };
        self.active_toast = Some(ActiveToast {
            kind,
            title: title.into(),
            detail,
            shown_at_ms: now_ms(),
            duration_ms,
        });
    }

    fn apply_or_sync_ui_scale(&mut self, ctx: &egui::Context, snap: &AppStateSnapshot) {
        if let Some(logical_sz) = self.pending_viewport_rescale.take() {
            if (ctx.zoom_factor() - self.applied_ui_scale).abs() < 0.02 {
                ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(Vec2::new(384.0, 560.0)));
                ctx.send_viewport_cmd(egui::ViewportCommand::MaxInnerSize(Vec2::new(
                    840.0, 1280.0,
                )));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(
                    logical_sz.x.clamp(384.0, 840.0),
                    logical_sz.y.clamp(560.0, 1280.0),
                )));
            } else {
                self.pending_viewport_rescale = Some(logical_sz);
            }
        }

        let ctrl_wheel = ctx.input(|i| {
            if i.modifiers.ctrl || i.modifiers.command {
                i.smooth_scroll_delta.y
            } else {
                0.0
            }
        });
        if ctrl_wheel.abs() > 4.0 {
            let step = if ctrl_wheel > 0.0 { 0.05 } else { -0.05 };
            let next = (self.applied_ui_scale + step).clamp(MIN_UI_SCALE, MAX_UI_SCALE);
            let rounded = (next * 100.0).round() / 100.0;
            if (rounded - self.applied_ui_scale).abs() > 0.005 {
                self.pending_viewport_rescale = Some(ctx.screen_rect().size());
                self.applied_ui_scale = rounded;
                ctx.set_zoom_factor(rounded);
                self.dispatch(UiCommand::SetUiScale { scale: rounded });
                return;
            }
        }

        let ctx_zoom = ctx.zoom_factor();
        if self.pending_viewport_rescale.is_none()
            && (ctx_zoom - self.applied_ui_scale).abs() > 0.015
        {
            let clamped = (ctx_zoom.clamp(MIN_UI_SCALE, MAX_UI_SCALE) * 100.0).round() / 100.0;
            self.pending_viewport_rescale = Some(ctx.screen_rect().size());
            self.applied_ui_scale = clamped;
            ctx.set_zoom_factor(clamped);
            self.dispatch(UiCommand::SetUiScale { scale: clamped });
            return;
        }

        let target = snap.preferences.ui_scale.clamp(MIN_UI_SCALE, MAX_UI_SCALE);
        if (target - self.applied_ui_scale).abs() > 0.005 {
            self.pending_viewport_rescale = Some(ctx.screen_rect().size());
            self.applied_ui_scale = target;
            ctx.set_zoom_factor(target);
        }
    }

    pub(super) fn dispatch(&mut self, cmd: UiCommand) {
        self.last_dispatch_ms = now_ms();
        match self.controller.handle_command(cmd) {
            Ok(Some(saved_path)) => {
                self.push_toast(
                    ToastKind::Success,
                    "Saved Black-Box JSON",
                    Some(saved_path.display().to_string()),
                );
            }
            Ok(None) => {}
            Err(err) => {
                self.push_toast(ToastKind::Error, err.to_string(), None);
            }
        }
    }

    fn raise_and_focus_window(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    pub(super) fn handle_close_action(&mut self, ctx: &egui::Context, snap: &AppStateSnapshot) {
        if snap.preferences.close_to_tray && snap.tray_available {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else {
            self.allow_close_now = true;
            let _ = self.controller.handle_command(UiCommand::Shutdown);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn render_confirm_modal_overlay(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.confirm_modal.clone() else {
            return;
        };
        let (title, detail, confirm_label) = match &pending {
            PendingConfirm::DeleteContact { title, target, .. } => (
                "Delete Contact?",
                format!("{title} ({target})"),
                format!("{}  Delete", ph::TRASH),
            ),
            PendingConfirm::RemoveAccount { label, aor, .. } => (
                "Remove SIP Line?",
                format!("{label} ({aor})"),
                format!("{}  Remove", ph::TRASH),
            ),
            PendingConfirm::ClearRecents { count } => (
                "Clear Call History?",
                format!("Remove {count} recent call entries?"),
                format!("{}  Clear", ph::TRASH),
            ),
        };

        match confirm_modal(ctx, &self.palette, title, &detail, &confirm_label) {
            ConfirmModalOutcome::Confirmed => {
                self.confirm_modal = None;
                match pending {
                    PendingConfirm::DeleteContact { contact_id, .. } => {
                        self.dispatch(UiCommand::DeleteContact { contact_id });
                    }
                    PendingConfirm::RemoveAccount { account_id, .. } => {
                        self.dispatch(UiCommand::RemoveAccount { account_id });
                    }
                    PendingConfirm::ClearRecents { .. } => {
                        self.dispatch(UiCommand::ClearRecents);
                    }
                }
            }
            ConfirmModalOutcome::Cancelled => {
                self.confirm_modal = None;
            }
            ConfirmModalOutcome::Open => {}
        }
    }
}

impl eframe::App for BmphoneApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let detected_theme = self.theme_detector.current_theme();
        if self.applied_theme != Some(detected_theme) {
            self.palette = apply_gnome_yaru_theme(ctx, detected_theme);
            self.applied_theme = Some(detected_theme);
        }

        while let Some(wake) = self.single_instance.poll_event() {
            match wake {
                InstanceWakeEvent::ShowWindow => {
                    self.raise_and_focus_window(ctx);
                }
                InstanceWakeEvent::DialUri(uri) => {
                    self.raise_and_focus_window(ctx);
                    self.dismiss_call_overlay = false;
                    self.dispatch(UiCommand::Dial {
                        account_id: None,
                        target: uri,
                    });
                }
            }
        }

        self.controller.tick();
        if self.controller.take_window_raise_request() {
            self.dismiss_call_overlay = false;
            self.raise_and_focus_window(ctx);
        }

        if self.controller.should_quit() {
            self.allow_close_now = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        let snap = self.controller.snapshot();
        self.apply_or_sync_ui_scale(ctx, &snap);
        if snap.active_calls.is_empty() {
            self.dismiss_call_overlay = false;
            self.show_incall_dtmf = false;
            self.show_incall_transfer = false;
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close_now {
            self.handle_close_action(ctx, &snap);
        }

        let in_audio_settings = (snap.active_calls.is_empty() || self.dismiss_call_overlay)
            && self.tab == PrimaryTab::Settings
            && self.settings_section == SettingsSection::Audio;
        if in_audio_settings != self.was_in_audio_settings {
            self.was_in_audio_settings = in_audio_settings;
            if in_audio_settings {
                self.dispatch(UiCommand::RefreshAudioDevices);
            }
            self.dispatch(UiCommand::SetAudioMonitorActive {
                active: in_audio_settings,
            });
        }

        let mut post_call_timing: Option<(LastCallOutcome, f32, f32)> = None;
        if let Some(outcome) = snap
            .last_call_outcome
            .as_ref()
            .filter(|o| now_ms().saturating_sub(o.ended_at_epoch_ms) < 8_000)
            .cloned()
        {
            if snap.active_calls.is_empty() {
                let now_t = ctx.input(|i| i.time);
                if outcome.seq != self.post_call_seen_seq {
                    self.post_call_seen_seq = outcome.seq;
                    self.post_call_shown_at = now_t;
                }
                let elapsed = (now_t - self.post_call_shown_at).max(0.0) as f32;
                let hold_secs = compute_post_call_duration_secs(outcome.state);
                if elapsed >= hold_secs {
                    self.dispatch(UiCommand::DismissLastCallOutcome);
                } else {
                    post_call_timing = Some((outcome, hold_secs, elapsed));
                }
            } else if outcome.seq != self.post_call_seen_seq {
                // A 2nd line failed while 1st line is still active (e.g. Consult call to invalid number):
                // surface it immediately as a top floating mini-toast!
                self.post_call_seen_seq = outcome.seq;
                let peer = outcome
                    .peer_display
                    .as_deref()
                    .unwrap_or(&outcome.peer_target);
                let (title, detail) = match outcome.state {
                    TerminalCallState::Busy => (
                        format!("Consult failed: {peer} is busy"),
                        Some(outcome.status_code.map_or_else(
                            || outcome.reason.clone(),
                            |c| format!("SIP {c} · Subscriber is on another call"),
                        )),
                    ),
                    TerminalCallState::NoAnswer => (
                        format!("Consult failed: {peer} did not answer"),
                        Some("SIP 408 · Request timed out".to_string()),
                    ),
                    TerminalCallState::Declined => (
                        format!("Consult declined by {peer}"),
                        Some("SIP 603 · Remote party rejected the call".to_string()),
                    ),
                    TerminalCallState::Unavailable => (
                        format!("Consult failed: {peer} not found"),
                        Some(outcome.status_code.map_or_else(
                            || outcome.reason.clone(),
                            |c| format!("SIP {c} · {}", outcome.reason),
                        )),
                    ),
                    TerminalCallState::Failed => (
                        format!("Consult call to {peer} failed"),
                        Some(outcome.status_code.map_or_else(
                            || outcome.reason.clone(),
                            |c| format!("SIP {c} · {}", outcome.reason),
                        )),
                    ),
                    TerminalCallState::Ended
                    | TerminalCallState::Cancelled
                    | TerminalCallState::Missed => (String::new(), None),
                };
                if !title.is_empty() {
                    self.push_toast(ToastKind::Error, title, detail);
                }
            }
        }
        let showing_post_call = post_call_timing.is_some();

        // Automatically surface new in-call Transfer progress/errors as a floating top mini-toast
        for line in &snap.active_calls {
            if let Some(ref xfer) = line.last_transfer_status {
                if xfer.seq > self.transfer_seen_seq {
                    self.transfer_seen_seq = xfer.seq;
                    let kind = match xfer.state {
                        TransferProgressState::Pending => ToastKind::Warning,
                        TransferProgressState::Ringing => ToastKind::Info,
                        TransferProgressState::Succeeded => ToastKind::Success,
                        TransferProgressState::Failed => ToastKind::Error,
                    };
                    self.push_toast(kind, xfer.summary.clone(), Some(xfer.detail.clone()));
                }
            }
        }

        let recent_dispatch = now_ms().saturating_sub(self.last_dispatch_ms) < 500;
        if recent_dispatch {
            ctx.request_repaint_after(Duration::from_millis(8));
        } else if !snap.active_calls.is_empty()
            || in_audio_settings
            || showing_post_call
            || self.active_toast.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        handle_window_resize_edges(ctx);
        let pal = self.palette;

        egui::TopBottomPanel::top("header-bar")
            .show_separator_line(true)
            .frame(
                Frame::new()
                    .fill(pal.bg_card)
                    .corner_radius(CornerRadius {
                        nw: TOKENS.window_radius,
                        ne: TOKENS.window_radius,
                        sw: 0,
                        se: 0,
                    })
                    .inner_margin(Margin::symmetric(14, 12)),
            )
            .show(ctx, |ui| {
                self.render_header_bar(ui, ctx, &snap);
            });

        egui::TopBottomPanel::bottom("bottom-switcher")
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(pal.bg_card)
                    .corner_radius(CornerRadius {
                        nw: 0,
                        ne: 0,
                        sw: TOKENS.window_radius,
                        se: TOKENS.window_radius,
                    })
                    .inner_margin(Margin::ZERO),
            )
            .show(ctx, |ui| {
                let contacts_label = if snap.active_calls.is_empty() {
                    format!("{} Contacts", ph::ADDRESS_BOOK)
                } else {
                    format!("{} Call / Contacts", ph::PHONE_CALL)
                };
                let recents_label = format!("{} Recents", ph::CLOCK_COUNTER_CLOCKWISE);
                let settings_label = format!("{} Settings", ph::GEAR_SIX);
                let active_nav = if (!snap.active_calls.is_empty() && !self.dismiss_call_overlay)
                    || showing_post_call
                    || self.tab == PrimaryTab::Dialpad
                {
                    PrimaryTab::Contacts
                } else {
                    self.tab
                };

                if let Some(next_tab) = bottom_nav_bar(
                    ui,
                    &pal,
                    &[
                        (PrimaryTab::Contacts, contacts_label.as_str()),
                        (PrimaryTab::Recents, recents_label.as_str()),
                        (PrimaryTab::Settings, settings_label.as_str()),
                    ],
                    active_nav,
                ) {
                    if showing_post_call {
                        self.dispatch(UiCommand::DismissLastCallOutcome);
                    }
                    if next_tab == PrimaryTab::Contacts && !snap.active_calls.is_empty() {
                        self.dismiss_call_overlay = false;
                    } else if !snap.active_calls.is_empty() {
                        self.dismiss_call_overlay = true;
                    }
                    self.tab = next_tab;
                }
            });

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(pal.bg_window)
                    .inner_margin(TOKENS.panel_margin),
            )
            .show(ctx, |ui| {
                let in_call_screen = !snap.active_calls.is_empty() && !self.dismiss_call_overlay;
                if in_call_screen {
                    let bg_rect = ui.clip_rect();
                    let t = ctx.input(|i| i.time);
                    paint_background_visualizer(
                        &ui.painter_at(bg_rect),
                        bg_rect,
                        t,
                        &snap.voice_vis,
                        &snap.preferences.audio.visualizer,
                        &mut self.call_vis_motion,
                        &pal,
                    );
                }

                let view_key: u8 = if in_call_screen {
                    4
                } else if showing_post_call {
                    5
                } else {
                    match self.tab {
                        PrimaryTab::Contacts => 0,
                        PrimaryTab::Dialpad => 1,
                        PrimaryTab::Recents => 2,
                        PrimaryTab::Settings => 3,
                    }
                };
                if view_key != self.last_primary_view_key {
                    self.last_primary_view_key = view_key;
                    self.primary_fade_start = Some(ctx.input(|i| i.time));
                }
                let view_alpha = compute_section_fade(ctx, &mut self.primary_fade_start);
                ui.set_opacity(view_alpha);

                if in_call_screen {
                    self.render_call_view(ui, ctx, &snap);
                } else if let Some((outcome, hold_secs, elapsed)) = post_call_timing {
                    self.render_post_call_activity(ui, &outcome, hold_secs, elapsed);
                } else {
                    match self.tab {
                        PrimaryTab::Contacts => self.render_contacts_tab(ui, &snap),
                        PrimaryTab::Dialpad => self.render_dialpad_tab(ui, &snap),
                        PrimaryTab::Recents => self.render_recents_tab(ui, &snap),
                        PrimaryTab::Settings => self.render_settings_tab(ui, ctx, &snap),
                    }
                }
            });

        // Floating web-app style mini toast overlay at the top of the window
        if let Some(toast) = self.active_toast.clone() {
            let elapsed_ms = now_ms().saturating_sub(toast.shown_at_ms);
            if elapsed_ms >= toast.duration_ms {
                self.active_toast = None;
            } else {
                let enter_t = (elapsed_ms as f32 / 140.0).clamp(0.0, 1.0);
                let rem_ms = toast.duration_ms.saturating_sub(elapsed_ms);
                let exit_t = (rem_ms as f32 / 260.0).clamp(0.0, 1.0);
                let alpha = enter_t.min(exit_t);
                if floating_toast_overlay(
                    ctx,
                    &pal,
                    toast.kind,
                    &toast.title,
                    toast.detail.as_deref(),
                    alpha,
                ) {
                    self.active_toast = None;
                }
            }
        }

        ctx.layer_painter(LayerId::new(
            Order::Foreground,
            Id::new("outer-window-border"),
        ))
        .rect_stroke(
            ctx.screen_rect().shrink(0.5),
            CornerRadius::same(TOKENS.window_radius),
            Stroke::new(1.0_f32, pal.border),
            StrokeKind::Inside,
        );

        if self.confirm_modal.is_some() {
            self.header_menu_open = false;
            self.render_confirm_modal_overlay(ctx);
        } else if self.header_menu_open {
            self.render_account_dropdown_overlay(ctx, &snap);
        }
    }
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(super) fn compute_section_fade(ctx: &egui::Context, fade_start: &mut Option<f64>) -> f32 {
    let Some(start) = *fade_start else {
        return 1.0;
    };
    let duration = 0.17_f64;
    let t = ((ctx.input(|i| i.time) - start) / duration).clamp(0.0, 1.0);
    if t >= 1.0 {
        *fade_start = None;
        return 1.0;
    }
    ctx.request_repaint_after(Duration::from_millis(16));
    let eased = 1.0 - (1.0 - t).powi(3);
    (0.18 + 0.82 * eased) as f32
}

fn handle_window_resize_edges(ctx: &egui::Context) {
    let rect = ctx.screen_rect();
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let edge = 6.0_f32;
    let corner = 12.0_f32;
    let on_left = pos.x <= rect.left() + edge;
    let on_right = pos.x >= rect.right() - edge;
    let on_top = pos.y <= rect.top() + edge;
    let on_bottom = pos.y >= rect.bottom() - edge;

    let dir =
        if (on_left && pos.y <= rect.top() + corner) || (on_top && pos.x <= rect.left() + corner) {
            Some(ResizeDirection::NorthWest)
        } else if (on_right && pos.y <= rect.top() + corner)
            || (on_top && pos.x >= rect.right() - corner)
        {
            Some(ResizeDirection::NorthEast)
        } else if (on_left && pos.y >= rect.bottom() - corner)
            || (on_bottom && pos.x <= rect.left() + corner)
        {
            Some(ResizeDirection::SouthWest)
        } else if (on_right && pos.y >= rect.bottom() - corner)
            || (on_bottom && pos.x >= rect.right() - corner)
        {
            Some(ResizeDirection::SouthEast)
        } else if on_top {
            Some(ResizeDirection::North)
        } else if on_bottom {
            Some(ResizeDirection::South)
        } else if on_left {
            Some(ResizeDirection::West)
        } else if on_right {
            Some(ResizeDirection::East)
        } else {
            None
        };

    if let Some(dir) = dir {
        let cursor = match dir {
            ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
            ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
            ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::ResizeNwSe,
            ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
        };
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        }
    }
}
