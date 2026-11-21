//! MODULE_CONTRACT: Compact single-window Ubuntu GNOME (`eframe`/`egui`) desktop interface (`BmphoneApp`) implementing Contacts-first navigation, HeaderBar multi-account switching, on-demand `#` dialpad, Recents with `+ Save` to Contacts, multi-line active call screen with dot-array visualizers, and `Settings` (`Accounts`, `Audio`, `Logs`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; `eframe::App::update` never performs blocking network, disk, or keyring I/O directly—all mutations dispatch typed `UiCommand` intents to `PhoneController`; zero secondary OS popup windows.
//! SAFETY_AND_RT: Immediate-mode rendering over immutable `AppStateSnapshot`; background D-Bus/SIP wakeups unhide and focus the window cleanly across Wayland and X11.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bmphone_core::{
    AccountId, AccountProfile, AccountRegistrationStatus, ActiveCallLine, AppStateSnapshot,
    CallDirectionRecord, CallLinePhase, CallOutcomeRecord, ContactEntry, ContactId,
    InstanceWakeEvent, LogLevel, PhoneController, RecentsFilter, RedactedSecret,
    SingleInstanceHandle, SipTransportKind, SrtpPolicy, StorageManager, ThemeDetector, ThemeMode,
    UiCommand, VisualizerStyle,
};
use egui::{
    Align, Button, Color32, Frame, Layout, Margin, RichText, ScrollArea, Stroke, TextEdit, Ui,
};

use crate::theme::{apply_gnome_yaru_theme, GnomeYaruPalette};
use crate::visualizer::draw_voice_visualizer;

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
    username: String,
    password: String,
    domain: String,
    registrar_host: String,
    registrar_port: String,
    transport: SipTransportKind,
    srtp_policy: SrtpPolicy,
    tls_accept_invalid_certs: bool,
    enabled: bool,
}

impl Default for AccountDraft {
    fn default() -> Self {
        Self {
            editing_id: None,
            label: String::new(),
            username: String::new(),
            password: String::new(),
            domain: String::new(),
            registrar_host: String::new(),
            registrar_port: "5060".to_string(),
            transport: SipTransportKind::Udp,
            srtp_policy: SrtpPolicy::Disabled,
            tls_accept_invalid_certs: false,
            enabled: true,
        }
    }
}

/// Top-level `eframe::App` state for the compact `bmphone` desktop window.
pub struct BmphoneApp {
    controller: PhoneController,
    theme_detector: Arc<dyn ThemeDetector>,
    single_instance: SingleInstanceHandle,
    applied_theme: Option<ThemeMode>,
    palette: GnomeYaruPalette,
    tab: PrimaryTab,
    settings_section: SettingsSection,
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

