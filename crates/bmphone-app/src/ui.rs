//! MODULE_CONTRACT: Frameless rounded Ubuntu GNOME (`Libadwaita + Yaru`) single-window interface (`BmphoneApp`) with draggable HeaderBar, vector icons, tactile segmented tabs/pills, Contacts-first workflow, multi-line active call screen with 4 dot-array visualizers, and live visualizer preview in `Settings -> Audio`.
//! INVARIANTS: `#![forbid(unsafe_code)]`; `eframe::App::update` never performs blocking network, disk, or keyring I/O directly—all mutations dispatch typed `UiCommand` intents to `PhoneController`; zero broken Unicode control/icon glyphs (`▾`, `🔒`, `↙`, `↗`, `⌫`, `×`); zero secondary popup OS windows.
//! SAFETY_AND_RT: Immediate-mode rendering over immutable `AppStateSnapshot`; background D-Bus/SIP wakeups unhide and focus the window cleanly across Wayland and X11.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bmphone_core::{
    find_ringtone_preset, AccountId, AccountProfile, AccountRegistrationStatus, ActiveCallLine,
    AppStateSnapshot, CallDirectionRecord, CallLinePhase, CallOutcomeRecord, CodecChoice,
    ContactEntry, ContactId, DtmfMode, InstanceWakeEvent, LogLevel, MicTestPhase, PhoneController,
    RecentsFilter, RedactedSecret, SingleInstanceHandle, SipTransportKind, SrtpPolicy,
    StorageManager, ThemeDetector, ThemeMode, UiCommand, VisualizerStyle, VoiceVisSnapshot,
    RINGTONE_PRESETS,
};
use egui::{
    Align, Color32, CornerRadius, Frame, Id, LayerId, Layout, Margin, Order, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::theme::{apply_gnome_yaru_theme, GnomeYaruPalette};
use crate::visualizer::{draw_voice_visualizer, VisualizerMotionState};
use crate::widgets::{
    bottom_nav_bar, card_frame, circle_icon_button, inline_pill_selector, outline_pill_button,
    outline_pill_sized, paint_backspace_icon, paint_call_arrow, paint_chevron_down, paint_close_x,
    paint_hash_icon, segmented_tabs, solid_button, solid_button_sized, styled_input,
    styled_input_with,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrimaryTab {
    Contacts,
    Dialpad,
    Recents,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsSection {
    Accounts,
    Audio,
    Logs,
}

#[derive(Debug, Clone, Default)]
struct ContactDraft {
    editing_id: Option<ContactId>,
    display_name: String,
    target: String,
    preferred_account: Option<AccountId>,
}

#[derive(Debug, Clone)]
struct AccountDraft {
    editing_id: Option<AccountId>,
    label: String,
    display_name: String,
    username: String,
    password: String,
    domain: String,
    registrar_host: String,
    registrar_port: String,
    transport: SipTransportKind,
    srtp_policy: SrtpPolicy,
    allow_lab_cleartext_sdes: bool,
    tls_accept_invalid_certs: bool,
    tls_server_name: String,
    tls_ca_cert_pem: Option<String>,
    expires_secs: u32,
    dtmf_mode: DtmfMode,
    preferred_codecs: Vec<CodecChoice>,
    enabled: bool,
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
        }
    }
}

/// Top-level `eframe::App` state for the compact frameless `bmphone` desktop window.
pub struct BmphoneApp {
    controller: PhoneController,
    theme_detector: Arc<dyn ThemeDetector>,
    single_instance: SingleInstanceHandle,
    applied_theme: Option<ThemeMode>,
    palette: GnomeYaruPalette,
    tab: PrimaryTab,
    settings_section: SettingsSection,
    was_in_audio_settings: bool,
    header_menu_open: bool,
    dismiss_call_overlay: bool,
    show_incall_dtmf: bool,
    show_incall_transfer: bool,
    transfer_target: String,
    search_or_uri: String,
    dialpad_input: String,
    recents_filter: RecentsFilter,
    contact_form_open: bool,
    contact_draft: ContactDraft,
    account_form_open: bool,
    account_draft: AccountDraft,
    log_level_filter: LogLevel,
    call_vis_motion: VisualizerMotionState,
    preview_vis_motion: VisualizerMotionState,
    status_banner: Option<(String, bool)>,
    allow_close_now: bool,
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
            transfer_target: String::new(),
            search_or_uri: String::new(),
            dialpad_input: String::new(),
            recents_filter: RecentsFilter::All,
            contact_form_open: false,
            contact_draft: ContactDraft::default(),
            account_form_open: false,
            account_draft: AccountDraft::default(),
            log_level_filter: LogLevel::Info,
            call_vis_motion: VisualizerMotionState::default(),
            preview_vis_motion: VisualizerMotionState::default(),
            status_banner: None,
            allow_close_now: false,
        }
    }

    fn dispatch(&mut self, cmd: UiCommand) {
        match self.controller.handle_command(cmd) {
            Ok(Some(saved_path)) => {
                self.status_banner = Some((
                    format!("Saved Black-Box JSON: {}", saved_path.display()),
                    false,
                ));
            }
            Ok(None) => {}
            Err(err) => {
                self.status_banner = Some((err.to_string(), true));
            }
        }
    }

    fn raise_and_focus_window(&mut self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn handle_close_action(&mut self, ctx: &egui::Context, snap: &AppStateSnapshot) {
        if snap.preferences.close_to_tray && snap.tray_available {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else {
            self.allow_close_now = true;
            let _ = self.controller.handle_command(UiCommand::Shutdown);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn render_header_bar(&mut self, ui: &mut Ui, ctx: &egui::Context, snap: &AppStateSnapshot) {
        let pal = self.palette;
        ui.horizontal(|ui| {
            let (dot_color, pill_text) = if snap.preferences.do_not_disturb {
                (pal.red_danger, "Do Not Disturb".to_string())
            } else if snap.accounts.is_empty() {
                (pal.fg_muted, "Add SIP Account".to_string())
            } else {
                let default_acc = snap
                    .default_outbound_account
                    .as_ref()
                    .and_then(|id| snap.accounts.iter().find(|a| &a.profile.id == id))
                    .or_else(|| snap.accounts.first());

                if let Some(acc) = default_acc {
                    let c = match acc.status {
                        AccountRegistrationStatus::Registered { .. } => pal.green_online,
                        AccountRegistrationStatus::Registering
                        | AccountRegistrationStatus::Unregistering => pal.amber_warn,
                        AccountRegistrationStatus::Failed { .. } => pal.red_danger,
                        AccountRegistrationStatus::Disabled => pal.fg_muted,
                    };
                    let txt = format!(
                        "{} · {} online",
                        acc.profile.label, snap.online_account_count
                    );
                    (c, txt)
                } else {
                    (pal.fg_muted, "No Active Line".to_string())
                }
            };

            let pill_resp = Frame::new()
                .fill(pal.bg_subtle)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(Margin::symmetric(12, 7))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 7.0;
                        let (dot_rect, _) =
                            ui.allocate_exact_size(Vec2::new(9.0, 16.0), Sense::hover());
                        ui.painter()
                            .circle_filled(dot_rect.center(), 4.5, dot_color);
                        ui.label(
                            RichText::new(pill_text)
                                .size(14.0)
                                .color(pal.fg_primary)
                                .strong(),
                        );
                        let (chev_rect, _) =
                            ui.allocate_exact_size(Vec2::new(12.0, 16.0), Sense::hover());
                        paint_chevron_down(ui.painter(), chev_rect.center(), 11.5, pal.fg_muted);
                    });
                })
                .response
                .interact(Sense::click());

            if pill_resp.clicked() {
                self.header_menu_open = !self.header_menu_open;
            }

            let show_return_call = !snap.active_calls.is_empty() && self.dismiss_call_overlay;
            let right_reserve = if show_return_call { 144.0 } else { 78.0 };
            let drag_w = (ui.available_width() - right_reserve).max(8.0);
            let (_, drag_resp) =
                ui.allocate_exact_size(Vec2::new(drag_w, 34.0), Sense::click_and_drag());
            if (drag_resp.hovered() && ctx.input(|i| i.pointer.primary_pressed()))
                || drag_resp.drag_started()
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                if circle_icon_button(ui, &pal, 34.0, false, |p, c, col| {
                    paint_close_x(p, c, 13.5, col);
                })
                .on_hover_text(if snap.preferences.close_to_tray && snap.tray_available {
                    "Hide to tray"
                } else {
                    "Close"
                })
                .clicked()
                {
                    self.handle_close_action(ctx, snap);
                }

                let pad_active = self.tab == PrimaryTab::Dialpad
                    && (snap.active_calls.is_empty() || self.dismiss_call_overlay);
                if circle_icon_button(ui, &pal, 34.0, pad_active, |p, c, col| {
                    paint_hash_icon(p, c, 14.5, col);
                })
                .on_hover_text("Dialpad")
                .clicked()
                {
                    self.dismiss_call_overlay = true;
                    self.tab = if self.tab == PrimaryTab::Dialpad {
                        PrimaryTab::Contacts
                    } else {
                        PrimaryTab::Dialpad
                    };
                }

                if show_return_call
                    && solid_button_sized(
                        ui,
                        &format!("Call ({})", snap.active_calls.len()),
                        pal.green_online,
                        Vec2::new(66.0, 32.0),
                    )
                    .clicked()
                {
                    self.dismiss_call_overlay = false;
                }
            });
        });

        if self.header_menu_open {
            ui.add_space(6.0);
            self.render_account_popover(ui, snap);
        }
    }

    fn render_account_popover(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        card_frame(&pal).show(ui, |ui| {
            ui.label(
                RichText::new("Outbound Line (all ON accounts receive calls):")
                    .size(11.5)
                    .color(pal.fg_muted),
            );
            ui.add_space(2.0);
            for acc in &snap.accounts {
                let status_color = match acc.status {
                    AccountRegistrationStatus::Registered { .. } => pal.green_online,
                    AccountRegistrationStatus::Registering
                    | AccountRegistrationStatus::Unregistering => pal.amber_warn,
                    AccountRegistrationStatus::Failed { .. } => pal.red_danger,
                    AccountRegistrationStatus::Disabled => pal.fg_muted,
                };
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(8.0, 18.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 3.8, status_color);
                    let label = format!(
                        "{} ({}) · {}",
                        acc.profile.label,
                        acc.profile.username,
                        acc.status.short_label()
                    );
                    let resp = ui.add(
                        egui::Label::new(RichText::new(label).size(12.5).color(
                            if acc.is_default_outbound {
                                pal.accent_yaru
                            } else {
                                pal.fg_primary
                            },
                        ))
                        .sense(Sense::click()),
                    );
                    if resp.clicked() {
                        self.dispatch(UiCommand::SetDefaultOutboundAccount {
                            account_id: Some(acc.profile.id.clone()),
                        });
                        self.header_menu_open = false;
                    }
                    if acc.is_default_outbound {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new("Active").size(11.0).color(pal.accent_yaru));
                        });
                    }
                });
            }

            ui.separator();
            ui.horizontal(|ui| {
                let mut dnd = snap.preferences.do_not_disturb;
                if ui.checkbox(&mut dnd, "Do Not Disturb").changed() {
                    self.dispatch(UiCommand::SetDoNotDisturb { enabled: dnd });
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if outline_pill_sized(ui, &pal, "Manage…", false, Vec2::new(72.0, 26.0), 12.0)
                        .clicked()
                    {
                        self.header_menu_open = false;
                        self.dismiss_call_overlay = true;
                        self.tab = PrimaryTab::Settings;
                        self.settings_section = SettingsSection::Accounts;
                    }
                    if outline_pill_sized(ui, &pal, "Reconnect", false, Vec2::new(82.0, 26.0), 12.0)
                        .on_hover_text(
                            "Rebind SIP transport sockets and re-REGISTER enabled accounts",
                        )
                        .clicked()
                    {
                        self.header_menu_open = false;
                        self.dispatch(UiCommand::ReconnectNetwork);
                    }
                });
            });
        });
    }

    fn render_call_view(&mut self, ui: &mut Ui, ctx: &egui::Context, snap: &AppStateSnapshot) {
        let pal = self.palette;

        // Multi-line switcher strip matching the segmented Libadwaita call card
        if snap.active_calls.len() > 1 {
            Frame::new()
                .fill(pal.bg_subtle)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(4))
                .show(ui, |ui| {
                    let count = snap.active_calls.len().min(3);
                    ui.columns(count, |cols| {
                        for (idx, line) in snap.active_calls.iter().take(count).enumerate() {
                            let is_active = line.has_audio_focus;
                            let title = line.peer_display.as_deref().unwrap_or(&line.peer_target);
                            let tag = match line.phase {
                                CallLinePhase::Incoming => "Incoming",
                                CallLinePhase::OnHold { .. } => "On Hold",
                                _ if is_active => "Active",
                                _ => "Line",
                            };
                            let sub = format!("{} · {tag}", format_call_timer(line));
                            let pill_frame = Frame::new()
                                .fill(if is_active {
                                    pal.bg_card
                                } else {
                                    Color32::TRANSPARENT
                                })
                                .stroke(if is_active {
                                    Stroke::new(1.0_f32, pal.border)
                                } else {
                                    Stroke::NONE
                                })
                                .corner_radius(CornerRadius::same(9))
                                .inner_margin(Margin::symmetric(8, 5));
                            let resp = pill_frame
                                .show(&mut cols[idx], |ui| {
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 1.0;
                                        ui.label(
                                            RichText::new(format!(
                                                "{title} ({})",
                                                line.account_label
                                            ))
                                            .size(12.0)
                                            .color(if is_active {
                                                pal.fg_primary
                                            } else {
                                                pal.fg_muted
                                            })
                                            .strong(),
                                        );
                                        ui.label(
                                            RichText::new(sub)
                                                .monospace()
                                                .size(11.0)
                                                .color(pal.fg_muted),
                                        );
                                    });
                                })
                                .response
                                .interact(Sense::click());
                            if resp.clicked() {
                                if line.phase == CallLinePhase::Incoming {
                                    self.dispatch(UiCommand::Answer {
                                        account_id: line.account_id.clone(),
                                        call_id: line.call_id.clone(),
                                    });
                                } else {
                                    self.dispatch(UiCommand::FocusCall {
                                        account_id: line.account_id.clone(),
                                        call_id: line.call_id.clone(),
                                    });
                                }
                            }
                        }
                    });
                });
            ui.add_space(6.0);
        }

        let selected: &ActiveCallLine = snap
            .active_calls
            .iter()
            .find(|c| c.phase == CallLinePhase::Incoming)
            .or_else(|| snap.active_calls.iter().find(|c| c.has_audio_focus))
            .unwrap_or(&snap.active_calls[0]);

        if selected.phase == CallLinePhase::Incoming {
            self.render_incoming_card(ui, selected);
            return;
        }

        // Peer identity + style badge header row matching Screenshot 2
        ui.horizontal(|ui| {
            let text_w = (ui.available_width() - 188.0).max(90.0);
            ui.allocate_ui_with_layout(
                Vec2::new(text_w, 44.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let name = selected
                        .peer_display
                        .as_deref()
                        .unwrap_or(&selected.peer_target);
                    ui.add(
                        egui::Label::new(
                            RichText::new(name)
                                .size(18.5)
                                .color(pal.fg_primary)
                                .strong(),
                        )
                        .truncate(),
                    );
                    let codec_str = selected
                        .negotiated_codec
                        .as_deref()
                        .unwrap_or("Negotiating");
                    let sec_str = if selected.srtp_active { " · SRTP" } else { "" };
                    let timer = format_call_timer(selected);
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{} · {codec_str}{sec_str} · {timer}",
                                selected.account_label
                            ))
                            .monospace()
                            .size(13.0)
                            .color(pal.fg_muted),
                        )
                        .truncate(),
                    );
                },
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let style = snap.preferences.audio.visualizer.style;
                if outline_pill_sized(
                    ui,
                    &pal,
                    style.short_label(),
                    false,
                    Vec2::new(92.0, 30.0),
                    12.5,
                )
                .on_hover_text(format!("Style: {} (click to cycle)", style.label()))
                .clicked()
                {
                    let next_style = style.next();
                    self.dispatch(UiCommand::SetVisualizerStyle { style: next_style });
                }

                let aec_on = snap.preferences.audio.aec3_enabled;
                let aec_label = if aec_on { "AEC: ON" } else { "AEC: OFF" };
                if outline_pill_sized(ui, &pal, aec_label, aec_on, Vec2::new(82.0, 30.0), 12.5)
                    .on_hover_text(
                        "Toggle internal AEC3 echo cancellation live (OFF = clean direct audio)",
                    )
                    .clicked()
                {
                    self.dispatch(UiCommand::SetAecEnabled { enabled: !aec_on });
                }
            });
        });

        ui.add_space(4.0);
        let time_secs = ctx.input(|i| i.time);
        if draw_voice_visualizer(
            ui,
            time_secs,
            &snap.voice_vis,
            &snap.preferences.audio.visualizer,
            &mut self.call_vis_motion,
            &pal,
        ) {
            let next_style = snap.preferences.audio.visualizer.style.next();
            self.dispatch(UiCommand::SetVisualizerStyle { style: next_style });
        }

        if !selected.dtmf_history.is_empty() || selected.last_transfer_status.is_some() {
            let mut parts: Vec<String> = Vec::new();
            if !selected.dtmf_history.is_empty() {
                parts.push(format!("DTMF: {}", selected.dtmf_history));
            }
            if let Some(ref xfer) = selected.last_transfer_status {
                parts.push(format!("Xfer: {xfer}"));
            }
            ui.add_space(2.0);
            ui.label(
                RichText::new(parts.join(" · "))
                    .monospace()
                    .size(12.0)
                    .color(pal.fg_muted),
            );
        }

        if self.show_incall_dtmf {
            if !ctx.wants_keyboard_input() {
                let events = ctx.input(|i| i.events.clone());
                for ev in events {
                    if let egui::Event::Text(text) = ev {
                        for ch in text.chars() {
                            if matches!(ch, '0'..='9' | '*' | '#') {
                                self.dispatch(UiCommand::SendDtmf {
                                    account_id: selected.account_id.clone(),
                                    call_id: selected.call_id.clone(),
                                    digit: ch,
                                });
                            }
                        }
                    }
                }
            }
            ui.add_space(4.0);
            ui.columns(6, |cols| {
                for (i, ch) in ['1', '2', '3', '4', '5', '6'].into_iter().enumerate() {
                    if outline_pill_button(&mut cols[i], &pal, &ch.to_string(), false, 28.0)
                        .clicked()
                    {
                        self.dispatch(UiCommand::SendDtmf {
                            account_id: selected.account_id.clone(),
                            call_id: selected.call_id.clone(),
                            digit: ch,
                        });
                    }
                }
            });
            ui.columns(6, |cols| {
                for (i, ch) in ['7', '8', '9', '*', '0', '#'].into_iter().enumerate() {
                    if outline_pill_button(&mut cols[i], &pal, &ch.to_string(), false, 28.0)
                        .clicked()
                    {
                        self.dispatch(UiCommand::SendDtmf {
                            account_id: selected.account_id.clone(),
                            call_id: selected.call_id.clone(),
                            digit: ch,
                        });
                    }
                }
            });
        }

        if self.show_incall_transfer {
            ui.add_space(4.0);
            if let Some(consult) = snap
                .active_calls
                .iter()
                .find(|c| c.account_id == selected.account_id && c.call_id != selected.call_id)
            {
                let consult_name = consult
                    .peer_display
                    .as_deref()
                    .unwrap_or(&consult.peer_target);
                if solid_button(
                    ui,
                    &format!("Complete Attended Xfer -> {consult_name}"),
                    pal.green_online,
                    34.0,
                )
                .clicked()
                {
                    self.show_incall_transfer = false;
                    self.dispatch(UiCommand::AttendedTransfer {
                        account_id: selected.account_id.clone(),
                        call_id: selected.call_id.clone(),
                        target_call_id: consult.call_id.clone(),
                    });
                }
                ui.add_space(4.0);
            }

            if outline_pill_button(ui, &pal, "+ Consult Call (2nd Line)", false, 30.0).clicked() {
                self.dismiss_call_overlay = true;
                self.tab = PrimaryTab::Dialpad;
            }
            ui.add_space(4.0);

            ui.horizontal(|ui| {
                let gap = ui.spacing().item_spacing.x;
                let input_w = (ui.available_width() - 66.0 - gap - 2.0).max(120.0);
                styled_input_with(
                    ui,
                    &pal,
                    &mut self.transfer_target,
                    "Transfer to URI or ext…",
                    false,
                    false,
                    false,
                    input_w,
                );
                if solid_button_sized(ui, "Send", pal.accent_yaru, Vec2::new(66.0, 36.0)).clicked()
                    && !self.transfer_target.trim().is_empty()
                {
                    let target = self.transfer_target.trim().to_string();
                    self.transfer_target.clear();
                    self.show_incall_transfer = false;
                    self.dispatch(UiCommand::BlindTransfer {
                        account_id: selected.account_id.clone(),
                        call_id: selected.call_id.clone(),
                        target,
                    });
                }
            });
        }

        ui.add_space(6.0);
        let is_held = selected.phase.is_locally_held();
        ui.columns(4, |cols| {
            if outline_pill_button(
                &mut cols[0],
                &pal,
                if snap.muted { "Unmute" } else { "Mute" },
                snap.muted,
                38.0,
            )
            .clicked()
            {
                self.dispatch(UiCommand::SetMuted { muted: !snap.muted });
            }

            if outline_pill_button(
                &mut cols[1],
                &pal,
                if is_held { "Resume" } else { "Hold" },
                is_held,
                38.0,
            )
            .clicked()
            {
                self.dispatch(UiCommand::SetHold {
                    account_id: selected.account_id.clone(),
                    call_id: selected.call_id.clone(),
                    hold: !is_held,
                });
            }

            if outline_pill_button(&mut cols[2], &pal, "DTMF", self.show_incall_dtmf, 38.0)
                .clicked()
            {
                self.show_incall_dtmf = !self.show_incall_dtmf;
            }

            if outline_pill_button(&mut cols[3], &pal, "Xfer", self.show_incall_transfer, 38.0)
                .clicked()
            {
                self.show_incall_transfer = !self.show_incall_transfer;
            }
        });

        ui.add_space(6.0);
        if solid_button(ui, "End Active Call", pal.red_danger, 44.0).clicked() {
            self.dispatch(UiCommand::Hangup {
                account_id: selected.account_id.clone(),
                call_id: selected.call_id.clone(),
            });
        }
    }

    fn render_incoming_card(&mut self, ui: &mut Ui, call: &ActiveCallLine) {
        let pal = self.palette;
        ui.add_space(16.0);
        card_frame(&pal).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                Frame::new()
                    .fill(pal.bg_subtle)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::symmetric(12, 4))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("Incoming Call · {}", call.account_label))
                                .size(12.0)
                                .color(pal.fg_muted),
                        );
                    });

                ui.add_space(18.0);
                let title = call.peer_display.as_deref().unwrap_or(&call.peer_target);
                ui.label(
                    RichText::new(title)
                        .size(19.0)
                        .color(pal.fg_primary)
                        .strong(),
                );
                ui.label(
                    RichText::new(&call.peer_target)
                        .monospace()
                        .size(12.5)
                        .color(pal.fg_muted),
                );
                ui.add_space(24.0);

                ui.columns(2, |cols| {
                    if solid_button(&mut cols[0], "Decline", pal.red_danger, 40.0).clicked() {
                        self.dispatch(UiCommand::Hangup {
                            account_id: call.account_id.clone(),
                            call_id: call.call_id.clone(),
                        });
                    }
                    if solid_button(&mut cols[1], "Answer", pal.green_online, 40.0).clicked() {
                        self.dispatch(UiCommand::Answer {
                            account_id: call.account_id.clone(),
                            call_id: call.call_id.clone(),
                        });
                    }
                });
                ui.add_space(6.0);
            });
        });
    }

    fn render_contacts_tab(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        ui.horizontal(|ui| {
            let gap = ui.spacing().item_spacing.x;
            let search_w = (ui.available_width() - 74.0 - gap - 2.0).max(130.0);
            let search_resp = styled_input_with(
                ui,
                &pal,
                &mut self.search_or_uri,
                "Search or enter SIP URI…",
                false,
                false,
                false,
                search_w,
            );
            if search_resp.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                && !self.search_or_uri.trim().is_empty()
            {
                let target = self.search_or_uri.trim().to_string();
                self.dismiss_call_overlay = false;
                self.dispatch(UiCommand::Dial {
                    account_id: None,
                    target,
                });
            }

            if solid_button_sized(ui, "+ Add", pal.accent_yaru, Vec2::new(74.0, 42.0)).clicked() {
                self.contact_form_open = !self.contact_form_open;
                if self.contact_form_open {
                    self.contact_draft = ContactDraft {
                        target: self.search_or_uri.trim().to_string(),
                        preferred_account: snap.default_outbound_account.clone(),
                        ..Default::default()
                    };
                }
            }
        });

        let filtered = StorageManager::search_contacts(&snap.contacts, &self.search_or_uri);
        if !self.search_or_uri.trim().is_empty() && filtered.is_empty() {
            ui.add_space(4.0);
            card_frame(&pal).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Dial '{}'", self.search_or_uri.trim()))
                            .monospace()
                            .size(12.5)
                            .color(pal.fg_primary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if solid_button_sized(ui, "Call", pal.green_online, Vec2::new(64.0, 30.0))
                            .clicked()
                        {
                            let target = self.search_or_uri.trim().to_string();
                            self.dismiss_call_overlay = false;
                            self.dispatch(UiCommand::Dial {
                                account_id: None,
                                target,
                            });
                        }
                    });
                });
            });
        }

        if self.contact_form_open {
            ui.add_space(4.0);
            self.render_contact_editor(ui, snap);
        }

        ui.add_space(4.0);
        ScrollArea::vertical()
            .id_salt("contacts-scroll")
            .show(ui, |ui| {
                if filtered.is_empty() && self.search_or_uri.trim().is_empty() {
                    ui.add_space(18.0);
                    card_frame(&pal).show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("Your directory is empty")
                                    .size(14.5)
                                    .color(pal.fg_primary)
                                    .strong(),
                            );
                            ui.label(
                                RichText::new("Save contacts here or directly from Recents.")
                                    .size(12.0)
                                    .color(pal.fg_muted),
                            );
                            if snap.accounts.is_empty() {
                                ui.add_space(8.0);
                                if solid_button_sized(
                                    ui,
                                    "Add SIP Account",
                                    pal.accent_yaru,
                                    Vec2::new(148.0, 34.0),
                                )
                                .clicked()
                                {
                                    self.tab = PrimaryTab::Settings;
                                    self.settings_section = SettingsSection::Accounts;
                                    self.account_form_open = true;
                                }
                            }
                            ui.add_space(4.0);
                        });
                    });
                    return;
                }

                card_frame(&pal).show(ui, |ui| {
                    for (idx, contact) in filtered.iter().enumerate() {
                        if idx > 0 {
                            ui.separator();
                        }
                        ui.horizontal(|ui| {
                            let text_w = (ui.available_width() - 166.0).max(80.0);
                            ui.allocate_ui_with_layout(
                                Vec2::new(text_w, 38.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&contact.display_name)
                                                .color(pal.fg_primary)
                                                .strong(),
                                        )
                                        .truncate(),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&contact.target)
                                                .monospace()
                                                .size(13.0)
                                                .color(pal.fg_muted),
                                        )
                                        .truncate(),
                                    );
                                },
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if solid_button_sized(
                                    ui,
                                    "Call",
                                    pal.green_online,
                                    Vec2::new(64.0, 34.0),
                                )
                                .clicked()
                                {
                                    self.dismiss_call_overlay = false;
                                    self.dispatch(UiCommand::Dial {
                                        account_id: contact.preferred_account.clone(),
                                        target: contact.target.clone(),
                                    });
                                }
                                if circle_icon_button(ui, &pal, 28.0, false, |p, c, col| {
                                    paint_close_x(p, c, 11.0, col);
                                })
                                .on_hover_text("Delete contact")
                                .clicked()
                                {
                                    self.dispatch(UiCommand::DeleteContact {
                                        contact_id: contact.id.clone(),
                                    });
                                }
                                if outline_pill_sized(
                                    ui,
                                    &pal,
                                    "Edit",
                                    false,
                                    Vec2::new(54.0, 30.0),
                                    13.0,
                                )
                                .clicked()
                                {
                                    self.contact_draft = ContactDraft {
                                        editing_id: Some(contact.id.clone()),
                                        display_name: contact.display_name.clone(),
                                        target: contact.target.clone(),
                                        preferred_account: contact.preferred_account.clone(),
                                    };
                                    self.contact_form_open = true;
                                }
                            });
                        });
                    }
                });
            });
    }

    fn render_contact_editor(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        card_frame(&pal).show(ui, |ui| {
            ui.label(
                RichText::new("Save Directory Contact")
                    .color(pal.fg_primary)
                    .strong()
                    .size(13.0),
            );
            styled_input(
                ui,
                &pal,
                &mut self.contact_draft.display_name,
                "Display Name (e.g. Alexey Kovalev)",
                false,
                false,
            );
            styled_input(
                ui,
                &pal,
                &mut self.contact_draft.target,
                "Extension or SIP URI (e.g. 1004@pbx.lan)",
                false,
                false,
            );

            if !snap.accounts.is_empty() {
                let selected_lbl = self
                    .contact_draft
                    .preferred_account
                    .as_ref()
                    .and_then(|id| snap.accounts.iter().find(|a| &a.profile.id == id))
                    .map(|a| a.profile.label.as_str())
                    .unwrap_or("Default Outbound Line");
                egui::ComboBox::from_id_salt("contact-pref-acc")
                    .selected_text(format!("Line: {selected_lbl}"))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.contact_draft.preferred_account,
                            None,
                            "Default Outbound Line",
                        );
                        for acc in &snap.accounts {
                            ui.selectable_value(
                                &mut self.contact_draft.preferred_account,
                                Some(acc.profile.id.clone()),
                                &acc.profile.label,
                            );
                        }
                    });
            }

            ui.columns(2, |cols| {
                if solid_button(&mut cols[0], "Save", pal.accent_yaru, 34.0).clicked() {
                    let id = self
                        .contact_draft
                        .editing_id
                        .clone()
                        .unwrap_or_else(|| ContactId(format!("c-{}", now_ms())));
                    let entry = ContactEntry {
                        id,
                        display_name: self.contact_draft.display_name.trim().to_string(),
                        target: self.contact_draft.target.trim().to_string(),
                        preferred_account: self.contact_draft.preferred_account.clone(),
                        notes: None,
                        created_at_epoch_ms: now_ms(),
                    };
                    self.dispatch(UiCommand::UpsertContact { contact: entry });
                    self.contact_form_open = false;
                }
                if outline_pill_button(&mut cols[1], &pal, "Cancel", false, 34.0).clicked() {
                    self.contact_form_open = false;
                }
            });
        });
    }

    fn render_dialpad_tab(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        ui.horizontal(|ui| {
            let gap = ui.spacing().item_spacing.x;
            let inp_w = (ui.available_width() - 40.0 - gap - 2.0).max(130.0);
            styled_input_with(
                ui,
                &pal,
                &mut self.dialpad_input,
                "Number or SIP URI",
                false,
                true,
                false,
                inp_w,
            );
            if circle_icon_button(ui, &pal, 40.0, false, |p, c, col| {
                paint_backspace_icon(p, c, 17.0, col);
            })
            .on_hover_text("Backspace")
            .clicked()
            {
                self.dialpad_input.pop();
            }
        });

        ui.add_space(8.0);
        let rows = [
            ['1', '2', '3'],
            ['4', '5', '6'],
            ['7', '8', '9'],
            ['*', '0', '#'],
        ];
        for row in rows {
            ui.columns(3, |cols| {
                for (i, ch) in row.into_iter().enumerate() {
                    if outline_pill_button(&mut cols[i], &pal, &ch.to_string(), false, 50.0)
                        .clicked()
                    {
                        self.dialpad_input.push(ch);
                        self.dispatch(UiCommand::PlayDtmfFeedback { digit: ch });
                    }
                }
            });
            ui.add_space(3.0);
        }

        ui.add_space(8.0);
        if solid_button(ui, "Call", pal.green_online, 44.0).clicked()
            && !self.dialpad_input.trim().is_empty()
        {
            let target = self.dialpad_input.trim().to_string();
            self.dismiss_call_overlay = false;
            self.dispatch(UiCommand::Dial {
                account_id: None,
                target,
            });
        }
    }

    fn render_recents_tab(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        ui.horizontal(|ui| {
            let seg_w = (ui.available_width() - 78.0).max(140.0);
            ui.allocate_ui(Vec2::new(seg_w, 42.0), |ui| {
                segmented_tabs(
                    ui,
                    &pal,
                    "recents_filter",
                    &[
                        (RecentsFilter::All, "All"),
                        (RecentsFilter::Missed, "Missed"),
                    ],
                    &mut self.recents_filter,
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !snap.recents.is_empty()
                    && outline_pill_sized(ui, &pal, "Clear", false, Vec2::new(66.0, 34.0), 13.0)
                        .clicked()
                {
                    self.dispatch(UiCommand::ClearRecents);
                }
            });
        });

        ui.add_space(4.0);
        let visible = StorageManager::filter_recents(&snap.recents, self.recents_filter);
        ScrollArea::vertical()
            .id_salt("recents-scroll")
            .show(ui, |ui| {
                if visible.is_empty() {
                    ui.add_space(18.0);
                    card_frame(&pal).show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new("No recent calls")
                                    .size(13.5)
                                    .color(pal.fg_muted),
                            );
                        });
                    });
                    return;
                }

                card_frame(&pal).show(ui, |ui| {
                    for (idx, item) in visible.iter().enumerate() {
                        if idx > 0 {
                            ui.separator();
                        }
                        let inbound = item.direction == CallDirectionRecord::Inbound;
                        let is_missed = item.outcome.is_missed();
                        let title = item.peer_display.as_deref().unwrap_or(&item.peer_target);
                        let already_saved = snap
                            .contacts
                            .iter()
                            .any(|c| c.target.eq_ignore_ascii_case(&item.peer_target));

                        ui.horizontal(|ui| {
                            let (arrow_rect, _) =
                                ui.allocate_exact_size(Vec2::new(14.0, 24.0), Sense::hover());
                            paint_call_arrow(
                                ui.painter(),
                                arrow_rect.center(),
                                12.0,
                                inbound,
                                if is_missed {
                                    pal.red_danger
                                } else {
                                    pal.fg_muted
                                },
                            );

                            let buttons_w = if already_saved { 72.0 } else { 142.0 };
                            let text_w = (ui.available_width() - buttons_w - 24.0).max(80.0);
                            ui.allocate_ui_with_layout(
                                Vec2::new(text_w, 38.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(title)
                                                .color(if is_missed {
                                                    pal.red_danger
                                                } else {
                                                    pal.fg_primary
                                                })
                                                .strong(),
                                        )
                                        .truncate(),
                                    );
                                    let subtitle = match &item.outcome {
                                        CallOutcomeRecord::Answered => {
                                            format!("{}s", item.duration_secs)
                                        }
                                        CallOutcomeRecord::Missed => "Missed".to_string(),
                                        CallOutcomeRecord::Declined => "Declined".to_string(),
                                        CallOutcomeRecord::Failed { reason, .. } => {
                                            format!("Failed ({reason})")
                                        }
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(subtitle).size(12.5).color(pal.fg_muted),
                                        )
                                        .truncate(),
                                    );
                                },
                            );

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if solid_button_sized(
                                    ui,
                                    "Call",
                                    pal.accent_yaru,
                                    Vec2::new(62.0, 32.0),
                                )
                                .clicked()
                                {
                                    self.dismiss_call_overlay = false;
                                    self.dispatch(UiCommand::Dial {
                                        account_id: Some(item.account_id.clone()),
                                        target: item.peer_target.clone(),
                                    });
                                }
                                if !already_saved
                                    && outline_pill_sized(
                                        ui,
                                        &pal,
                                        "+ Save",
                                        false,
                                        Vec2::new(64.0, 30.0),
                                        12.5,
                                    )
                                    .clicked()
                                {
                                    self.contact_draft = ContactDraft {
                                        editing_id: None,
                                        display_name: item.peer_display.clone().unwrap_or_default(),
                                        target: item.peer_target.clone(),
                                        preferred_account: Some(item.account_id.clone()),
                                    };
                                    self.contact_form_open = true;
                                    self.tab = PrimaryTab::Contacts;
                                }
                            });
                        });
                    }
                });
            });
    }

    fn render_settings_tab(&mut self, ui: &mut Ui, ctx: &egui::Context, snap: &AppStateSnapshot) {
        segmented_tabs(
            ui,
            &self.palette,
            "settings_sections",
            &[
                (SettingsSection::Accounts, "Accounts"),
                (SettingsSection::Audio, "Audio"),
                (SettingsSection::Logs, "Logs"),
            ],
            &mut self.settings_section,
        );
        ui.add_space(6.0);

        match self.settings_section {
            SettingsSection::Accounts => self.render_settings_accounts(ui, snap),
            SettingsSection::Audio => self.render_settings_audio(ui, ctx, snap),
            SettingsSection::Logs => self.render_settings_logs(ui, ctx, snap),
        }
    }

    fn render_settings_accounts(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("SIP Accounts")
                    .size(16.0)
                    .color(pal.fg_primary)
                    .strong(),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if solid_button_sized(ui, "+ Add Line", pal.accent_yaru, Vec2::new(102.0, 34.0))
                    .clicked()
                {
                    self.account_draft = AccountDraft::default();
                    self.account_form_open = !self.account_form_open;
                }
            });
        });

        ui.add_space(4.0);
        ScrollArea::vertical()
            .id_salt("settings-accounts-scroll")
            .show(ui, |ui| {
                if self.account_form_open {
                    self.render_account_editor(ui);
                    ui.add_space(6.0);
                }

                if snap.accounts.is_empty() && !self.account_form_open {
                    card_frame(&pal).show(ui, |ui| {
                        ui.label(
                            RichText::new("No SIP lines configured yet. Click '+ Add Line' above.")
                                .size(12.5)
                                .color(pal.fg_muted),
                        );
                    });
                } else if !snap.accounts.is_empty() {
                    card_frame(&pal).show(ui, |ui| {
                        for (idx, acc) in snap.accounts.iter().enumerate() {
                            if idx > 0 {
                                ui.separator();
                            }
                            ui.horizontal(|ui| {
                                let text_w = (ui.available_width() - 152.0).max(80.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(text_w, 38.0),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.y = 1.0;
                                        let def_tag = if acc.is_default_outbound {
                                            " · Default"
                                        } else {
                                            ""
                                        };
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!(
                                                    "{}{def_tag}",
                                                    acc.profile.label
                                                ))
                                                .color(pal.fg_primary)
                                                .strong(),
                                            )
                                            .truncate(),
                                        );
                                        let codecs_str = if acc.profile.preferred_codecs.len() > 1 {
                                            format!(
                                                "{}+{}",
                                                acc.profile.preferred_codecs[0].short_badge(),
                                                acc.profile.preferred_codecs.len() - 1
                                            )
                                        } else {
                                            acc.profile
                                                .preferred_codecs
                                                .first()
                                                .map(|c| c.short_badge().to_string())
                                                .unwrap_or_else(|| "PCMU".to_string())
                                        };
                                        let srtp_tag =
                                            if acc.profile.srtp_policy == SrtpPolicy::Disabled {
                                                ""
                                            } else {
                                                " · SRTP"
                                            };
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!(
                                                    "{} · {} · {codecs_str}{srtp_tag} · {}",
                                                    acc.profile.aor_display(),
                                                    acc.profile.transport.label(),
                                                    acc.status.short_label()
                                                ))
                                                .monospace()
                                                .size(12.0)
                                                .color(pal.fg_muted),
                                            )
                                            .truncate(),
                                        );
                                    },
                                );

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if circle_icon_button(ui, &pal, 28.0, false, |p, c, col| {
                                        paint_close_x(p, c, 11.0, col);
                                    })
                                    .on_hover_text("Remove account")
                                    .clicked()
                                    {
                                        self.dispatch(UiCommand::RemoveAccount {
                                            account_id: acc.profile.id.clone(),
                                        });
                                    }

                                    let on_fill = if acc.profile.enabled {
                                        pal.green_online
                                    } else {
                                        pal.fg_muted
                                    };
                                    if solid_button_sized(
                                        ui,
                                        if acc.profile.enabled { "ON" } else { "OFF" },
                                        on_fill,
                                        Vec2::new(48.0, 30.0),
                                    )
                                    .clicked()
                                    {
                                        self.dispatch(UiCommand::SetAccountEnabled {
                                            account_id: acc.profile.id.clone(),
                                            enabled: !acc.profile.enabled,
                                        });
                                    }

                                    if outline_pill_sized(
                                        ui,
                                        &pal,
                                        "Edit",
                                        false,
                                        Vec2::new(54.0, 30.0),
                                        13.0,
                                    )
                                    .clicked()
                                    {
                                        self.account_draft = AccountDraft {
                                            editing_id: Some(acc.profile.id.clone()),
                                            label: acc.profile.label.clone(),
                                            display_name: acc
                                                .profile
                                                .display_name
                                                .clone()
                                                .unwrap_or_default(),
                                            username: acc.profile.username.clone(),
                                            password: String::new(),
                                            domain: acc.profile.domain.clone(),
                                            registrar_host: acc.profile.registrar_host.clone(),
                                            registrar_port: acc.profile.registrar_port.to_string(),
                                            transport: acc.profile.transport,
                                            srtp_policy: acc.profile.srtp_policy,
                                            allow_lab_cleartext_sdes: acc
                                                .profile
                                                .allow_lab_cleartext_sdes,
                                            tls_accept_invalid_certs: acc
                                                .profile
                                                .tls_accept_invalid_certs,
                                            tls_server_name: acc
                                                .profile
                                                .tls_server_name
                                                .clone()
                                                .unwrap_or_default(),
                                            tls_ca_cert_pem: acc.profile.tls_ca_cert_pem.clone(),
                                            expires_secs: acc.profile.expires_secs,
                                            dtmf_mode: acc.profile.dtmf_mode,
                                            preferred_codecs: if acc
                                                .profile
                                                .preferred_codecs
                                                .is_empty()
                                            {
                                                CodecChoice::default_priority()
                                            } else {
                                                acc.profile.preferred_codecs.clone()
                                            },
                                            enabled: acc.profile.enabled,
                                        };
                                        self.account_form_open = true;
                                    }
                                });
                            });
                        }
                    });
                }
            });
    }

    fn render_account_editor(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        card_frame(&pal).show(ui, |ui| {
            ui.label(
                RichText::new("SIP Account Profile")
                    .size(13.5)
                    .color(pal.fg_primary)
                    .strong(),
            );
            styled_input(
                ui,
                &pal,
                &mut self.account_draft.label,
                "Profile Name (e.g. Work PBX)",
                false,
                false,
            );
            styled_input(
                ui,
                &pal,
                &mut self.account_draft.display_name,
                "Display Name (optional)",
                false,
                false,
            );
            styled_input(
                ui,
                &pal,
                &mut self.account_draft.username,
                "Username / Extension (e.g. 1001)",
                false,
                false,
            );
            styled_input(
                ui,
                &pal,
                &mut self.account_draft.password,
                "SIP Password (OS Keyring)",
                true,
                true,
            );
            styled_input(
                ui,
                &pal,
                &mut self.account_draft.domain,
                "SIP Domain (e.g. pbx.company.com)",
                false,
                false,
            );

            ui.horizontal(|ui| {
                let gap = ui.spacing().item_spacing.x;
                let host_w = (ui.available_width() - 74.0 - gap - 2.0).max(110.0);
                styled_input_with(
                    ui,
                    &pal,
                    &mut self.account_draft.registrar_host,
                    "Registrar Host",
                    false,
                    false,
                    false,
                    host_w,
                );
                styled_input_with(
                    ui,
                    &pal,
                    &mut self.account_draft.registrar_port,
                    "Port",
                    false,
                    true,
                    false,
                    74.0,
                );
            });

            let prev_tr = self.account_draft.transport;
            if inline_pill_selector(
                ui,
                &pal,
                "acc_transport",
                "Transport",
                &[
                    (SipTransportKind::Udp, "UDP"),
                    (SipTransportKind::Tcp, "TCP"),
                    (SipTransportKind::Tls, "TLS"),
                ],
                &mut self.account_draft.transport,
            ) && prev_tr != self.account_draft.transport
            {
                self.account_draft.registrar_port =
                    self.account_draft.transport.default_port().to_string();
            }

            inline_pill_selector(
                ui,
                &pal,
                "acc_srtp",
                "SRTP",
                &[
                    (SrtpPolicy::Disabled, "Off"),
                    (SrtpPolicy::SdesOptional, "Opt"),
                    (SrtpPolicy::SdesRequired, "Req"),
                ],
                &mut self.account_draft.srtp_policy,
            );

            inline_pill_selector(
                ui,
                &pal,
                "acc_dtmf",
                "DTMF",
                &[
                    (DtmfMode::Rfc4733, "RFC 4733"),
                    (DtmfMode::SipInfo, "INFO"),
                    (DtmfMode::Dual, "Both"),
                ],
                &mut self.account_draft.dtmf_mode,
            );

            if self.account_draft.transport == SipTransportKind::Tls {
                styled_input(
                    ui,
                    &pal,
                    &mut self.account_draft.tls_server_name,
                    "TLS SNI Hostname (optional)",
                    false,
                    false,
                );
                ui.checkbox(
                    &mut self.account_draft.tls_accept_invalid_certs,
                    "Accept self-signed TLS certs (Lab)",
                );
            } else if self.account_draft.srtp_policy == SrtpPolicy::SdesRequired {
                ui.label(
                    RichText::new("RFC 4568: SDES Required mandates TLS transport")
                        .size(11.5)
                        .color(pal.red_danger),
                );
                ui.checkbox(
                    &mut self.account_draft.allow_lab_cleartext_sdes,
                    "Allow Lab Cleartext SDES",
                );
            }

            ui.add_space(4.0);
            ui.label(
                RichText::new("Audio Codecs (Priority Order)")
                    .size(12.5)
                    .color(pal.fg_muted),
            );
            let mut ordered_codecs: Vec<(Option<usize>, CodecChoice)> = self
                .account_draft
                .preferred_codecs
                .iter()
                .enumerate()
                .map(|(i, &c)| (Some(i), c))
                .collect();
            for &codec in &CodecChoice::ALL {
                if !self.account_draft.preferred_codecs.contains(&codec) {
                    ordered_codecs.push((None, codec));
                }
            }
            for (rank_opt, codec) in ordered_codecs {
                ui.horizontal(|ui| {
                    let enabled = rank_opt.is_some();
                    let label = match rank_opt {
                        Some(idx) => format!("#{} {}", idx + 1, codec.label()),
                        None => format!("Off: {}", codec.label()),
                    };
                    if outline_pill_sized(ui, &pal, &label, enabled, Vec2::new(150.0, 26.0), 12.0)
                        .clicked()
                    {
                        if let Some(pos) = rank_opt {
                            if self.account_draft.preferred_codecs.len() > 1 {
                                self.account_draft.preferred_codecs.remove(pos);
                            }
                        } else {
                            self.account_draft.preferred_codecs.push(codec);
                        }
                    }

                    if let Some(idx) = rank_opt {
                        let len = self.account_draft.preferred_codecs.len();
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if idx + 1 < len
                                && outline_pill_sized(
                                    ui,
                                    &pal,
                                    "Dn",
                                    false,
                                    Vec2::new(38.0, 26.0),
                                    11.5,
                                )
                                .clicked()
                            {
                                self.account_draft.preferred_codecs.swap(idx, idx + 1);
                            }
                            if idx > 0
                                && outline_pill_sized(
                                    ui,
                                    &pal,
                                    "Up",
                                    false,
                                    Vec2::new(38.0, 26.0),
                                    11.5,
                                )
                                .clicked()
                            {
                                self.account_draft.preferred_codecs.swap(idx, idx - 1);
                            }
                        });
                    }
                });
            }

            ui.add_space(4.0);
            ui.columns(2, |cols| {
                if solid_button(&mut cols[0], "Save Line", pal.accent_yaru, 42.0).clicked() {
                    let id = self
                        .account_draft
                        .editing_id
                        .clone()
                        .unwrap_or_else(|| AccountId(format!("acc-{}", now_ms())));
                    let reg_host = if self.account_draft.registrar_host.trim().is_empty() {
                        self.account_draft.domain.trim().to_string()
                    } else {
                        self.account_draft.registrar_host.trim().to_string()
                    };
                    let port = self
                        .account_draft
                        .registrar_port
                        .trim()
                        .parse::<u16>()
                        .unwrap_or_else(|_| self.account_draft.transport.default_port());

                    let mut profile = AccountProfile::new(
                        id,
                        self.account_draft.label.trim(),
                        self.account_draft.username.trim(),
                        self.account_draft.domain.trim(),
                        reg_host,
                    );
                    profile.display_name = (!self.account_draft.display_name.trim().is_empty())
                        .then(|| self.account_draft.display_name.trim().to_string());
                    profile.registrar_port = port;
                    profile.transport = self.account_draft.transport;
                    profile.srtp_policy = self.account_draft.srtp_policy;
                    profile.allow_lab_cleartext_sdes = self.account_draft.allow_lab_cleartext_sdes;
                    profile.tls_accept_invalid_certs = self.account_draft.tls_accept_invalid_certs;
                    profile.tls_server_name =
                        (!self.account_draft.tls_server_name.trim().is_empty())
                            .then(|| self.account_draft.tls_server_name.trim().to_string());
                    profile.tls_ca_cert_pem = self.account_draft.tls_ca_cert_pem.clone();
                    profile.expires_secs = self.account_draft.expires_secs;
                    profile.dtmf_mode = self.account_draft.dtmf_mode;
                    if !self.account_draft.preferred_codecs.is_empty() {
                        profile.preferred_codecs = self.account_draft.preferred_codecs.clone();
                    }
                    profile.enabled = self.account_draft.enabled;

                    let pw = if self.account_draft.password.is_empty() {
                        None
                    } else {
                        Some(RedactedSecret::new(self.account_draft.password.clone()))
                    };
                    match profile.validate() {
                        Ok(()) => {
                            self.account_draft.password.clear();
                            self.account_form_open = false;
                            self.dispatch(UiCommand::UpsertAccount {
                                profile,
                                password: pw,
                            });
                        }
                        Err(err) => {
                            self.status_banner = Some((err.to_string(), true));
                        }
                    }
                }
                if outline_pill_button(&mut cols[1], &pal, "Cancel", false, 42.0).clicked() {
                    self.account_draft.password.clear();
                    self.account_form_open = false;
                }
            });
        });
    }

    fn render_settings_audio(&mut self, ui: &mut Ui, ctx: &egui::Context, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let mut prefs = snap.preferences.clone();
        let mut changed = false;

        ScrollArea::vertical()
            .id_salt("settings-audio-scroll")
            .show(ui, |ui| {
                card_frame(&pal).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Audio Devices & Self-Test")
                                .size(14.5)
                                .color(pal.fg_primary)
                                .strong(),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if outline_pill_sized(
                                ui,
                                &pal,
                                "Refresh",
                                false,
                                Vec2::new(76.0, 28.0),
                                12.5,
                            )
                            .clicked()
                            {
                                self.dispatch(UiCommand::RefreshAudioDevices);
                            }
                        });
                    });

                    ui.add_space(4.0);
                    ui.label(RichText::new("Microphone").size(12.5).color(pal.fg_muted));
                    let selected_mic_label = prefs
                        .audio
                        .input_device
                        .as_deref()
                        .map(short_device_label)
                        .unwrap_or_else(|| "System Default (PipeWire)".to_string());
                    egui::ComboBox::from_id_salt("mic_device_combo")
                        .width(ui.available_width())
                        .selected_text(selected_mic_label)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(
                                    prefs.audio.input_device.is_none(),
                                    "System Default (PipeWire)",
                                )
                                .clicked()
                            {
                                prefs.audio.input_device = None;
                                changed = true;
                            }
                            for dev in &snap.audio_devices.inputs {
                                let is_sel = prefs.audio.input_device.as_deref() == Some(dev.as_str());
                                if ui
                                    .selectable_label(is_sel, short_device_label(dev))
                                    .clicked()
                                {
                                    prefs.audio.input_device = Some(dev.clone());
                                    changed = true;
                                }
                            }
                        });

                    // Live 48 kHz microphone VU level bar
                    ui.add_space(3.0);
                    let vu_w = ui.available_width();
                    let (vu_rect, _) =
                        ui.allocate_exact_size(Vec2::new(vu_w, 8.0), Sense::hover());
                    ui.painter()
                        .rect_filled(vu_rect, CornerRadius::same(4), pal.bg_subtle);
                    let vu_level = snap.mic_vu_level.clamp(0.0, 1.0);
                    if vu_level > 0.01 {
                        let fill_rect = egui::Rect::from_min_size(
                            vu_rect.min,
                            Vec2::new(vu_rect.width() * vu_level, vu_rect.height()),
                        );
                        let vu_color = if vu_level > 0.88 {
                            pal.red_danger
                        } else if vu_level > 0.68 {
                            pal.amber_warn
                        } else {
                            pal.green_online
                        };
                        ui.painter()
                            .rect_filled(fill_rect, CornerRadius::same(4), vu_color);
                    }

                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Mic Gain").size(12.5).color(pal.fg_muted));
                        changed |= ui
                            .add(
                                egui::Slider::new(&mut prefs.audio.mic_gain_db, -12.0..=24.0)
                                    .suffix(" dB")
                                    .fixed_decimals(0),
                            )
                            .changed();
                    });

                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Speakers / Output")
                            .size(12.5)
                            .color(pal.fg_muted),
                    );
                    let selected_spk_label = prefs
                        .audio
                        .output_device
                        .as_deref()
                        .map(short_device_label)
                        .unwrap_or_else(|| "System Default (PipeWire)".to_string());
                    egui::ComboBox::from_id_salt("spk_device_combo")
                        .width(ui.available_width())
                        .selected_text(selected_spk_label)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(
                                    prefs.audio.output_device.is_none(),
                                    "System Default (PipeWire)",
                                )
                                .clicked()
                            {
                                prefs.audio.output_device = None;
                                changed = true;
                            }
                            for dev in &snap.audio_devices.outputs {
                                let is_sel =
                                    prefs.audio.output_device.as_deref() == Some(dev.as_str());
                                if ui
                                    .selectable_label(is_sel, short_device_label(dev))
                                    .clicked()
                                {
                                    prefs.audio.output_device = Some(dev.clone());
                                    changed = true;
                                }
                            }
                        });

                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Speaker Gain").size(12.5).color(pal.fg_muted));
                        changed |= ui
                            .add(
                                egui::Slider::new(&mut prefs.audio.speaker_gain_db, -12.0..=18.0)
                                    .suffix(" dB")
                                    .fixed_decimals(0),
                            )
                            .changed();
                    });

                    ui.add_space(6.0);
                    ui.columns(2, |cols| {
                        let mic_btn_label = match snap.mic_test_phase {
                            MicTestPhase::Idle => "Test Mic (3s)".to_string(),
                            MicTestPhase::Recording { remaining_ms } => {
                                format!("Rec {:.1}s…", (remaining_ms as f32) / 1000.0)
                            }
                            MicTestPhase::PlayingBack { remaining_ms } => {
                                format!("Play {:.1}s…", (remaining_ms as f32) / 1000.0)
                            }
                        };
                        let mic_testing = snap.mic_test_phase != MicTestPhase::Idle;
                        if outline_pill_button(&mut cols[0], &pal, &mic_btn_label, mic_testing, 34.0)
                            .clicked()
                        {
                            self.dispatch(UiCommand::StartMicEchoTest);
                        }
                        if outline_pill_button(
                            &mut cols[1],
                            &pal,
                            "Test Speakers",
                            false,
                            34.0,
                        )
                        .clicked()
                        {
                            self.dispatch(UiCommand::PlaySpeakerTest);
                        }
                    });
                });

                ui.add_space(6.0);
                card_frame(&pal).show(ui, |ui| {
                    ui.label(
                        RichText::new("Ringtone & Echo Cancellation")
                            .size(14.5)
                            .color(pal.fg_primary)
                            .strong(),
                    );
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Ringtone").size(12.5).color(pal.fg_muted));
                        let active_preset = find_ringtone_preset(&prefs.audio.ringtone_id);
                        let combo_w = (ui.available_width() - 88.0).max(120.0);
                        egui::ComboBox::from_id_salt("ringtone_preset_combo")
                            .width(combo_w)
                            .selected_text(active_preset.label)
                            .show_ui(ui, |ui| {
                                for preset in RINGTONE_PRESETS {
                                    if ui
                                        .selectable_label(
                                            prefs.audio.ringtone_id == preset.id,
                                            preset.label,
                                        )
                                        .clicked()
                                    {
                                        prefs.audio.ringtone_id = preset.id.to_string();
                                        changed = true;
                                    }
                                }
                            });
                        if outline_pill_sized(
                            ui,
                            &pal,
                            "Preview",
                            false,
                            Vec2::new(76.0, 28.0),
                            12.5,
                        )
                        .clicked()
                        {
                            self.dispatch(UiCommand::PreviewRingtone {
                                ringtone_id: prefs.audio.ringtone_id.clone(),
                            });
                        }
                    });
                    let aec_btn_label = if prefs.audio.aec3_enabled {
                        "Echo Cancellation (AEC3): ON"
                    } else {
                        "Echo Cancellation (AEC3): OFF — Clean Audio"
                    };
                    if outline_pill_button(ui, &pal, aec_btn_label, prefs.audio.aec3_enabled, 34.0)
                        .clicked()
                    {
                        prefs.audio.aec3_enabled = !prefs.audio.aec3_enabled;
                        changed = true;
                    }
                    let telemetry_text = if !snap.active_calls.is_empty()
                        && prefs.audio.aec3_enabled
                    {
                        format!(
                            "AEC3 Live · Delay: {} ms · ERLE: {:.1} dB",
                            snap.aec_delay_ms, snap.aec_erle_db
                        )
                    } else {
                        "AEC3 Standby · Live delay & ERLE telemetry active during calls"
                            .to_string()
                    };
                    ui.label(
                        RichText::new(telemetry_text)
                            .monospace()
                            .size(11.5)
                            .color(pal.fg_muted),
                    );
                });

                ui.add_space(6.0);
                card_frame(&pal).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Voice Visualizer Style")
                                .color(pal.fg_primary)
                                .strong(),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            changed |= ui
                                .checkbox(&mut prefs.audio.visualizer.enabled, "Enabled")
                                .changed();
                        });
                    });

                    // 2x2 style selector pills
                    for pair in VisualizerStyle::ALL.chunks(2) {
                        ui.columns(2, |cols| {
                            for (i, &style) in pair.iter().enumerate() {
                                let selected = prefs.audio.visualizer.style == style;
                                if outline_pill_button(
                                    &mut cols[i],
                                    &pal,
                                    style.label(),
                                    selected,
                                    30.0,
                                )
                                .clicked()
                                {
                                    prefs.audio.visualizer.style = style;
                                    changed = true;
                                }
                            }
                        });
                    }

                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Sensitivity").size(12.5).color(pal.fg_muted));
                        changed |= ui
                            .add(
                                egui::Slider::new(
                                    &mut prefs.audio.visualizer.sensitivity,
                                    0.25..=2.5,
                                )
                                .show_value(true),
                            )
                            .changed();
                    });

                    // Live animated preview of the selected visualizer style (responds to live mic speech when active).
                    let t = ctx.input(|i| i.time);
                    let preview_vis = if snap.active_calls.is_empty() {
                        if snap.voice_vis.tx_rms > 0.03 {
                            snap.voice_vis
                        } else {
                            let wave = (t as f32 * 0.90).sin();
                            let synth_seq = ((t / 0.14).floor().max(0.0)) as u64;
                            let tx_on = wave > 0.0;
                            let tx_lvl = if tx_on { 0.18 + wave * 0.60 } else { 0.04 };
                            let rx_lvl = if !tx_on { 0.18 + (-wave) * 0.60 } else { 0.04 };
                            VoiceVisSnapshot {
                                tx_rms: tx_lvl,
                                tx_bands: [
                                    tx_lvl * (0.65 + 0.35 * (t as f32 * 1.9).sin().abs()),
                                    tx_lvl * (0.55 + 0.40 * (t as f32 * 2.7 + 0.6).cos().abs()),
                                    tx_lvl * (0.25 + 0.50 * (t as f32 * 3.8 + 1.1).sin().abs()),
                                ],
                                tx_frame_seq: if tx_on { synth_seq } else { synth_seq.saturating_sub(1) },
                                rx_rms: rx_lvl,
                                rx_bands: [
                                    rx_lvl * (0.60 + 0.35 * (t as f32 * 1.7 + 0.4).cos().abs()),
                                    rx_lvl * (0.60 + 0.35 * (t as f32 * 2.5).sin().abs()),
                                    rx_lvl * (0.25 + 0.45 * (t as f32 * 3.4 + 0.8).cos().abs()),
                                ],
                                rx_frame_seq: if !tx_on { synth_seq } else { synth_seq.saturating_sub(1) },
                            }
                        }
                    } else {
                        snap.voice_vis
                    };
                    if draw_voice_visualizer(
                        ui,
                        t,
                        &preview_vis,
                        &prefs.audio.visualizer,
                        &mut self.preview_vis_motion,
                        &pal,
                    ) {
                        prefs.audio.visualizer.style = prefs.audio.visualizer.style.next();
                        changed = true;
                    }
                });

                ui.add_space(6.0);
                card_frame(&pal).show(ui, |ui| {
                    ui.label(
                        RichText::new("Desktop Behavior")
                            .color(pal.fg_primary)
                            .strong(),
                    );
                    changed |= ui
                        .checkbox(
                            &mut prefs.close_to_tray,
                            "Close [×] hides window to background tray",
                        )
                        .changed();
                    if !snap.tray_available {
                        ui.label(
                            RichText::new("Note: No SNI tray watcher detected; launch bmphone again from GNOME Dash to raise window.")
                                .size(11.5)
                                .color(pal.fg_muted),
                        );
                    }
                });
            });

        if changed {
            self.dispatch(UiCommand::UpdatePreferences { preferences: prefs });
        }
    }

    fn render_settings_logs(&mut self, ui: &mut Ui, ctx: &egui::Context, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let prev_level = self.log_level_filter;
        ui.horizontal(|ui| {
            let seg_w = (ui.available_width() - 140.0).max(160.0);
            ui.allocate_ui(Vec2::new(seg_w, 42.0), |ui| {
                segmented_tabs(
                    ui,
                    &pal,
                    "log_level_tabs",
                    &[
                        (LogLevel::Info, "INFO+"),
                        (LogLevel::Warn, "WARN+"),
                        (LogLevel::Error, "ERROR"),
                    ],
                    &mut self.log_level_filter,
                );
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if outline_pill_sized(ui, &pal, "Clear", false, Vec2::new(64.0, 34.0), 13.0)
                    .clicked()
                {
                    self.dispatch(UiCommand::ClearLogs);
                }
                if outline_pill_sized(ui, &pal, "Copy", false, Vec2::new(64.0, 34.0), 13.0)
                    .clicked()
                {
                    let txt = self
                        .controller
                        .log_buffer()
                        .export_text(self.log_level_filter);
                    ctx.copy_text(txt);
                    self.status_banner =
                        Some(("Copied redacted logs to clipboard".to_string(), false));
                }
            });
        });

        if self.log_level_filter != prev_level {
            self.dispatch(UiCommand::SetLogFilterLevel {
                level: self.log_level_filter,
            });
        }

        ui.add_space(4.0);
        card_frame(&pal).show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt("logs-scroll")
                .max_height(280.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    if snap.logs.is_empty() {
                        ui.label(
                            RichText::new("No log entries at selected level.")
                                .monospace()
                                .size(13.0)
                                .color(pal.fg_muted),
                        );
                    } else {
                        for entry in &snap.logs {
                            let col = match entry.level {
                                LogLevel::Info => pal.fg_primary,
                                LogLevel::Warn => pal.amber_warn,
                                LogLevel::Error => pal.red_danger,
                            };
                            ui.label(
                                RichText::new(entry.format_line())
                                    .monospace()
                                    .size(13.0)
                                    .color(col),
                            );
                        }
                    }
                });
        });

        if let Some((acc_id, call_id)) = snap.last_black_box_call.clone() {
            ui.add_space(6.0);
            if outline_pill_button(ui, &pal, "Export Call Black-Box JSON", false, 34.0).clicked() {
                self.dispatch(UiCommand::ExportCallBlackBox {
                    account_id: acc_id,
                    call_id,
                });
            }
        }

        ui.add_space(6.0);
        if solid_button(ui, "Quit bmphone", pal.red_danger, 42.0).clicked() {
            self.allow_close_now = true;
            self.dispatch(UiCommand::Shutdown);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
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

        if !snap.active_calls.is_empty() || in_audio_settings {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        let pal = self.palette;

        egui::TopBottomPanel::top("header-bar")
            .show_separator_line(true)
            .frame(
                Frame::new()
                    .fill(pal.bg_card)
                    .corner_radius(CornerRadius {
                        nw: 16,
                        ne: 16,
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
                        sw: 16,
                        se: 16,
                    })
                    .inner_margin(Margin::ZERO),
            )
            .show(ctx, |ui| {
                let contacts_label = if snap.active_calls.is_empty() {
                    "Contacts"
                } else {
                    "Call / Contacts"
                };
                let active_nav = if (!snap.active_calls.is_empty() && !self.dismiss_call_overlay)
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
                        (PrimaryTab::Contacts, contacts_label),
                        (PrimaryTab::Recents, "Recents"),
                        (PrimaryTab::Settings, "Settings"),
                    ],
                    active_nav,
                ) {
                    if next_tab == PrimaryTab::Contacts && !snap.active_calls.is_empty() {
                        self.dismiss_call_overlay = false;
                    } else if !snap.active_calls.is_empty() {
                        self.dismiss_call_overlay = true;
                    }
                    self.tab = next_tab;
                }
            });

        egui::CentralPanel::default()
            .frame(Frame::new().fill(pal.bg_window).inner_margin(12.0))
            .show(ctx, |ui| {
                let mut clear_banner = false;
                if let Some((msg, is_err)) = &self.status_banner {
                    let border_col = if *is_err {
                        pal.red_danger
                    } else {
                        pal.green_online
                    };
                    Frame::new()
                        .fill(pal.bg_card)
                        .stroke(Stroke::new(1.0_f32, border_col))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(msg).size(12.0).color(pal.fg_primary));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if circle_icon_button(ui, &pal, 20.0, false, |p, c, col| {
                                        paint_close_x(p, c, 8.5, col);
                                    })
                                    .clicked()
                                    {
                                        clear_banner = true;
                                    }
                                });
                            });
                        });
                    ui.add_space(6.0);
                }
                if clear_banner {
                    self.status_banner = None;
                }

                if !snap.active_calls.is_empty() && !self.dismiss_call_overlay {
                    self.render_call_view(ui, ctx, &snap);
                } else {
                    match self.tab {
                        PrimaryTab::Contacts => self.render_contacts_tab(ui, &snap),
                        PrimaryTab::Dialpad => self.render_dialpad_tab(ui),
                        PrimaryTab::Recents => self.render_recents_tab(ui, &snap),
                        PrimaryTab::Settings => self.render_settings_tab(ui, ctx, &snap),
                    }
                }
            });

        // Paint crisp 1px rounded window border around the frameless shell.
        ctx.layer_painter(LayerId::new(
            Order::Foreground,
            Id::new("outer-window-border"),
        ))
        .rect_stroke(
            ctx.screen_rect().shrink(0.5),
            CornerRadius::same(16),
            Stroke::new(1.0_f32, pal.border),
            StrokeKind::Inside,
        );
    }
}

