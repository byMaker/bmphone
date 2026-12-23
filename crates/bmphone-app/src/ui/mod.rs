//! MODULE_CONTRACT: Top-level `BmphoneApp` state shell, `eframe::App` frame loop, section cross-fade router, UI zoom/scale controller, and 8-direction frameless window resize grips.
//! INVARIANTS: `#![forbid(unsafe_code)]`; `eframe::App::update` never performs blocking network, disk, or keyring I/O directly—all mutations dispatch typed `UiCommand` intents to `PhoneController`; background visualizer paints exclusively on the active call screen.
//! SAFETY_AND_RT: Immediate-mode rendering over immutable `AppStateSnapshot`; background D-Bus/SIP wakeups unhide and focus the window cleanly across Wayland and X11.

mod call;
mod contacts_view;
mod dialpad_view;
mod header;
mod recents_view;
mod settings;
mod window_chrome;

use std::sync::Arc;
use std::time::{Duration, Instant};

use bmphone_core::{
    truncate_with_dots, AccountId, AppStateSnapshot, CallLinePhase, CodecChoice, ContactId,
    CustomRingtonePickerResult, DtmfMode, FileDialogBackend, InstanceWakeEvent, LastCallOutcome,
    LogLevel, MicTestPhase, PhoneController, RecentsFilter, SingleInstanceHandle, SipTransportKind,
    SrtpPolicy, TerminalCallState, ThemeDetector, ThemeMode, ThemePreference,
    TransferProgressState, UiCommand, VoicemailMwiPolicy, MAX_UI_SCALE, MIN_UI_SCALE,
};
use egui::{CornerRadius, Frame, Id, LayerId, Margin, Order, Rect, Stroke, StrokeKind, Vec2};
use egui_phosphor::regular as ph;