    fn render_header_bar(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        ui.horizontal(|ui| {
            let (dot_color, pill_text) = if snap.preferences.do_not_disturb {
                (pal.red_danger, "Do Not Disturb ▾".to_string())
            } else if snap.accounts.is_empty() {
                (pal.fg_muted, "Add SIP Account ▾".to_string())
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
                        "{} · {} online ▾",
                        acc.profile.label, snap.online_account_count
                    );
                    (c, txt)
                } else {
                    (pal.fg_muted, "No Active Line ▾".to_string())
                }
            };

            let pill_resp = Frame::new()
                .fill(pal.bg_elevated)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(14.0)
                .inner_margin(Margin::symmetric(10, 5))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (dot_rect, _) =
                            ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                        ui.painter()
                            .circle_filled(dot_rect.center(), 4.0, dot_color);
                        ui.label(RichText::new(pill_text).size(12.5).strong());
                    });
                })
                .response
                .interact(egui::Sense::click());

            if pill_resp.clicked() {
                self.header_menu_open = !self.header_menu_open;
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let pad_active = self.tab == PrimaryTab::Dialpad && snap.active_calls.is_empty();
                let pad_btn = Button::new(RichText::new("#").monospace().strong())
                    .fill(if pad_active {
                        pal.accent_yaru
                    } else {
                        pal.bg_elevated
                    })
                    .corner_radius(8.0);
                if ui.add(pad_btn).on_hover_text("Toggle Keypad").clicked() {
                    self.dismiss_call_overlay = true;
                    self.tab = if self.tab == PrimaryTab::Dialpad {
                        PrimaryTab::Contacts
                    } else {
                        PrimaryTab::Dialpad
                    };
                }

                if !snap.active_calls.is_empty() && self.dismiss_call_overlay {
                    let back_btn = Button::new(
                        RichText::new(format!("Call ({})", snap.active_calls.len()))
                            .color(Color32::WHITE)
                            .size(12.0),
                    )
                    .fill(pal.green_online)
                    .corner_radius(12.0);
                    if ui.add(back_btn).clicked() {
                        self.dismiss_call_overlay = false;
                    }
                }
            });
        });

        if self.header_menu_open {
            ui.add_space(4.0);
            self.render_account_popover(ui, snap);
        }
    }

    fn render_account_popover(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        Frame::new()
            .fill(pal.bg_card)
            .stroke(Stroke::new(1.0_f32, pal.accent_yaru))
            .corner_radius(10.0)
            .inner_margin(8.0)
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Outbound Line (all ON accounts receive calls):")
                        .size(11.5)
                        .color(pal.fg_muted),
                );
                for acc in &snap.accounts {
                    let status_color = match acc.status {
                        AccountRegistrationStatus::Registered { .. } => pal.green_online,
                        AccountRegistrationStatus::Registering
                        | AccountRegistrationStatus::Unregistering => pal.amber_warn,
                        AccountRegistrationStatus::Failed { .. } => pal.red_danger,
                        AccountRegistrationStatus::Disabled => pal.fg_muted,
                    };
                    ui.horizontal(|ui| {
                        let (r, _) =
                            ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                        ui.painter().circle_filled(r.center(), 3.8, status_color);
                        let label = format!(
                            "{} ({}) · {}",
                            acc.profile.label,
                            acc.profile.username,
                            acc.status.short_label()
                        );
                        if ui
                            .selectable_label(acc.is_default_outbound, label)
                            .clicked()
                        {
                            self.dispatch(UiCommand::SetDefaultOutboundAccount {
                                account_id: Some(acc.profile.id.clone()),
                            });
                            self.header_menu_open = false;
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
                        if ui
                            .link(RichText::new("Manage Accounts…").color(pal.accent_yaru))
                            .clicked()
                        {
                            self.header_menu_open = false;
                            self.dismiss_call_overlay = true;
                            self.tab = PrimaryTab::Settings;
                            self.settings_section = SettingsSection::Accounts;
                        }
                    });
                });
            });
    }

    fn render_call_view(&mut self, ui: &mut Ui, ctx: &egui::Context, snap: &AppStateSnapshot) {
        let pal = self.palette;

        if snap.active_calls.len() > 1 {
            Frame::new()
                .fill(pal.bg_elevated)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(10.0)
                .inner_margin(4.0)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for line in &snap.active_calls {
                            let title = line.peer_display.as_deref().unwrap_or(&line.peer_target);
                            let tag = match line.phase {
                                CallLinePhase::Incoming => "Ringing",
                                CallLinePhase::OnHold { .. } => "Hold",
                                _ if line.has_audio_focus => "Active",
                                _ => "Line",
                            };
                            let btn =
                                Button::new(RichText::new(format!("{title} · {tag}")).size(12.0))
                                    .fill(if line.has_audio_focus {
                                        pal.accent_yaru
                                    } else {
                                        pal.bg_card
                                    })
                                    .corner_radius(7.0);
                            if ui.add(btn).clicked() {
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
            ui.add_space(4.0);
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

        ui.horizontal(|ui| {
            let codec_str = selected
                .negotiated_codec
                .as_deref()
                .unwrap_or("Negotiating");
            let sec_str = if selected.srtp_active { " · SRTP" } else { "" };
            Frame::new()
                .fill(pal.bg_card)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(10.0)
                .inner_margin(Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!("{codec_str}{sec_str}"))
                            .monospace()
                            .size(11.5),
                    );
                });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let timer_str = format_call_timer(selected);
                ui.label(RichText::new(timer_str).monospace().strong().size(13.5));
            });
        });

        ui.add_space(6.0);
        ui.vertical_centered(|ui| {
            let name = selected
                .peer_display
                .as_deref()
                .unwrap_or(&selected.peer_target);
            ui.label(RichText::new(name).size(17.0).strong());
            ui.label(
                RichText::new(format!(
                    "{} · {}",
                    selected.peer_target, selected.account_label
                ))
                .monospace()
                .size(12.0)
                .color(pal.fg_muted),
            );
        });

        ui.add_space(6.0);
        let time_secs = ctx.input(|i| i.time);
        if draw_voice_visualizer(
            ui,
            time_secs,
            &snap.voice_vis,
            &snap.preferences.audio.visualizer,
            &pal,
        ) {
            let next_style = snap.preferences.audio.visualizer.style.next();
            self.dispatch(UiCommand::SetVisualizerStyle { style: next_style });
        }

        if self.show_incall_dtmf {
            ui.add_space(4.0);
            ui.columns(6, |cols| {
                for (i, ch) in ['1', '2', '3', '4', '5', '6'].into_iter().enumerate() {
                    if cols[i].button(ch.to_string()).clicked() {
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
                    if cols[i].button(ch.to_string()).clicked() {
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
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.transfer_target)
                        .hint_text("Transfer to URI or ext…")
                        .desired_width(190.0),
                );
                if ui.button("Send").clicked() && !self.transfer_target.trim().is_empty() {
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
            let mute_btn =
                Button::new(if snap.muted { "Unmute" } else { "Mute" }).fill(if snap.muted {
                    pal.accent_yaru
                } else {
                    pal.bg_card
                });
            if cols[0]
                .add_sized([cols[0].available_width(), 32.0], mute_btn)
                .clicked()
            {
                self.dispatch(UiCommand::SetMuted { muted: !snap.muted });
            }

            let hold_btn = Button::new(if is_held { "Resume" } else { "Hold" }).fill(if is_held {
                pal.amber_warn
            } else {
                pal.bg_card
            });
            if cols[1]
                .add_sized([cols[1].available_width(), 32.0], hold_btn)
                .clicked()
            {
                self.dispatch(UiCommand::SetHold {
                    account_id: selected.account_id.clone(),
                    call_id: selected.call_id.clone(),
                    hold: !is_held,
                });
            }

            let dtmf_btn = Button::new("DTMF").fill(if self.show_incall_dtmf {
                pal.bg_elevated
            } else {
                pal.bg_card
            });
            if cols[2]
                .add_sized([cols[2].available_width(), 32.0], dtmf_btn)
                .clicked()
            {
                self.show_incall_dtmf = !self.show_incall_dtmf;
            }

            let xfer_btn = Button::new("Xfer").fill(if self.show_incall_transfer {
                pal.bg_elevated
            } else {
                pal.bg_card
            });
            if cols[3]
                .add_sized([cols[3].available_width(), 32.0], xfer_btn)
                .clicked()
            {
                self.show_incall_transfer = !self.show_incall_transfer;
            }
        });

        ui.add_space(6.0);
        let end_btn = Button::new(RichText::new("End Call").color(Color32::WHITE).strong())
            .fill(pal.red_danger)
            .corner_radius(10.0);
        if ui
            .add_sized([ui.available_width(), 36.0], end_btn)
            .clicked()
        {
            self.dispatch(UiCommand::Hangup {
                account_id: selected.account_id.clone(),
                call_id: selected.call_id.clone(),
            });
        }
    }

    fn render_incoming_card(&mut self, ui: &mut Ui, call: &ActiveCallLine) {
        let pal = self.palette;
        ui.add_space(18.0);
        ui.vertical_centered(|ui| {
            Frame::new()
                .fill(pal.bg_elevated)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(12.0)
                .inner_margin(Margin::symmetric(12, 4))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!("Incoming Call · {}", call.account_label)).size(12.0),
                    );
                });

            ui.add_space(18.0);
            let title = call.peer_display.as_deref().unwrap_or(&call.peer_target);
            ui.label(RichText::new(title).size(19.0).strong());
            ui.label(
                RichText::new(&call.peer_target)
                    .monospace()
                    .size(12.5)
                    .color(pal.fg_muted),
            );
            ui.add_space(28.0);

            ui.columns(2, |cols| {
                let dec_btn = Button::new(RichText::new("Decline").color(Color32::WHITE).strong())
                    .fill(pal.red_danger)
                    .corner_radius(10.0);
                if cols[0]
                    .add_sized([cols[0].available_width(), 38.0], dec_btn)
                    .clicked()
                {
                    self.dispatch(UiCommand::Hangup {
                        account_id: call.account_id.clone(),
                        call_id: call.call_id.clone(),
                    });
                }

                let ans_btn = Button::new(RichText::new("Answer").color(Color32::WHITE).strong())
                    .fill(pal.green_online)
                    .corner_radius(10.0);
                if cols[1]
                    .add_sized([cols[1].available_width(), 38.0], ans_btn)
                    .clicked()
                {
                    self.dispatch(UiCommand::Answer {
                        account_id: call.account_id.clone(),
                        call_id: call.call_id.clone(),
                    });
                }
            });
        });
    }

    fn render_contacts_tab(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        ui.horizontal(|ui| {
            let search_resp = ui.add(
                TextEdit::singleline(&mut self.search_or_uri)
                    .hint_text("Search contacts or enter SIP URI…")
                    .desired_width(ui.available_width() - 68.0),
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

            let add_btn = Button::new(RichText::new("+ Add").color(Color32::WHITE))
                .fill(pal.accent_yaru)
                .corner_radius(8.0);
            if ui.add(add_btn).clicked() {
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
            Frame::new()
                .fill(pal.bg_card)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(10.0)
                .inner_margin(8.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("Dial '{}'", self.search_or_uri.trim()))
                                .monospace()
                                .size(12.5),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let call_btn = Button::new(RichText::new("Call").color(Color32::WHITE))
                                .fill(pal.green_online);
                            if ui.add(call_btn).clicked() {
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
            self.render_contact_editor(ui, snap);
        }

        ScrollArea::vertical()
            .id_salt("contacts-scroll")
            .show(ui, |ui| {
                if filtered.is_empty() && self.search_or_uri.trim().is_empty() {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("Your directory is empty")
                                .size(14.5)
                                .strong(),
                        );
                        ui.label(
                            RichText::new("Add frequently called extensions or save numbers directly from Recents.")
                                .size(12.0)
                                .color(pal.fg_muted),
                        );
                        ui.add_space(8.0);
                        if snap.accounts.is_empty()
                            && ui
                                .button("Configure First SIP Account…")
                                .clicked()
                        {
                            self.tab = PrimaryTab::Settings;
                            self.settings_section = SettingsSection::Accounts;
                            self.account_form_open = true;
                        }
                    });
                    return;
                }

                Frame::new()
                    .fill(pal.bg_card)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(12.0)
                    .inner_margin(6.0)
                    .show(ui, |ui| {
                        for (idx, contact) in filtered.iter().enumerate() {
                            if idx > 0 {
                                ui.separator();
                            }
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(RichText::new(&contact.display_name).strong());
                                    ui.label(
                                        RichText::new(&contact.target)
                                            .monospace()
                                            .size(11.5)
                                            .color(pal.fg_muted),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let call_btn = Button::new(
                                        RichText::new("Call").color(Color32::WHITE).size(12.0),
                                    )
                                    .fill(pal.green_online)
                                    .corner_radius(8.0);
                                    if ui.add(call_btn).clicked() {
                                        self.dismiss_call_overlay = false;
                                        self.dispatch(UiCommand::Dial {
                                            account_id: contact.preferred_account.clone(),
                                            target: contact.target.clone(),
                                        });
                                    }
                                    if ui.small_button("Edit").clicked() {
                                        self.contact_draft = ContactDraft {
                                            editing_id: Some(contact.id.clone()),
                                            display_name: contact.display_name.clone(),
                                            target: contact.target.clone(),
                                            preferred_account: contact.preferred_account.clone(),
                                        };
                                        self.contact_form_open = true;
                                    }
                                    if ui.small_button("×").on_hover_text("Delete").clicked() {
                                        self.dispatch(UiCommand::DeleteContact {
                                            contact_id: contact.id.clone(),
                                        });
                                    }
                                });
                            });
                        }
                    });
            });
    }

    fn render_contact_editor(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        Frame::new()
            .fill(pal.bg_card)
            .stroke(Stroke::new(1.0_f32, pal.accent_yaru))
            .corner_radius(10.0)
            .inner_margin(8.0)
            .show(ui, |ui| {
                ui.label(RichText::new("Save Directory Contact").strong().size(12.5));
                ui.add(
                    TextEdit::singleline(&mut self.contact_draft.display_name)
                        .hint_text("Display Name (e.g. Alexey Kovalev)")
                        .desired_width(f32::INFINITY),
                );
                ui.add(
                    TextEdit::singleline(&mut self.contact_draft.target)
                        .hint_text("Extension or SIP URI (e.g. 1004@pbx.lan)")
                        .desired_width(f32::INFINITY),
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

                ui.horizontal(|ui| {
                    let save_btn = Button::new(RichText::new("Save").color(Color32::WHITE))
                        .fill(pal.accent_yaru);
                    if ui.add(save_btn).clicked() {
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
                    if ui.button("Cancel").clicked() {
                        self.contact_form_open = false;
                    }
                });
            });
    }

    fn render_dialpad_tab(&mut self, ui: &mut Ui) {
        let pal = self.palette;
        ui.horizontal(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.dialpad_input)
                    .hint_text("Number or SIP URI")
                    .font(egui::TextStyle::Monospace)
                    .desired_width(ui.available_width() - 42.0),
            );
            if ui.button("⌫").clicked() {
                self.dialpad_input.pop();
            }
        });

        ui.add_space(6.0);
        let rows = [
            ['1', '2', '3'],
            ['4', '5', '6'],
            ['7', '8', '9'],
            ['*', '0', '#'],
        ];
        for row in rows {
            ui.columns(3, |cols| {
                for (i, ch) in row.into_iter().enumerate() {
                    let btn = Button::new(RichText::new(ch.to_string()).size(16.0).strong())
                        .fill(pal.bg_card)
                        .corner_radius(10.0);
                    if cols[i]
                        .add_sized([cols[i].available_width(), 44.0], btn)
                        .clicked()
                    {
                        self.dialpad_input.push(ch);
                    }
                }
            });
            ui.add_space(2.0);
        }

        ui.add_space(6.0);
        let call_btn = Button::new(
            RichText::new("Call")
                .color(Color32::WHITE)
                .size(14.5)
                .strong(),
        )
        .fill(pal.green_online)
        .corner_radius(10.0);
        if ui
            .add_sized([ui.available_width(), 38.0], call_btn)
            .clicked()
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
            ui.selectable_value(&mut self.recents_filter, RecentsFilter::All, "All");
            ui.selectable_value(&mut self.recents_filter, RecentsFilter::Missed, "Missed");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !snap.recents.is_empty() && ui.small_button("Clear").clicked() {
                    self.dispatch(UiCommand::ClearRecents);
                }
            });
        });

        let visible = StorageManager::filter_recents(&snap.recents, self.recents_filter);
        ScrollArea::vertical()
            .id_salt("recents-scroll")
            .show(ui, |ui| {
                if visible.is_empty() {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("No recent calls").color(pal.fg_muted));
                    });
                    return;
                }

                Frame::new()
                    .fill(pal.bg_card)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(12.0)
                    .inner_margin(6.0)
                    .show(ui, |ui| {
                        for (idx, item) in visible.iter().enumerate() {
                            if idx > 0 {
                                ui.separator();
                            }
                            let arrow = match item.direction {
                                CallDirectionRecord::Inbound => "↙",
                                CallDirectionRecord::Outbound => "↗",
                            };
                            let is_missed = item.outcome.is_missed();
                            let title = item.peer_display.as_deref().unwrap_or(&item.peer_target);
                            let already_saved = snap
                                .contacts
                                .iter()
                                .any(|c| c.target.eq_ignore_ascii_case(&item.peer_target));

                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new(format!("{arrow} {title}")).strong().color(
                                            if is_missed {
                                                pal.red_danger
                                            } else {
                                                pal.fg_primary
                                            },
                                        ),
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
                                    ui.label(
                                        RichText::new(subtitle).size(11.5).color(pal.fg_muted),
                                    );
                                });

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let call_btn = Button::new(
                                        RichText::new("Call").color(Color32::WHITE).size(12.0),
                                    )
                                    .fill(pal.accent_yaru);
                                    if ui.add(call_btn).clicked() {
                                        self.dismiss_call_overlay = false;
                                        self.dispatch(UiCommand::Dial {
                                            account_id: Some(item.account_id.clone()),
                                            target: item.peer_target.clone(),
                                        });
                                    }
                                    if !already_saved && ui.small_button("+ Save").clicked() {
                                        self.contact_draft = ContactDraft {
                                            editing_id: None,
                                            display_name: item
                                                .peer_display
                                                .clone()
                                                .unwrap_or_default(),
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
        ui.columns(3, |cols| {
            cols[0].selectable_value(
                &mut self.settings_section,
                SettingsSection::Accounts,
                "Accounts",
            );
            cols[1].selectable_value(&mut self.settings_section, SettingsSection::Audio, "Audio");
            cols[2].selectable_value(&mut self.settings_section, SettingsSection::Logs, "Logs");
        });
        ui.separator();

        match self.settings_section {
            SettingsSection::Accounts => self.render_settings_accounts(ui, snap),
            SettingsSection::Audio => self.render_settings_audio(ui, snap),
            SettingsSection::Logs => self.render_settings_logs(ui, ctx, snap),
        }
    }

    fn render_settings_accounts(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        ui.horizontal(|ui| {
            ui.label(RichText::new("SIP Accounts").strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let add_btn = Button::new(RichText::new("+ Add Line").color(Color32::WHITE))
                    .fill(pal.accent_yaru);
                if ui.add(add_btn).clicked() {
                    self.account_draft = AccountDraft::default();
                    self.account_form_open = !self.account_form_open;
                }
            });
        });

        ScrollArea::vertical()
            .id_salt("settings-accounts-scroll")
            .show(ui, |ui| {
                if self.account_form_open {
                    self.render_account_editor(ui);
                    ui.add_space(6.0);
                }

                if snap.accounts.is_empty() && !self.account_form_open {
                    ui.label(
                        RichText::new("No SIP lines configured yet. Click '+ Add Line' above.")
                            .size(12.0)
                            .color(pal.fg_muted),
                    );
                } else if !snap.accounts.is_empty() {
                    Frame::new()
                        .fill(pal.bg_card)
                        .stroke(Stroke::new(1.0_f32, pal.border))
                        .corner_radius(12.0)
                        .inner_margin(6.0)
                        .show(ui, |ui| {
                            for (idx, acc) in snap.accounts.iter().enumerate() {
                                if idx > 0 {
                                    ui.separator();
                                }
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        let def_tag = if acc.is_default_outbound {
                                            " · Default"
                                        } else {
                                            ""
                                        };
                                        ui.label(
                                            RichText::new(format!(
                                                "{}{def_tag}",
                                                acc.profile.label
                                            ))
                                            .strong(),
                                        );
                                        ui.label(
                                            RichText::new(format!(
                                                "{} · {} · {}",
                                                acc.profile.aor_display(),
                                                acc.profile.transport.label(),
                                                acc.status.short_label()
                                            ))
                                            .monospace()
                                            .size(11.5)
                                            .color(pal.fg_muted),
                                        );
                                    });

                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let on_btn = Button::new(if acc.profile.enabled {
                                            "ON"
                                        } else {
                                            "OFF"
                                        })
                                        .fill(if acc.profile.enabled {
                                            pal.green_online
                                        } else {
                                            pal.bg_elevated
                                        });
                                        if ui.add(on_btn).clicked() {
                                            self.dispatch(UiCommand::SetAccountEnabled {
                                                account_id: acc.profile.id.clone(),
                                                enabled: !acc.profile.enabled,
                                            });
                                        }
                                        if ui.small_button("Edit").clicked() {
                                            self.account_draft = AccountDraft {
                                                editing_id: Some(acc.profile.id.clone()),
                                                label: acc.profile.label.clone(),
                                                username: acc.profile.username.clone(),
                                                password: String::new(),
                                                domain: acc.profile.domain.clone(),
                                                registrar_host: acc.profile.registrar_host.clone(),
                                                registrar_port: acc
                                                    .profile
                                                    .registrar_port
                                                    .to_string(),
                                                transport: acc.profile.transport,
                                                srtp_policy: acc.profile.srtp_policy,
                                                tls_accept_invalid_certs: acc
                                                    .profile
                                                    .tls_accept_invalid_certs,
                                                enabled: acc.profile.enabled,
                                            };
                                            self.account_form_open = true;
                                        }
                                        if ui.small_button("×").clicked() {
                                            self.dispatch(UiCommand::RemoveAccount {
                                                account_id: acc.profile.id.clone(),
                                            });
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
        Frame::new()
            .fill(pal.bg_card)
            .stroke(Stroke::new(1.0_f32, pal.accent_yaru))
            .corner_radius(10.0)
            .inner_margin(8.0)
            .show(ui, |ui| {
                ui.label(RichText::new("SIP Account Profile").strong());
                ui.add(
                    TextEdit::singleline(&mut self.account_draft.label)
                        .hint_text("Profile Name (e.g. Work PBX)")
                        .desired_width(f32::INFINITY),
                );
                ui.add(
                    TextEdit::singleline(&mut self.account_draft.username)
                        .hint_text("Username / Extension (e.g. 1001)")
                        .desired_width(f32::INFINITY),
                );
                ui.add(
                    TextEdit::singleline(&mut self.account_draft.password)
                        .password(true)
                        .hint_text("SIP Password (saved in OS Keyring 🔒)")
                        .desired_width(f32::INFINITY),
                );
                ui.add(
                    TextEdit::singleline(&mut self.account_draft.domain)
                        .hint_text("SIP Domain (e.g. pbx.company.com)")
                        .desired_width(f32::INFINITY),
                );
                ui.horizontal(|ui| {
                    ui.add(
                        TextEdit::singleline(&mut self.account_draft.registrar_host)
                            .hint_text("Registrar Host")
                            .desired_width(180.0),
                    );
                    ui.add(
                        TextEdit::singleline(&mut self.account_draft.registrar_port)
                            .hint_text("Port")
                            .desired_width(64.0),
                    );
                });

                ui.horizontal(|ui| {
                    ui.label("Transport:");
                    for tr in [
                        SipTransportKind::Udp,
                        SipTransportKind::Tcp,
                        SipTransportKind::Tls,
                    ] {
                        if ui
                            .selectable_label(self.account_draft.transport == tr, tr.label())
                            .clicked()
                        {
                            self.account_draft.transport = tr;
                            self.account_draft.registrar_port = tr.default_port().to_string();
                        }
                    }
                });

                ui.horizontal(|ui| {
                    ui.label("SRTP:");
                    ui.selectable_value(
                        &mut self.account_draft.srtp_policy,
                        SrtpPolicy::Disabled,
                        "Off",
                    );
                    ui.selectable_value(
                        &mut self.account_draft.srtp_policy,
                        SrtpPolicy::SdesOptional,
                        "Optional",
                    );
                    ui.selectable_value(
                        &mut self.account_draft.srtp_policy,
                        SrtpPolicy::SdesRequired,
                        "Required",
                    );
                });

                if self.account_draft.transport == SipTransportKind::Tls {
                    ui.checkbox(
                        &mut self.account_draft.tls_accept_invalid_certs,
                        "Accept self-signed TLS certs (Lab)",
                    );
                } else if self.account_draft.srtp_policy == SrtpPolicy::SdesRequired {
                    ui.label(
                        RichText::new("SDES Required mandates TLS transport")
                            .size(11.5)
                            .color(pal.red_danger),
                    );
                }

                ui.horizontal(|ui| {
                    let save_btn = Button::new(RichText::new("Save Line").color(Color32::WHITE))
                        .fill(pal.accent_yaru);
                    if ui.add(save_btn).clicked() {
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
                        profile.registrar_port = port;
                        profile.transport = self.account_draft.transport;
                        profile.srtp_policy = self.account_draft.srtp_policy;
                        profile.tls_accept_invalid_certs =
                            self.account_draft.tls_accept_invalid_certs;
                        profile.enabled = self.account_draft.enabled;

                        let pw = if self.account_draft.password.is_empty() {
                            None
                        } else {
                            Some(RedactedSecret::new(self.account_draft.password.clone()))
                        };
                        if profile.validate().is_ok() {
                            self.account_draft.password.clear();
                            self.account_form_open = false;
                        }
                        self.dispatch(UiCommand::UpsertAccount {
                            profile,
                            password: pw,
                        });
                    }
                    if ui.button("Cancel").clicked() {
                        self.account_draft.password.clear();
                        self.account_form_open = false;
                    }
                });
            });
    }

    fn render_settings_audio(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let mut prefs = snap.preferences.clone();
        let mut changed = false;

        ScrollArea::vertical()
            .id_salt("settings-audio-scroll")
            .show(ui, |ui| {
                Frame::new()
                    .fill(pal.bg_card)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(12.0)
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.label(RichText::new("Audio & Echo Cancellation").strong());
                        changed |= ui
                            .checkbox(
                                &mut prefs.audio.aec3_enabled,
                                "Internal Pure-Rust AEC3 (48 kHz)",
                            )
                            .changed();
                        ui.label(
                            RichText::new("Live PipeWire/cpal Mic & Speaker self-test activates in v0.3.0.")
                                .size(11.5)
                                .color(pal.fg_muted),
                        );
                    });

                ui.add_space(6.0);
                Frame::new()
                    .fill(pal.bg_card)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(12.0)
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.label(RichText::new("In-Call Dot-Array Visualizer").strong());
                        changed |= ui
                            .checkbox(
                                &mut prefs.audio.visualizer.enabled,
                                "Enable Voice Visualizer",
                            )
                            .changed();

                        for style in VisualizerStyle::ALL {
                            if ui
                                .radio(prefs.audio.visualizer.style == style, style.label())
                                .clicked()
                            {
                                prefs.audio.visualizer.style = style;
                                changed = true;
                            }
                        }

                        ui.horizontal(|ui| {
                            ui.label("Sensitivity:");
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
                    });

                ui.add_space(6.0);
                Frame::new()
                    .fill(pal.bg_card)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(12.0)
                    .inner_margin(8.0)
                    .show(ui, |ui| {
                        ui.label(RichText::new("Desktop Behavior").strong());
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
            ui.selectable_value(&mut self.log_level_filter, LogLevel::Info, "INFO+");
            ui.selectable_value(&mut self.log_level_filter, LogLevel::Warn, "WARN+");
            ui.selectable_value(&mut self.log_level_filter, LogLevel::Error, "ERROR");

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("Clear").clicked() {
                    self.dispatch(UiCommand::ClearLogs);
                }
                if ui.small_button("Copy").clicked() {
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

        Frame::new()
            .fill(pal.bg_card)
            .stroke(Stroke::new(1.0_f32, pal.border))
            .corner_radius(10.0)
            .inner_margin(6.0)
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("logs-scroll")
                    .max_height(240.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        if snap.logs.is_empty() {
                            ui.label(
                                RichText::new("No log entries at selected level.")
                                    .monospace()
                                    .size(11.5)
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
                                        .size(11.5)
                                        .color(col),
                                );
                            }
                        }
                    });
            });

        ui.add_space(6.0);
        let quit_btn = Button::new(RichText::new("Quit bmphone").color(Color32::WHITE))
            .fill(pal.red_danger)
            .corner_radius(8.0);
        if ui
            .add_sized([ui.available_width(), 32.0], quit_btn)
            .clicked()
        {
            self.allow_close_now = true;
            self.dispatch(UiCommand::Shutdown);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

impl eframe::App for BmphoneApp {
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
            if snap.preferences.close_to_tray && snap.tray_available {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            } else {
                self.allow_close_now = true;
                let _ = self.controller.handle_command(UiCommand::Shutdown);
            }
        }

        if !snap.active_calls.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        let pal = self.palette;

        egui::TopBottomPanel::top("header-bar")
            .frame(
                Frame::new()
                    .fill(pal.bg_card)
                    .inner_margin(Margin::symmetric(10, 8))
                    .stroke(Stroke::new(1.0_f32, pal.border)),
            )
            .show(ctx, |ui| {
                self.render_header_bar(ui, &snap);
            });

        egui::TopBottomPanel::bottom("bottom-switcher")
            .frame(
                Frame::new()
                    .fill(pal.bg_card)
                    .inner_margin(Margin::symmetric(8, 6))
                    .stroke(Stroke::new(1.0_f32, pal.border)),
            )
            .show(ctx, |ui| {
                ui.columns(3, |cols| {
                    for (idx, (target, label)) in [
                        (PrimaryTab::Contacts, "Contacts"),
                        (PrimaryTab::Recents, "Recents"),
                        (PrimaryTab::Settings, "Settings"),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let selected = self.tab == target
                            && (snap.active_calls.is_empty() || self.dismiss_call_overlay);
                        let txt = RichText::new(label).size(13.0).color(if selected {
                            pal.accent_yaru
                        } else {
                            pal.fg_primary
                        });
                        if cols[idx].selectable_label(selected, txt).clicked() {
                            self.tab = target;
                            if !snap.active_calls.is_empty() {
                                self.dismiss_call_overlay = true;
                            }
                        }
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(Frame::new().fill(pal.bg_window).inner_margin(10.0))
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
                        .corner_radius(8.0)
                        .inner_margin(6.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(msg).size(11.5));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button("×").clicked() {
                                        clear_banner = true;
                                    }
                                });
                            });
                        });
                    ui.add_space(4.0);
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
        _ => {
            let Some(conn_ms) = call.connected_at_epoch_ms else {
                return "00:00".to_string();
            };
            let secs = now_ms().saturating_sub(conn_ms) / 1_000;
            format!("{:02}:{:02}", secs / 60, secs % 60)
        }
    }
}