fn short_device_label(raw: &str) -> String {
    let line = raw.lines().next().unwrap_or(raw).trim();
    if line.chars().count() <= 34 {
        line.to_string()
    } else {
        let mut s: String = line.chars().take(33).collect();
        s.push('…');
        s
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_call_timer(call: &ActiveCallLine) -> String {
    match call.phase {
        CallLinePhase::Dialing => "Dialing…".to_string(),
        CallLinePhase::Ringing => "Ringing…".to_string(),
        CallLinePhase::Incoming => "Incoming…".to_string(),
        CallLinePhase::EarlyMedia => "Early Media…".to_string(),
        CallLinePhase::OnHold {
            local_hold,
            remote_hold,
        } => {
            let elapsed = call
                .connected_at_epoch_ms
                .map(|conn| {
                    let secs = now_ms().saturating_sub(conn) / 1_000;
                    format!("{:02}:{:02}", secs / 60, secs % 60)
                })
                .unwrap_or_else(|| "00:00".to_string());
            let prefix = if local_hold {
                "Hold"
            } else if remote_hold {
                "Peer Hold"
            } else {
                "Hold"
            };
            format!("{prefix} · {elapsed}")
        }
        CallLinePhase::Active => {
            let Some(conn_ms) = call.connected_at_epoch_ms else {
                return "00:00".to_string();
            };
            let secs = now_ms().saturating_sub(conn_ms) / 1_000;
            format!("{:02}:{:02}", secs / 60, secs % 60)
        }
    }
}