use crate::components::{
    bottom_nav_bar, confirm_modal, floating_toast_overlay, ConfirmModalOutcome, ToastKind,
};
use crate::theme::{
    apply_gnome_yaru_theme, GnomeYaruPalette, DEFAULT_WINDOW_SIZE, MAX_WINDOW_SIZE,
    MIN_WINDOW_SIZE, TOKENS,
};
use crate::ui::call::compute_post_call_duration_secs;
pub(super) use crate::ui::window_chrome::{
    compute_section_fade, install_window_resize_grips, now_ms, request_paced_repaint,
};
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
    General,
    Logs,
    About,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AudioHelpTopic {
    MicAutoGain,
    SpeakerAutoLevel,
    EchoCancel,
    NoiseSuppress,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum ActivePopover {
    HeaderAccounts(Rect),
    InCallAec(Rect),
    InCallVoice(Rect),
    AudioHelp(AudioHelpTopic, Rect),
    ContactBlfHelp(Rect),
}

#[derive(Debug, Clone, Default)]
pub(super) struct InCallUiState {
    pub(super) show_dtmf: bool,
    pub(super) show_transfer: bool,
    pub(super) show_transfer_keypad: bool,
    pub(super) transfer_target: String,
    pub(super) auto_dtmf_opened_call_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ContactGroupTab {
    Blf,
    Group(String),
    Other,
}

impl ContactGroupTab {
    pub(super) const BLF_PREF_KEY: &'static str = "__blf__";
    pub(super) const OTHER_PREF_KEY: &'static str = "__other__";

    pub(super) fn to_pref_key(&self) -> String {
        match self {
            Self::Blf => Self::BLF_PREF_KEY.to_string(),
            Self::Group(g) => g.clone(),
            Self::Other => Self::OTHER_PREF_KEY.to_string(),
        }
    }

    pub(super) fn from_pref_key(raw: &str) -> Self {
        if raw == Self::BLF_PREF_KEY {
            Self::Blf
        } else if raw == Self::OTHER_PREF_KEY {
            Self::Other
        } else {
            Self::Group(raw.to_string())
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct ContactDraft {
    pub(super) editing_id: Option<ContactId>,
    pub(super) display_name: String,
    pub(super) target: String,
    pub(super) group: String,
    pub(super) preferred_account: Option<AccountId>,
    pub(super) blf_enabled: bool,
}

#[derive(Debug, Clone)]
pub(super) struct TransportDraftState {
    pub(super) registrar_port: String,
    pub(super) srtp_policy: SrtpPolicy,
    pub(super) allow_lab_cleartext_sdes: bool,
    pub(super) tls_accept_invalid_certs: bool,
}

#[derive(Debug, Clone)]
pub(super) struct AccountDraft {
    pub(super) editing_id: Option<AccountId>,
    pub(super) label: String,
    pub(super) display_name: String,
    pub(super) username: String,
    pub(super) password: String,
    pub(super) has_saved_password: bool,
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
    pub(super) voicemail_mwi: VoicemailMwiPolicy,
    pub(super) voicemail_target: String,
    pub(super) pickup_prefix: String,
    pub(super) preferred_codecs: Vec<CodecChoice>,
    pub(super) enabled: bool,
    pub(super) do_not_disturb: bool,
    pub(super) per_transport: [Option<TransportDraftState>; 3],
}

impl Default for AccountDraft {
    fn default() -> Self {
        Self {
            editing_id: None,
            label: String::new(),
            display_name: String::new(),
            username: String::new(),
            password: String::new(),
            has_saved_password: false,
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
            voicemail_mwi: VoicemailMwiPolicy::Auto,
            voicemail_target: String::new(),
            pickup_prefix: bmphone_core::DEFAULT_PICKUP_PREFIX.to_string(),
            preferred_codecs: CodecChoice::default_priority(),
            enabled: true,
            do_not_disturb: false,
            per_transport: [None, None, None],
        }
    }
}

impl AccountDraft {
    fn transport_index(tr: SipTransportKind) -> usize {
        match tr {
            SipTransportKind::Udp => 0,
            SipTransportKind::Tcp => 1,
            SipTransportKind::Tls => 2,
        }
    }

    /// Snapshots the active transport's port and security options into its per-protocol slot.
    pub(super) fn save_current_transport_state(&mut self) {
        self.per_transport[Self::transport_index(self.transport)] = Some(TransportDraftState {
            registrar_port: self.registrar_port.clone(),
            srtp_policy: self.srtp_policy,
            allow_lab_cleartext_sdes: self.allow_lab_cleartext_sdes,
            tls_accept_invalid_certs: self.tls_accept_invalid_certs,
        });
    }

    /// Switches transport while preserving each protocol's custom port and SRTP/TLS options.
    pub(super) fn switch_transport(&mut self, prev_tr: SipTransportKind, new_tr: SipTransportKind) {
        self.per_transport[Self::transport_index(prev_tr)] = Some(TransportDraftState {
            registrar_port: self.registrar_port.clone(),
            srtp_policy: self.srtp_policy,
            allow_lab_cleartext_sdes: self.allow_lab_cleartext_sdes,
            tls_accept_invalid_certs: self.tls_accept_invalid_certs,
        });
        self.transport = new_tr;
        if let Some(saved) = self.per_transport[Self::transport_index(new_tr)].clone() {
            self.registrar_port = saved.registrar_port;
            self.srtp_policy = saved.srtp_policy;
            self.allow_lab_cleartext_sdes = saved.allow_lab_cleartext_sdes;
            self.tls_accept_invalid_certs = saved.tls_accept_invalid_certs;
        } else {
            self.registrar_port = new_tr.default_port().to_string();
            if new_tr == SipTransportKind::Tls
                && !self.tls_accept_invalid_certs
                && self
                    .tls_ca_cert_pem
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
            {
                // Lab PBXs use self-signed certificates; enable automatically on TLS selection
                // when no custom CA certificate is configured.
                self.tls_accept_invalid_certs = true;
            } else if new_tr != SipTransportKind::Tls
                && self.srtp_policy == SrtpPolicy::SdesRequired
            {
                self.allow_lab_cleartext_sdes = true;
            }
        }
        self.save_current_transport_state();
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
    pub(super) file_dialogs: Arc<dyn FileDialogBackend>,
    single_instance: SingleInstanceHandle,
    applied_theme: Option<ThemeMode>,
    pub(super) palette: GnomeYaruPalette,
    pub(super) tab: PrimaryTab,
    pub(super) settings_section: SettingsSection,
    was_in_audio_settings: bool,
    pub(super) dismiss_call_overlay: bool,
    pub(super) active_popover: Option<ActivePopover>,
    pub(super) incall: InCallUiState,
    pub(super) search_or_uri: String,
    pub(super) dialpad_input: String,
    pub(super) recents_filter: RecentsFilter,
    pub(super) recents_missed_cache_ptr: usize,
    pub(super) recents_missed_indices: Vec<usize>,
    pub(super) contact_form_open: bool,
    pub(super) contact_draft: ContactDraft,
    pub(super) selected_contact_group: Option<ContactGroupTab>,
    pub(super) account_form_open: bool,
    pub(super) account_draft: AccountDraft,
    pub(super) log_level_filter: LogLevel,
    pub(super) about_notices_open: bool,
    call_vis_motion: VisualizerMotionState,
    pub(super) confirm_modal: Option<PendingConfirm>,
    post_call_seen_seq: u64,
    post_call_shown_at: Option<Instant>,
    transfer_seen_seq: u64,
    aec_dump_seen_seq: u32,
    last_primary_view_key: u8,
    primary_fade_start: Option<Instant>,
    pub(super) last_settings_section: SettingsSection,
    pub(super) settings_fade_start: Option<Instant>,
    skip_next_section_fade: bool,
    applied_ui_scale: f32,
    pending_viewport_rescale: Option<Vec2>,
    pub(super) active_toast: Option<ActiveToast>,
    pub(super) pending_ringtone_picker:
        Option<std::sync::mpsc::Receiver<CustomRingtonePickerResult>>,
    last_frame_tick_at: Instant,
    pub(super) allow_close_now: bool,
    reopen_immediately: bool,
    pending_raise_while_occluded: bool,
    last_logical_size: Vec2,
    rounded_window_corners: bool,
    pub(super) about_logo_tex: Option<egui::TextureHandle>,
    #[cfg(test)]
    pub(super) last_call_layout_gap_px: Option<f32>,
}

pub(super) fn resolve_effective_theme(pref: ThemePreference, detected: ThemeMode) -> ThemeMode {
    match pref {
        ThemePreference::Auto => detected,
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::Dark => ThemeMode::Dark,
    }
}

impl BmphoneApp {
    pub fn new(
        controller: PhoneController,
        theme_detector: Arc<dyn ThemeDetector>,
        file_dialogs: Arc<dyn FileDialogBackend>,
        single_instance: SingleInstanceHandle,
    ) -> Self {
        let init_snap = controller.snapshot();
        let initial_mode = resolve_effective_theme(
            init_snap.preferences.theme_preference,
            theme_detector.current_theme(),
        );
        let initial_scale = init_snap
            .preferences
            .ui_scale
            .clamp(MIN_UI_SCALE, MAX_UI_SCALE);
        let initial_contact_group = init_snap
            .preferences
            .last_contact_group
            .as_deref()
            .map(ContactGroupTab::from_pref_key);
        Self {
            controller,
            theme_detector,
            file_dialogs,
            single_instance,
            applied_theme: None,
            palette: GnomeYaruPalette::for_mode(initial_mode),
            tab: PrimaryTab::Contacts,
            settings_section: SettingsSection::Accounts,
            was_in_audio_settings: false,
            dismiss_call_overlay: false,
            active_popover: None,
            incall: InCallUiState::default(),
            search_or_uri: String::new(),
            dialpad_input: String::new(),
            recents_filter: RecentsFilter::All,
            recents_missed_cache_ptr: 0,
            recents_missed_indices: Vec::new(),
            contact_form_open: false,
            contact_draft: ContactDraft::default(),
            selected_contact_group: initial_contact_group,
            account_form_open: false,
            account_draft: AccountDraft::default(),
            log_level_filter: LogLevel::Info,
            about_notices_open: false,
            call_vis_motion: VisualizerMotionState::default(),
            confirm_modal: None,
            post_call_seen_seq: 0,
            post_call_shown_at: None,
            transfer_seen_seq: 0,
            aec_dump_seen_seq: 0,
            last_primary_view_key: 0,
            primary_fade_start: None,
            last_settings_section: SettingsSection::Accounts,
            settings_fade_start: None,
            skip_next_section_fade: true,
            applied_ui_scale: initial_scale,
            pending_viewport_rescale: None,
            active_toast: None,
            pending_ringtone_picker: None,
            last_frame_tick_at: Instant::now(),
            allow_close_now: false,
            reopen_immediately: false,
            pending_raise_while_occluded: false,
            last_logical_size: Vec2::from(DEFAULT_WINDOW_SIZE),
            rounded_window_corners: true,
            about_logo_tex: None,
            #[cfg(test)]
            last_call_layout_gap_px: None,
        }
    }

    /// Re-initializes window-bound state before attaching to a newly opened `eframe` viewport.
    pub fn prepare_for_window(&mut self, ctx: &egui::Context, rounded_window_corners: bool) {
        self.allow_close_now = false;
        self.reopen_immediately = false;
        self.rounded_window_corners = rounded_window_corners;
        self.about_logo_tex = None;
        self.call_vis_motion.reset_gpu_resources();
        self.last_frame_tick_at = Instant::now();
        self.applied_theme = None;
        self.primary_fade_start = None;
        self.settings_fade_start = None;
        self.skip_next_section_fade = true;
        let scale = self
            .controller
            .snapshot()
            .preferences
            .ui_scale
            .clamp(MIN_UI_SCALE, MAX_UI_SCALE);
        self.applied_ui_scale = scale;
        ctx.set_zoom_factor(scale);
    }

    /// Returns the outer window corner radius (`0` when running on an uncomposited X11 WM).
    pub fn shell_window_radius(&self) -> u8 {
        if self.rounded_window_corners {
            TOKENS.window_radius
        } else {
            0
        }
    }

    /// Returns `(logical_window_size, ui_scale)` for recreating the viewport after background hide.
    pub fn viewport_geometry(&self) -> (Vec2, f32) {
        let scale = self
            .controller
            .snapshot()
            .preferences
            .ui_scale
            .clamp(MIN_UI_SCALE, MAX_UI_SCALE);
        (self.last_logical_size, scale)
    }

    /// Returns `true` when a permanent application exit (`Shutdown` / `Quit`) was requested.
    pub fn should_quit(&self) -> bool {
        self.controller.should_quit()
    }

    /// Initiates a clean shutdown (e.g. from OS signals or D-Bus `--quit`), flushing SIP un-registrations.
    pub fn request_graceful_quit(&mut self) {
        if self.was_in_audio_settings {
            self.was_in_audio_settings = false;
            self.dispatch(UiCommand::SetAudioMonitorActive { active: false });
        }
        self.active_popover = None;
        self.allow_close_now = true;
        let _ = self.controller.handle_command(UiCommand::Shutdown);
    }

    /// Consumes a request to immediately recreate the GUI surface (used on Wayland to raise an unfocused window).
    pub fn take_reopen_immediately(&mut self) -> bool {
        std::mem::take(&mut self.reopen_immediately)
    }

    /// Returns elapsed wall time since `eframe::App::update` last ticked `PhoneController`.
    pub fn last_frame_tick_elapsed(&self) -> Duration {
        self.last_frame_tick_at.elapsed()
    }

    /// Polls SIP engines, tray actions, and single-instance events while the open window is occluded or minimized.
    /// Returns `(needs_repaint, wake_window, should_quit)`.
    pub fn poll_background_heartbeat(&mut self) -> (bool, bool, bool) {
        let mut had_activity = false;
        let mut wake = false;
        while let Some(event) = self.single_instance.poll_event() {
            had_activity = true;
            match event {
                InstanceWakeEvent::ShowWindow => {
                    wake = true;
                }
                InstanceWakeEvent::DialUri(uri) => {
                    self.dismiss_call_overlay = false;
                    self.dispatch(UiCommand::Dial {
                        account_id: None,
                        target: uri,
                    });
                    wake = true;
                }
                InstanceWakeEvent::Quit => {
                    self.request_graceful_quit();
                }
            }
        }

        let ticked = self.controller.tick_with_activity();
        if self.controller.take_window_raise_request() {
            self.dismiss_call_overlay = false;
            wake = true;
        }
        if self.controller.take_open_missed_history_request() {
            self.apply_open_missed_history_navigation();
            wake = true;
        }
        if wake {
            self.pending_raise_while_occluded = true;
        }
        let picker_pending = self.pending_ringtone_picker.is_some();
        let should_quit = self.controller.should_quit();
        (
            had_activity || ticked || picker_pending || wake || should_quit,
            wake,
            should_quit,
        )
    }

    /// Consumes a tray/notification wakeup for opening `History -> Missed`.
    fn apply_open_missed_history_navigation(&mut self) {
        self.active_popover = None;
        self.tab = PrimaryTab::Recents;
        self.recents_filter = RecentsFilter::Missed;
        let snap = self.controller.snapshot();
        if snap.last_call_outcome.is_some() {
            self.dispatch(UiCommand::DismissLastCallOutcome);
        }
        if snap.unread_missed_calls > 0 {
            self.dispatch(UiCommand::ClearUnreadMissedCalls);
        }
        if !snap.active_calls.is_empty() {
            self.dismiss_call_overlay = true;
        }
    }

    /// Ticks SIP engines, tray actions, and D-Bus single-instance wakeups while the GUI window is closed to background.
    /// Returns `true` when the window should reopen or the process should terminate.
    pub fn poll_while_hidden(&mut self) -> bool {
        let mut should_reopen = false;
        while let Some(wake) = self.single_instance.poll_event() {
            match wake {
                InstanceWakeEvent::ShowWindow => {
                    should_reopen = true;
                }
                InstanceWakeEvent::DialUri(uri) => {
                    self.dismiss_call_overlay = false;
                    self.dispatch(UiCommand::Dial {
                        account_id: None,
                        target: uri,
                    });
                    should_reopen = true;
                }
                InstanceWakeEvent::Quit => {
                    self.request_graceful_quit();
                    should_reopen = true;
                }
            }
        }

        self.controller.tick();
        if self.controller.take_window_raise_request() {
            self.dismiss_call_overlay = false;
            should_reopen = true;
        }
        if self.controller.take_open_missed_history_request() {
            self.apply_open_missed_history_navigation();
            should_reopen = true;
        }
        should_reopen || self.controller.should_quit()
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
                ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(Vec2::from(
                    MIN_WINDOW_SIZE,
                )));
                ctx.send_viewport_cmd(egui::ViewportCommand::MaxInnerSize(Vec2::from(
                    MAX_WINDOW_SIZE,
                )));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(
                    logical_sz.x.clamp(MIN_WINDOW_SIZE[0], MAX_WINDOW_SIZE[0]),
                    logical_sz.y.clamp(MIN_WINDOW_SIZE[1], MAX_WINDOW_SIZE[1]),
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
            let step = if ctrl_wheel > 0.0 { 0.10 } else { -0.10 };
            let next = (self.applied_ui_scale + step).clamp(MIN_UI_SCALE, MAX_UI_SCALE);
            let rounded = (next * 10.0).round() / 10.0;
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
        if crate::window_platform::is_wayland_session() {
            let already_focused = ctx.input(|i| i.focused);
            if !already_focused {
                if self.was_in_audio_settings {
                    self.was_in_audio_settings = false;
                    self.dispatch(UiCommand::SetAudioMonitorActive { active: false });
                }
                self.active_popover = None;
                self.reopen_immediately = true;
                self.allow_close_now = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx.request_repaint();
            }
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
        }
    }

    /// Minimizes on X11 (or Wayland without tray) and parks to background tray on Wayland when a tray host exists,
    /// because Wayland's `xdg_toplevel` cannot un-minimize or raise windows programmatically.
    pub(super) fn handle_minimize_action(&mut self, ctx: &egui::Context, snap: &AppStateSnapshot) {
        if crate::window_platform::is_wayland_session() && snap.tray_available {
            if self.was_in_audio_settings {
                self.was_in_audio_settings = false;
                self.dispatch(UiCommand::SetAudioMonitorActive { active: false });
            }
            if snap.tone_playing {
                self.dispatch(UiCommand::StopAudioPreview);
            }
            self.active_popover = None;
            self.allow_close_now = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx.request_repaint();
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
    }

    pub(super) fn handle_close_action(&mut self, ctx: &egui::Context, snap: &AppStateSnapshot) {
        if self.was_in_audio_settings {
            self.was_in_audio_settings = false;
            self.dispatch(UiCommand::SetAudioMonitorActive { active: false });
        }
        if snap.tone_playing {
            self.dispatch(UiCommand::StopAudioPreview);
        }
        self.active_popover = None;
        self.allow_close_now = true;
        if !snap.preferences.close_to_tray {
            let _ = self.controller.handle_command(UiCommand::Shutdown);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        ctx.request_repaint();
    }

    fn render_confirm_modal_overlay(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.confirm_modal.clone() else {
            return;
        };
        let (title, detail, confirm_label) = match &pending {
            PendingConfirm::DeleteContact { title, target, .. } => (
                "Delete Contact?",
                format!(
                    "{} ({})",
                    truncate_with_dots(title, 26),
                    truncate_with_dots(target, 32)
                ),
                format!("{}  Delete", ph::TRASH),
            ),
            PendingConfirm::RemoveAccount { label, aor, .. } => (
                "Remove SIP Account?",
                format!(
                    "{} ({})",
                    truncate_with_dots(label, 24),
                    truncate_with_dots(aor, 32)
                ),
                format!("{}  Remove", ph::TRASH),
            ),
            PendingConfirm::ClearRecents { count } => (
                "Clear Call History?",
                format!("Remove {count} call history entries?"),
                format!("{}  Clear", ph::TRASH),
            ),
        };

        match confirm_modal(
            ctx,
            &self.palette,
            title,
            &detail,
            &confirm_label,
            self.shell_window_radius(),
        ) {
            ConfirmModalOutcome::Confirmed => {
                self.confirm_modal = None;
                match pending {
                    PendingConfirm::DeleteContact { contact_id, .. } => {
                        if self.contact_draft.editing_id.as_ref() == Some(&contact_id) {
                            self.contact_form_open = false;
                        }
                        self.dispatch(UiCommand::DeleteContact { contact_id });
                    }
                    PendingConfirm::RemoveAccount { account_id, .. } => {
                        if self.account_draft.editing_id.as_ref() == Some(&account_id) {
                            self.account_form_open = false;
                        }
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
                InstanceWakeEvent::Quit => {
                    self.request_graceful_quit();
                }
            }
        }

        if let Some(rx) = self.pending_ringtone_picker.take() {
            match rx.try_recv() {
                Ok(CustomRingtonePickerResult::Loaded {
                    display_name,
                    extension,
                    raw_bytes,
                    pcm,
                }) => {
                    match self
                        .controller
                        .handle_command(UiCommand::InstallDecodedCustomRingtone {
                            display_name: display_name.clone(),
                            extension,
                            raw_bytes,
                            pcm,
                        }) {
                        Ok(_) => {
                            self.push_toast(
                                ToastKind::Success,
                                format!("Custom ringtone loaded: {display_name}"),
                                None,
                            );
                        }
                        Err(err) => {
                            self.push_toast(ToastKind::Error, err.to_string(), None);
                        }
                    }
                }
                Ok(CustomRingtonePickerResult::Failed(err)) => {
                    self.push_toast(ToastKind::Error, err, None);
                }
                Ok(CustomRingtonePickerResult::Cancelled)
                | Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.pending_ringtone_picker = Some(rx);
                }
            }
        }

        self.controller.tick();
        self.last_frame_tick_at = Instant::now();
        let occluded_raise = std::mem::take(&mut self.pending_raise_while_occluded);
        if self.controller.take_window_raise_request() {
            self.dismiss_call_overlay = false;
            self.raise_and_focus_window(ctx);
        } else if occluded_raise {
            self.raise_and_focus_window(ctx);
        }
        if self.controller.take_open_missed_history_request() {
            self.apply_open_missed_history_navigation();
            self.raise_and_focus_window(ctx);
        }

        if self.reopen_immediately {
            return;
        }

        if self.controller.should_quit() {
            self.allow_close_now = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx.request_repaint();
            return;
        }

        let snap = self.controller.snapshot();
        let effective_theme = resolve_effective_theme(
            snap.preferences.theme_preference,
            self.theme_detector.current_theme(),
        );
        if self.applied_theme != Some(effective_theme) {
            self.palette = apply_gnome_yaru_theme(ctx, effective_theme);
            self.applied_theme = Some(effective_theme);
        }
        self.apply_or_sync_ui_scale(ctx, &snap);
        let cur_sz = ctx.screen_rect().size();
        if cur_sz.x >= 320.0 && cur_sz.y >= 480.0 {
            self.last_logical_size = Vec2::new(
                cur_sz.x.clamp(MIN_WINDOW_SIZE[0], MAX_WINDOW_SIZE[0]),
                cur_sz.y.clamp(MIN_WINDOW_SIZE[1], MAX_WINDOW_SIZE[1]),
            );
        }
        if snap.active_calls.is_empty() {
            self.dismiss_call_overlay = false;
            if matches!(
                self.active_popover,
                Some(ActivePopover::InCallAec(_) | ActivePopover::InCallVoice(_))
            ) {
                self.active_popover = None;
            }
            self.incall.show_dtmf = false;
            self.incall.show_transfer = false;
            self.incall.show_transfer_keypad = false;
            self.incall.auto_dtmf_opened_call_id = None;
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
            .filter(|o| now_ms().saturating_sub(o.ended_at_epoch_ms) < 16_000)
            .cloned()
        {
            if snap.active_calls.is_empty() {
                if outcome.seq != self.post_call_seen_seq || self.post_call_shown_at.is_none() {
                    self.post_call_seen_seq = outcome.seq;
                    self.post_call_shown_at = Some(Instant::now());
                }
                let elapsed = self
                    .post_call_shown_at
                    .map_or(0.0, |t| t.elapsed().as_secs_f32());
                let hold_secs = compute_post_call_duration_secs(outcome.state);
                if elapsed >= hold_secs {
                    self.post_call_shown_at = None;
                    self.dispatch(UiCommand::DismissLastCallOutcome);
                } else {
                    post_call_timing = Some((outcome, hold_secs, elapsed));
                }
            } else if outcome.seq != self.post_call_seen_seq {
                // A 2nd line failed while 1st line is still active (e.g. Consult call to invalid number):
                // surface it immediately as a top floating mini-toast!
                self.post_call_seen_seq = outcome.seq;
                let peer = truncate_with_dots(
                    outcome
                        .peer_display
                        .as_deref()
                        .unwrap_or(&outcome.peer_target),
                    24,
                );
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
        if snap.unread_missed_calls > 0
            && (snap.active_calls.is_empty() || self.dismiss_call_overlay)
            && !showing_post_call
            && self.tab == PrimaryTab::Recents
        {
            self.dispatch(UiCommand::ClearUnreadMissedCalls);
        }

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

        // Surface completed 5-WAV AEC dump stacks as a confirmation toast (dev builds only)
        if crate::IS_DEV_MODE && snap.aec_dump.last_saved_seq > self.aec_dump_seen_seq {
            self.aec_dump_seen_seq = snap.aec_dump.last_saved_seq;
            if let Some(ref folder) = snap.aec_dump.last_saved_folder {
                self.push_toast(
                    ToastKind::Success,
                    format!("AEC Dump Saved ({})", snap.aec_dump.saved_count),
                    Some(format!("{folder} · 5 WAV + meta.json")),
                );
            }
        }

        let in_call_screen = !snap.active_calls.is_empty() && !self.dismiss_call_overlay;
        let selected_incoming = snap
            .active_calls
            .iter()
            .any(|c| c.phase == CallLinePhase::Incoming);
        let showing_visualizer =
            in_call_screen && !selected_incoming && snap.preferences.audio.visualizer.enabled;
        let vis_has_energy = snap.voice_vis.tx_rms > 0.012
            || snap.voice_vis.rx_rms > 0.012
            || self.call_vis_motion.tx_env > 0.012
            || self.call_vis_motion.rx_env > 0.012
            || self.call_vis_motion.has_active_dtmf();
        let audio_meter_active = in_audio_settings
            && (snap.mic_test_phase != MicTestPhase::Idle
                || snap.tone_playing
                || snap.voice_vis.tx_rms > 0.010);

        if showing_post_call || self.active_toast.is_some() {
            request_paced_repaint(ctx, Duration::from_millis(33));
        } else if showing_visualizer {
            if vis_has_energy {
                // 30 FPS smooth voice spectrum & ripple animation (audio telemetry arrives at 50 Hz / 20 ms).
                request_paced_repaint(ctx, Duration::from_millis(33));
            } else {
                // Gentle low-power ~11 FPS ambient breathing during speech pauses / Hold.
                request_paced_repaint(ctx, Duration::from_millis(90));
            }
        } else if audio_meter_active {
            request_paced_repaint(ctx, Duration::from_millis(33));
        } else if in_audio_settings {
            request_paced_repaint(ctx, Duration::from_millis(150));
        } else if !snap.active_calls.is_empty() || snap.aec_dump.is_recording {
            // Visualizer disabled, Incoming card, or user browsing Contacts/History mid-call:
            // only the MM:SS call timer ticks (1 Hz), so 4 Hz (250 ms) keeps seconds crisp at ~0% GPU.
            request_paced_repaint(ctx, Duration::from_millis(250));
        }

        let pal = self.palette;
        let shell_radius = self.shell_window_radius();

        egui::TopBottomPanel::top("header-bar")
            .show_separator_line(true)
            .frame(
                Frame::new()
                    .fill(pal.bg_card)
                    .corner_radius(CornerRadius {
                        nw: shell_radius,
                        ne: shell_radius,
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
                        sw: shell_radius,
                        se: shell_radius,
                    })
                    .inner_margin(Margin::ZERO),
            )
            .show(ctx, |ui| {
                let contacts_label = if snap.active_calls.is_empty() {
                    format!("{} Contacts", ph::ADDRESS_BOOK)
                } else {
                    format!("{} Call", ph::PHONE_CALL)
                };
                let history_label = format!("{} History", ph::CLOCK_COUNTER_CLOCKWISE);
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
                        (PrimaryTab::Recents, history_label.as_str()),
                        (PrimaryTab::Settings, settings_label.as_str()),
                    ],
                    active_nav,
                    shell_radius,
                ) {
                    if showing_post_call {
                        self.dispatch(UiCommand::DismissLastCallOutcome);
                    }
                    if next_tab == PrimaryTab::Contacts && !snap.active_calls.is_empty() {
                        self.dismiss_call_overlay = false;
                    } else if !snap.active_calls.is_empty() {
                        self.dismiss_call_overlay = true;
                    }
                    if !matches!(self.active_popover, Some(ActivePopover::HeaderAccounts(_))) {
                        self.active_popover = None;
                    }
                    self.tab = next_tab;
                }
            });

        self.render_central_panel(ctx, &snap, post_call_timing);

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
            CornerRadius::same(shell_radius),
            Stroke::new(1.0_f32, pal.border),
            StrokeKind::Inside,
        );

        if self.confirm_modal.is_some() {
            self.active_popover = None;
            self.render_confirm_modal_overlay(ctx);
        } else if let Some(ActivePopover::HeaderAccounts(pill_rect)) = self.active_popover {
            self.render_account_dropdown_overlay(ctx, &snap, pill_rect);
        }

        install_window_resize_grips(ctx);
    }
}

impl BmphoneApp {
    fn render_central_panel(
        &mut self,
        ctx: &egui::Context,
        snap: &AppStateSnapshot,
        post_call_timing: Option<(LastCallOutcome, f32, f32)>,
    ) {
        let pal = self.palette;
        let showing_post_call = post_call_timing.is_some();
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(pal.bg_window)
                    .inner_margin(TOKENS.panel_margin),
            )
            .show(ctx, |ui| {
                let in_call_screen = !snap.active_calls.is_empty() && !self.dismiss_call_overlay;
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
                    if !self.skip_next_section_fade {
                        self.primary_fade_start = Some(Instant::now());
                    }
                }
                self.skip_next_section_fade = false;
                let view_alpha = compute_section_fade(ctx, &mut self.primary_fade_start);

                // Keep CentralPanel's own Ui at opacity 1.0 so Frame::end paints an opaque
                // `pal.bg_window` backdrop on transparent CSD Wayland viewports while fading content.
                ui.scope(|ui| {
                    ui.set_opacity(view_alpha);
                    if in_call_screen && snap.preferences.audio.visualizer.enabled {
                        let bg_rect = ui.clip_rect();
                        let t = ctx.input(|i| i.time);
                        paint_background_visualizer(
                            ctx,
                            &ui.painter_at(bg_rect),
                            bg_rect,
                            t,
                            &snap.voice_vis,
                            &snap.preferences.audio.visualizer,
                            &mut self.call_vis_motion,
                            &pal,
                        );
                    }

                    if in_call_screen {
                        self.render_call_view(ui, ctx, snap);
                    } else if let Some((outcome, hold_secs, elapsed)) = post_call_timing {
                        self.render_post_call_activity(ui, &outcome, hold_secs, elapsed);
                    } else {
                        match self.tab {
                            PrimaryTab::Contacts => self.render_contacts_tab(ui, ctx, snap),
                            PrimaryTab::Dialpad => self.render_dialpad_tab(ui, snap),
                            PrimaryTab::Recents => self.render_recents_tab(ui, snap),
                            PrimaryTab::Settings => self.render_settings_tab(ui, ctx, snap),
                        }
                    }
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_draft_preserves_custom_port_across_transport_switches() {
        let mut draft = AccountDraft {
            transport: SipTransportKind::Tls,
            registrar_port: "25061".to_string(),
            srtp_policy: SrtpPolicy::SdesRequired,
            tls_accept_invalid_certs: true,
            ..Default::default()
        };
        draft.save_current_transport_state();

        draft.switch_transport(SipTransportKind::Tls, SipTransportKind::Udp);
        assert_eq!(draft.transport, SipTransportKind::Udp);
        assert_eq!(draft.registrar_port, "5060");

        draft.registrar_port = "15060".to_string();
        draft.save_current_transport_state();

        draft.switch_transport(SipTransportKind::Udp, SipTransportKind::Tcp);
        assert_eq!(draft.transport, SipTransportKind::Tcp);
        assert_eq!(draft.registrar_port, "5060");

        draft.switch_transport(SipTransportKind::Tcp, SipTransportKind::Tls);
        assert_eq!(draft.transport, SipTransportKind::Tls);
        assert_eq!(draft.registrar_port, "25061");
        assert_eq!(draft.srtp_policy, SrtpPolicy::SdesRequired);

        draft.switch_transport(SipTransportKind::Tls, SipTransportKind::Udp);
        assert_eq!(draft.transport, SipTransportKind::Udp);
        assert_eq!(draft.registrar_port, "15060");
    }

    #[test]
    fn contact_group_tab_pref_key_roundtrip() {
        assert_eq!(ContactGroupTab::Blf.to_pref_key(), "__blf__");
        assert_eq!(
            ContactGroupTab::from_pref_key("__blf__"),
            ContactGroupTab::Blf
        );
        assert_eq!(ContactGroupTab::Other.to_pref_key(), "__other__");
        assert_eq!(
            ContactGroupTab::from_pref_key("__other__"),
            ContactGroupTab::Other
        );
        assert_eq!(
            ContactGroupTab::from_pref_key("Work"),
            ContactGroupTab::Group("Work".to_string())
        );
    }

    #[test]
    fn resolve_effective_theme_handles_auto_light_and_dark() {
        assert_eq!(
            resolve_effective_theme(ThemePreference::Auto, ThemeMode::Dark),
            ThemeMode::Dark
        );
        assert_eq!(
            resolve_effective_theme(ThemePreference::Auto, ThemeMode::Light),
            ThemeMode::Light
        );
        assert_eq!(
            resolve_effective_theme(ThemePreference::Light, ThemeMode::Dark),
            ThemeMode::Light
        );
        assert_eq!(
            resolve_effective_theme(ThemePreference::Dark, ThemeMode::Light),
            ThemeMode::Dark
        );
    }

    #[test]
    fn min_window_height_fits_transfer_keypad_and_two_line_dtmf_without_overlap() {
        use std::net::{IpAddr, Ipv4Addr};
        use std::sync::atomic::{AtomicU64, Ordering};

        use bmphone_core::{
            AccountId, ActiveCallLine, AppLogBuffer, CallDirectionRecord, CallLinePhase,
            ControllerDeps, InMemoryCredentialStore, NoopFileDialogBackend,
            NoopNotificationBackend, NoopTrayBackend, SingleFocusAudioHub, StaticThemeDetector,
            StorageManager,
        };
        use egui::Pos2;

        static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);
        let dir_id = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let root_dir = std::env::temp_dir().join(format!(
            "bmphone-ui-min-height-{}-{dir_id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root_dir);
        let controller = PhoneController::boot(ControllerDeps {
            storage: StorageManager::new(root_dir.join("config"), root_dir.join("data")),
            credentials: Arc::new(InMemoryCredentialStore::default()),
            logs: Arc::new(AppLogBuffer::new(32)),
            audio_hub: Arc::new(SingleFocusAudioHub::new()),
            audio_runtime: None,
            tray: Arc::new(NoopTrayBackend),
            notifications: Arc::new(NoopNotificationBackend),
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        })
        .expect("boot headless controller");

        let mut app = BmphoneApp::new(
            controller,
            Arc::new(StaticThemeDetector {
                mode: ThemeMode::Light,
            }),
            Arc::new(NoopFileDialogBackend),
            SingleInstanceHandle::noop(),
        );
        let base_snap = app.controller.snapshot();

        let make_line =
            |call_id: &str, peer_name: &str, phase: CallLinePhase, focus: bool| ActiveCallLine {
                account_id: AccountId("acc-1".to_string()),
                account_label: "Asterisk".to_string(),
                call_id: call_id.to_string(),
                direction: CallDirectionRecord::Outbound,
                peer_display: Some(peer_name.to_string()),
                peer_target: "601@172.21.0.4".to_string(),
                phase,
                started_at_epoch_ms: 1_000,
                connected_at_epoch_ms: Some(2_000),
                negotiated_codec: Some("OPUS".to_string()),
                signaling_transport: SipTransportKind::Tls,
                configured_srtp: SrtpPolicy::SdesRequired,
                srtp_active: true,
                has_audio_focus: focus,
                is_voicemail_call: false,
                dtmf_history: "123#".to_string(),
                last_transfer_status: None,
            };

        let measure_gap = |app: &mut BmphoneApp, size: Vec2, snap: &AppStateSnapshot| -> f32 {
            let ctx = egui::Context::default();
            app.palette = apply_gnome_yaru_theme(&ctx, ThemeMode::Light);
            app.applied_theme = Some(ThemeMode::Light);
            let shell_radius = app.shell_window_radius();
            let mut measured = f32::NEG_INFINITY;
            for _ in 0..2 {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                };
                let _ = ctx.run(raw, |ctx| {
                    let pal = app.palette;
                    egui::TopBottomPanel::top("test-header-bar")
                        .show_separator_line(true)
                        .frame(
                            Frame::new()
                                .fill(pal.bg_card)
                                .inner_margin(Margin::symmetric(14, 12)),
                        )
                        .show(ctx, |ui| {
                            app.render_header_bar(ui, ctx, snap);
                        });
                    egui::TopBottomPanel::bottom("test-bottom-nav")
                        .show_separator_line(false)
                        .frame(Frame::new().fill(pal.bg_card).inner_margin(Margin::ZERO))
                        .show(ctx, |ui| {
                            let _ = bottom_nav_bar(
                                ui,
                                &pal,
                                &[
                                    (PrimaryTab::Contacts, "Call"),
                                    (PrimaryTab::Recents, "History"),
                                    (PrimaryTab::Settings, "Settings"),
                                ],
                                PrimaryTab::Contacts,
                                shell_radius,
                            );
                        });
                    egui::CentralPanel::default()
                        .frame(
                            Frame::new()
                                .fill(pal.bg_window)
                                .inner_margin(TOKENS.panel_margin),
                        )
                        .show(ctx, |ui| {
                            app.render_call_view(ui, ctx, snap);
                        });
                });
                measured = app.last_call_layout_gap_px.expect("call layout measured");
            }
            measured
        };

        // 1. 1-line active call + Transfer + Transfer Keypad open
        let mut xfer_snap = base_snap.clone();
        xfer_snap.active_calls = vec![make_line("c1", "Echo Test", CallLinePhase::Active, true)];
        app.incall.show_transfer = true;
        app.incall.show_transfer_keypad = true;
        app.incall.show_dtmf = false;

        let legacy_gap = measure_gap(&mut app, Vec2::new(384.0, 560.0), &xfer_snap);
        assert!(
            legacy_gap < 0.0,
            "expected overlap at legacy 384x560 height, got gap {legacy_gap} px"
        );

        let min_xfer_gap = measure_gap(&mut app, Vec2::from(MIN_WINDOW_SIZE), &xfer_snap);
        assert!(
            min_xfer_gap >= 20.0,
            "expected >= 20 px clearance for 1-line Xfer+Keypad at {:?}, got {min_xfer_gap} px",
            MIN_WINDOW_SIZE
        );

        // 2. 2 concurrent lines + DTMF keypad + digit echo
        let mut two_line_snap = base_snap;
        two_line_snap.active_calls = vec![
            make_line(
                "c1",
                "Line One",
                CallLinePhase::OnHold {
                    local_hold: true,
                    remote_hold: false,
                },
                false,
            ),
            make_line("c2", "Echo Test", CallLinePhase::Active, true),
        ];
        app.incall.show_transfer = false;
        app.incall.show_transfer_keypad = false;
        app.incall.show_dtmf = true;

        let min_dtmf_gap = measure_gap(&mut app, Vec2::from(MIN_WINDOW_SIZE), &two_line_snap);
        assert!(
            min_dtmf_gap >= 12.0,
            "expected >= 12 px clearance for 2-line DTMF+digits at {:?}, got {min_dtmf_gap} px",
            MIN_WINDOW_SIZE
        );
        println!(
            "MEASURED_GAP legacy_560={legacy_gap:.1}px min600_xfer={min_xfer_gap:.1}px min600_2line_dtmf={min_dtmf_gap:.1}px"
        );

        let _ = std::fs::remove_dir_all(&root_dir);
    }

    #[test]
    fn tray_missed_calls_window_reopen_never_freezes_fade_opacity() {
        use std::net::{IpAddr, Ipv4Addr};
        use std::sync::atomic::{AtomicU64, Ordering};

        use bmphone_core::{
            AppLogBuffer, ControllerDeps, InMemoryCredentialStore, NoopFileDialogBackend,
            NoopNotificationBackend, NoopTrayBackend, SingleFocusAudioHub, StaticThemeDetector,
            StorageManager,
        };

        static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(100);
        let dir_id = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let root_dir = std::env::temp_dir().join(format!(
            "bmphone-ui-fade-reopen-{}-{dir_id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root_dir);
        let controller = PhoneController::boot(ControllerDeps {
            storage: StorageManager::new(root_dir.join("config"), root_dir.join("data")),
            credentials: Arc::new(InMemoryCredentialStore::default()),
            logs: Arc::new(AppLogBuffer::new(32)),
            audio_hub: Arc::new(SingleFocusAudioHub::new()),
            audio_runtime: None,
            tray: Arc::new(NoopTrayBackend),
            notifications: Arc::new(NoopNotificationBackend),
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        })
        .expect("boot headless controller");

        let mut app = BmphoneApp::new(
            controller,
            Arc::new(StaticThemeDetector {
                mode: ThemeMode::Light,
            }),
            Arc::new(NoopFileDialogBackend),
            SingleInstanceHandle::noop(),
        );

        // Simulate a fade started in an older viewport, evaluated on a fresh Context (`i.time == 0.0`).
        let fresh_ctx = egui::Context::default();
        let mut fade_start = Some(Instant::now() - Duration::from_millis(200));
        assert_eq!(compute_section_fade(&fresh_ctx, &mut fade_start), 1.0);
        assert!(fade_start.is_none());

        // Simulate stale fade timestamps left over before Wayland window destroy + recreate.
        app.primary_fade_start = Some(Instant::now());
        app.settings_fade_start = Some(Instant::now());
        app.apply_open_missed_history_navigation();
        assert_eq!(app.tab, PrimaryTab::Recents);
        assert_eq!(app.recents_filter, RecentsFilter::Missed);

        app.prepare_for_window(&fresh_ctx, true);
        assert!(app.primary_fade_start.is_none());
        assert!(app.settings_fade_start.is_none());
        assert!(app.skip_next_section_fade);
        assert_eq!(
            compute_section_fade(&fresh_ctx, &mut app.primary_fade_start),
            1.0
        );

        // Verify CentralPanel's background remains 100% opaque even while an incoming-call section
        // fade is at low alpha (~0.18), preventing Wayland transparent viewport bleed-through.
        use bmphone_core::{AccountId, ActiveCallLine, CallDirectionRecord, CallLinePhase};
        app.palette = apply_gnome_yaru_theme(&fresh_ctx, ThemeMode::Light);
        app.applied_theme = Some(ThemeMode::Light);
        app.last_primary_view_key = 0;
        app.skip_next_section_fade = false;
        let mut incoming_snap = app.controller.snapshot();
        incoming_snap.active_calls = vec![ActiveCallLine {
            account_id: AccountId("acc-1".to_string()),
            account_label: "Nova".to_string(),
            call_id: "inc-1".to_string(),
            direction: CallDirectionRecord::Inbound,
            peer_display: Some("Egor".to_string()),
            peer_target: "4444@193.106.171.221".to_string(),
            phase: CallLinePhase::Incoming,
            started_at_epoch_ms: 1_000,
            connected_at_epoch_ms: None,
            negotiated_codec: None,
            signaling_transport: SipTransportKind::Udp,
            configured_srtp: SrtpPolicy::Disabled,
            srtp_active: false,
            has_audio_focus: false,
            is_voicemail_call: false,
            dtmf_history: String::new(),
            last_transfer_status: None,
        }];
        let out = fresh_ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::from(MIN_WINDOW_SIZE),
                )),
                ..Default::default()
            },
            |ctx| {
                app.render_central_panel(ctx, &incoming_snap, None);
            },
        );
        assert!(
            app.primary_fade_start.is_some(),
            "expected incoming call view switch to start section fade"
        );
        let expected_bg = app.palette.bg_window;
        let has_opaque_central_bg = out.shapes.iter().any(|cs| {
            fn contains_bg(shape: &egui::epaint::Shape, bg: egui::Color32) -> bool {
                match shape {
                    egui::epaint::Shape::Rect(r) => r.fill == bg && r.fill.a() == 255,
                    egui::epaint::Shape::Vec(v) => v.iter().any(|s| contains_bg(s, bg)),
                    _ => false,
                }
            }
            contains_bg(&cs.shape, expected_bg)
        });
        assert!(
            has_opaque_central_bg,
            "CentralPanel background shape must stay alpha=255 during section cross-fade"
        );

        let _ = std::fs::remove_dir_all(&root_dir);
    }

    #[test]
    fn help_popovers_wrap_cleanly_within_compact_width_at_min_window() {
        use std::net::{IpAddr, Ipv4Addr};
        use std::sync::atomic::{AtomicU64, Ordering};

        use bmphone_core::{
            AppLogBuffer, ControllerDeps, InMemoryCredentialStore, NoopFileDialogBackend,
            NoopNotificationBackend, NoopTrayBackend, SingleFocusAudioHub, StaticThemeDetector,
            StorageManager,
        };

        static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(300);
        let dir_id = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let root_dir = std::env::temp_dir().join(format!(
            "bmphone-ui-help-popover-{}-{dir_id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root_dir);
        let controller = PhoneController::boot(ControllerDeps {
            storage: StorageManager::new(root_dir.join("config"), root_dir.join("data")),
            credentials: Arc::new(InMemoryCredentialStore::default()),
            logs: Arc::new(AppLogBuffer::new(32)),
            audio_hub: Arc::new(SingleFocusAudioHub::new()),
            audio_runtime: None,
            tray: Arc::new(NoopTrayBackend),
            notifications: Arc::new(NoopNotificationBackend),
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        })
        .expect("boot headless controller");

        let mut app = BmphoneApp::new(
            controller,
            Arc::new(StaticThemeDetector {
                mode: ThemeMode::Dark,
            }),
            Arc::new(NoopFileDialogBackend),
            SingleInstanceHandle::noop(),
        );
        let ctx = egui::Context::default();
        app.palette = apply_gnome_yaru_theme(&ctx, ThemeMode::Dark);
        let anchor = Rect::from_min_size(egui::pos2(92.0, 440.0), Vec2::splat(18.0));
        let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::from(MIN_WINDOW_SIZE));

        for pass in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    app.render_blf_help_popover(ctx, anchor);
                    app.render_audio_help_popover(ctx, AudioHelpTopic::MicAutoGain, anchor);
                },
            );
            if pass == 1 {
                for id in [
                    Id::new("contact-blf-help-popover"),
                    Id::new(("audio-help-popover", AudioHelpTopic::MicAutoGain as u8)),
                ] {
                    let rect = ctx
                        .memory(|m| m.area_rect(id))
                        .expect("expected rendered help popover area rect");
                    assert!(
                        rect.width() <= 270.0,
                        "expected help popover width <= 270px, got {}",
                        rect.width()
                    );
                    assert!(
                        screen.contains_rect(rect),
                        "expected help popover {rect:?} inside min window {screen:?}"
                    );
                }
            }
        }

        let _ = std::fs::remove_dir_all(&root_dir);
    }

    #[test]
    fn request_paced_repaint_compensates_predicted_dt_preventing_zero_delay_spin() {
        let ctx = egui::Context::default();
        let delays = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let delays_cb = std::sync::Arc::clone(&delays);
        ctx.set_request_repaint_callback(move |info| {
            delays_cb.lock().unwrap().push(info.delay);
        });

        let mut input = egui::RawInput {
            predicted_dt: 1.0 / 60.0,
            time: Some(0.0),
            ..Default::default()
        };
        // Warm-up passes so egui finishes its initial settle repaints before measuring steady-state calls.
        let _ = ctx.run(input.clone(), |_ctx| {});
        input.time = Some(0.05);
        let _ = ctx.run(input.clone(), |_ctx| {});
        delays.lock().unwrap().clear();

        input.time = Some(0.10);
        let _ = ctx.run(input.clone(), |ctx| {
            request_paced_repaint(ctx, Duration::from_millis(16));
        });
        let first_min = delays
            .lock()
            .unwrap()
            .iter()
            .copied()
            .min()
            .expect("delay recorded");
        assert!(
            first_min >= Duration::from_millis(15),
            "expected >=15ms repaint delay after predicted_dt subtraction, got {first_min:?}"
        );

        delays.lock().unwrap().clear();
        input.time = Some(0.20);
        let _ = ctx.run(input, |ctx| {
            request_paced_repaint(ctx, Duration::from_millis(250));
        });
        let second_min = delays
            .lock()
            .unwrap()
            .iter()
            .copied()
            .min()
            .expect("delay recorded");
        assert!(
            second_min >= Duration::from_millis(249),
            "expected >=249ms repaint delay after predicted_dt subtraction, got {second_min:?}"
        );
    }
}
