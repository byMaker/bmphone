//! MODULE_CONTRACT: Settings views (`Accounts`, `Audio`, `Logs`) and SIP account profile editor (`render_account_editor`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; uses standardized `section_header`, `list_row`, `card_frame`, `outline_button_sized`, and `outline_icon_button` components; zero background visualizer rendering in Settings.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    find_ringtone_preset, AccountId, AccountProfile, AppStateSnapshot, CodecChoice, DtmfMode,
    LogLevel, MicTestPhase, RedactedSecret, SipTransportKind, SrtpPolicy, UiCommand,
    VisualizerStyle, MAX_UI_SCALE, MIN_UI_SCALE, RINGTONE_PRESETS,
};
use egui::{Align, Context, CornerRadius, Layout, RichText, ScrollArea, Sense, Ui, Vec2};
use egui_phosphor::regular as ph;

use crate::components::{
    animated_collapsible, card_frame, inline_pill_selector, list_row_3line, outline_button_sized,
    outline_icon_button, outline_pill_button, outline_pill_sized, section_header, segmented_tabs,
    solid_button, solid_button_sized, styled_input, styled_input_with, ToastKind,
};
use crate::theme::{ControlSize, TOKENS};
use crate::ui::{
    compute_section_fade, now_ms, AccountDraft, BmphoneApp, PendingConfirm, SettingsSection,
};

impl BmphoneApp {
    pub(super) fn render_settings_tab(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        snap: &AppStateSnapshot,
    ) {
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
        ui.add_space(TOKENS.section_gap);

        if self.settings_section != self.last_settings_section {
            self.last_settings_section = self.settings_section;
            self.settings_fade_start = Some(ctx.input(|i| i.time));
        }
        let sec_alpha = compute_section_fade(ctx, &mut self.settings_fade_start);
        ui.scope(|ui| {
            ui.set_opacity(sec_alpha);
            match self.settings_section {
                SettingsSection::Accounts => self.render_settings_accounts(ui, snap),
                SettingsSection::Audio => self.render_settings_audio(ui, snap),
                SettingsSection::Logs => self.render_settings_logs(ui, ctx, snap),
            }
        });
    }

    fn render_settings_accounts(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let mut toggle_add = false;
        section_header(ui, &pal, "SIP Accounts", 16.0, |ui| {
            if solid_button_sized(
                ui,
                &format!("{} Add Line", ph::PLUS),
                pal.accent_yaru,
                Vec2::new(112.0, 34.0),
            )
            .clicked()
            {
                toggle_add = true;
            }
        });
        if toggle_add {
            let adding_new = self.account_form_open && self.account_draft.editing_id.is_none();
            if adding_new {
                self.account_form_open = false;
            } else {
                self.account_draft = AccountDraft::default();
                self.account_form_open = true;
            }
        }

        ui.add_space(4.0);
        ScrollArea::vertical()
            .id_salt("settings-accounts-scroll")
            .show(ui, |ui| {
                let adding_new = self.account_form_open && self.account_draft.editing_id.is_none();
                animated_collapsible(ui, "add_account_drawer", adding_new, |ui| {
                    card_frame(&pal).show(ui, |ui| {
                        ui.label(
                            RichText::new("New SIP Account Profile")
                                .size(13.5)
                                .color(pal.fg_primary)
                                .strong(),
                        );
                        self.render_account_editor_fields(ui);
                    });
                    ui.add_space(TOKENS.section_gap);
                });

                if snap.accounts.is_empty() && !adding_new {
                    card_frame(&pal).show(ui, |ui| {
                        ui.label(
                            RichText::new("No SIP lines configured yet. Click '+ Add Line' above.")
                                .size(TOKENS.font_sub)
                                .color(pal.fg_muted),
                        );
                    });
                } else if !snap.accounts.is_empty() {
                    for (idx, acc) in snap.accounts.iter().enumerate() {
                        if idx > 0 {
                            ui.add_space(TOKENS.section_gap);
                        }
                        card_frame(&pal).show(ui, |ui| {
                            let is_editing_this = self.account_form_open
                                && self.account_draft.editing_id.as_ref() == Some(&acc.profile.id);
                            let def_tag = if acc.is_default_outbound {
                                " · Default"
                            } else {
                                ""
                            };
                            let title = format!("{}{def_tag}", acc.profile.label);
                            let status_tag = if acc.profile.do_not_disturb {
                                "DND"
                            } else {
                                acc.status.short_label()
                            };
                            let line2 = format!("{} · {status_tag}", acc.profile.aor_display());

                            let codecs_list: Vec<&str> = if acc.profile.preferred_codecs.is_empty()
                            {
                                vec!["PCMU"]
                            } else {
                                acc.profile
                                    .preferred_codecs
                                    .iter()
                                    .map(|c| c.short_badge())
                                    .collect()
                            };
                            let codecs_str = codecs_list.join(", ");
                            let srtp_tag = if acc.profile.srtp_policy == SrtpPolicy::Disabled {
                                ""
                            } else {
                                " · SRTP"
                            };
                            let line3 = format!(
                                "{}{srtp_tag} · {codecs_str}",
                                acc.profile.transport.label()
                            );

                            let btn_h = TOKENS.row_btn_height;
                            let mut remove_clicked = false;
                            let mut toggle_enabled = false;
                            let mut edit_clicked = false;

                            list_row_3line(ui, &pal, &title, &line2, &line3, 134.0, |ui| {
                                if outline_icon_button(ui, &pal, ph::TRASH, btn_h, false, true)
                                    .on_hover_text("Remove account")
                                    .clicked()
                                {
                                    remove_clicked = true;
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
                                    Vec2::new(50.0, btn_h),
                                )
                                .clicked()
                                {
                                    toggle_enabled = true;
                                }

                                if outline_icon_button(
                                    ui,
                                    &pal,
                                    ph::PENCIL_SIMPLE,
                                    btn_h,
                                    is_editing_this,
                                    false,
                                )
                                .on_hover_text("Edit account")
                                .clicked()
                                {
                                    edit_clicked = true;
                                }
                            });

                            if remove_clicked {
                                self.header_menu_open = false;
                                self.confirm_modal = Some(PendingConfirm::RemoveAccount {
                                    account_id: acc.profile.id.clone(),
                                    label: acc.profile.label.clone(),
                                    aor: acc.profile.aor_display(),
                                });
                            } else if toggle_enabled {
                                self.dispatch(UiCommand::SetAccountEnabled {
                                    account_id: acc.profile.id.clone(),
                                    enabled: !acc.profile.enabled,
                                });
                            } else if edit_clicked {
                                if is_editing_this {
                                    self.account_form_open = false;
                                } else {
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
                                        preferred_codecs: if acc.profile.preferred_codecs.is_empty()
                                        {
                                            CodecChoice::default_priority()
                                        } else {
                                            acc.profile.preferred_codecs.clone()
                                        },
                                        enabled: acc.profile.enabled,
                                        do_not_disturb: acc.profile.do_not_disturb,
                                    };
                                    self.account_form_open = true;
                                }
                            }

                            let row_open = self.account_form_open
                                && self.account_draft.editing_id.as_ref() == Some(&acc.profile.id);
                            animated_collapsible(
                                ui,
                                ("inline_account_edit", &acc.profile.id.0),
                                row_open,
                                |ui| {
                                    ui.add_space(4.0);
                                    ui.separator();
                                    ui.add_space(4.0);
                                    self.render_account_editor_fields(ui);
                                    ui.add_space(2.0);
                                },
                            );
                        });
                    }
                }
            });
    }

    fn render_account_editor_fields(&mut self, ui: &mut Ui) {
        let pal = self.palette;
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
                    .size(TOKENS.font_tiny)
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
                .size(TOKENS.font_sub)
                .color(pal.fg_muted),
        );
        render_linked_codec_dropdowns(ui, &mut self.account_draft.preferred_codecs);

        ui.add_space(4.0);
        ui.columns(2, |cols| {
            if solid_button(
                &mut cols[0],
                &format!("{}  Save Line", ph::FLOPPY_DISK),
                pal.accent_yaru,
                TOKENS.form_btn_height,
            )
            .clicked()
            {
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
                profile.tls_server_name = (!self.account_draft.tls_server_name.trim().is_empty())
                    .then(|| self.account_draft.tls_server_name.trim().to_string());
                profile.tls_ca_cert_pem = self.account_draft.tls_ca_cert_pem.clone();
                profile.expires_secs = self.account_draft.expires_secs;
                profile.dtmf_mode = self.account_draft.dtmf_mode;
                if !self.account_draft.preferred_codecs.is_empty() {
                    profile.preferred_codecs = self.account_draft.preferred_codecs.clone();
                }
                profile.enabled = self.account_draft.enabled;
                profile.do_not_disturb = self.account_draft.do_not_disturb;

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
                        self.push_toast(ToastKind::Error, err.to_string(), None);
                    }
                }
            }
            if outline_pill_button(
                &mut cols[1],
                &pal,
                &format!("{}  Cancel", ph::X),
                false,
                TOKENS.form_btn_height,
            )
            .clicked()
            {
                self.account_draft.password.clear();
                self.account_form_open = false;
            }
        });
    }

    fn render_settings_audio(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let mut prefs = snap.preferences.clone();
        let mut changed = false;

        ScrollArea::vertical()
            .id_salt("settings-audio-scroll")
            .show(ui, |ui| {
                card_frame(&pal).show(ui, |ui| {
                    let mut refresh = false;
                    section_header(ui, &pal, "Audio Devices & Self-Test", TOKENS.font_body, |ui| {
                        if outline_button_sized(
                            ui,
                            &pal,
                            &format!("{} Refresh", ph::ARROWS_CLOCKWISE),
                            false,
                            88.0,
                            ControlSize::Sm,
                        )
                        .clicked()
                        {
                            refresh = true;
                        }
                    });
                    if refresh {
                        self.dispatch(UiCommand::RefreshAudioDevices);
                    }

                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Microphone")
                            .size(TOKENS.font_sub)
                            .color(pal.fg_muted),
                    );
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
                                let is_sel =
                                    prefs.audio.input_device.as_deref() == Some(dev.as_str());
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
                        ui.label(
                            RichText::new("Mic Gain")
                                .size(TOKENS.font_sub)
                                .color(pal.fg_muted),
                        );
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
                            .size(TOKENS.font_sub)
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
                        ui.label(
                            RichText::new("Speaker Gain")
                                .size(TOKENS.font_sub)
                                .color(pal.fg_muted),
                        );
                        changed |= ui
                            .add(
                                egui::Slider::new(&mut prefs.audio.speaker_gain_db, -12.0..=18.0)
                                    .suffix(" dB")
                                    .fixed_decimals(0),
                            )
                            .changed();
                    });

                    ui.add_space(TOKENS.section_gap);
                    ui.columns(2, |cols| {
                        let mic_btn_label = match snap.mic_test_phase {
                            MicTestPhase::Idle => format!("{} Test Mic (3s)", ph::MICROPHONE),
                            MicTestPhase::Recording { remaining_ms } => {
                                format!(
                                    "{} Rec {:.1}s…",
                                    ph::MICROPHONE,
                                    (remaining_ms as f32) / 1000.0
                                )
                            }
                            MicTestPhase::PlayingBack { remaining_ms } => {
                                format!(
                                    "{} Play {:.1}s…",
                                    ph::PLAY,
                                    (remaining_ms as f32) / 1000.0
                                )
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
                            &format!("{} Test Speakers", ph::SPEAKER_HIGH),
                            false,
                            34.0,
                        )
                        .clicked()
                        {
                            self.dispatch(UiCommand::PlaySpeakerTest);
                        }
                    });
                });

                ui.add_space(TOKENS.section_gap);
                card_frame(&pal).show(ui, |ui| {
                    ui.label(
                        RichText::new("Ringtone & Echo Cancellation")
                            .size(TOKENS.font_body)
                            .color(pal.fg_primary)
                            .strong(),
                    );
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Ringtone")
                                .size(TOKENS.font_sub)
                                .color(pal.fg_muted),
                        );
                        let active_preset = find_ringtone_preset(&prefs.audio.ringtone_id);
                        let combo_w = (ui.available_width() - 100.0).max(110.0);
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
                        if outline_button_sized(
                            ui,
                            &pal,
                            &format!("{} Preview", ph::PLAY),
                            false,
                            88.0,
                            ControlSize::Sm,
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
                    let telemetry_text =
                        if !snap.active_calls.is_empty() && prefs.audio.aec3_enabled {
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
                            .size(TOKENS.font_tiny)
                            .color(pal.fg_muted),
                    );
                });

                ui.add_space(TOKENS.section_gap);
                card_frame(&pal).show(ui, |ui| {
                    section_header(ui, &pal, "Voice Visualizer", TOKENS.font_body, |ui| {
                        changed |= ui
                            .checkbox(&mut prefs.audio.visualizer.enabled, "Enabled")
                            .changed();
                    });

                    ui.columns(2, |cols| {
                        for (i, &style) in VisualizerStyle::ALL.iter().enumerate() {
                            let selected = prefs.audio.visualizer.style == style;
                            if outline_pill_button(
                                &mut cols[i],
                                &pal,
                                style.label(),
                                selected,
                                TOKENS.row_btn_height,
                            )
                            .clicked()
                            {
                                prefs.audio.visualizer.style = style;
                                changed = true;
                            }
                        }
                    });

                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Sensitivity")
                                .size(TOKENS.font_sub)
                                .color(pal.fg_muted),
                        );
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

                ui.add_space(TOKENS.section_gap);
                card_frame(&pal).show(ui, |ui| {
                    ui.label(
                        RichText::new("Desktop Behavior & Scale")
                            .color(pal.fg_primary)
                            .strong(),
                    );
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Interface Scale")
                                .size(TOKENS.font_sub)
                                .color(pal.fg_muted),
                        );
                        let mut scale_pct = (prefs.ui_scale.clamp(MIN_UI_SCALE, MAX_UI_SCALE)
                            * 100.0)
                            .round() as i32;
                        if ui
                            .add(egui::Slider::new(&mut scale_pct, 80..=160).suffix("%"))
                            .changed()
                        {
                            prefs.ui_scale = (scale_pct as f32) / 100.0;
                            changed = true;
                        }
                        if outline_pill_sized(
                            ui,
                            &pal,
                            "100%",
                            (prefs.ui_scale - 1.0).abs() < 0.01,
                            Vec2::new(50.0, 26.0),
                            TOKENS.font_tiny,
                        )
                        .on_hover_text("Reset interface scale to 100% (or press Ctrl+0)")
                        .clicked()
                        {
                            prefs.ui_scale = 1.0;
                            changed = true;
                        }
                    });
                    changed |= ui
                        .checkbox(
                            &mut prefs.close_to_tray,
                            "Close [×] hides window to background tray",
                        )
                        .changed();
                    if !snap.tray_available {
                        ui.label(
                            RichText::new("Note: No SNI tray watcher detected; launch bmphone again from GNOME Dash to raise window.")
                                .size(TOKENS.font_tiny)
                                .color(pal.fg_muted),
                        );
                    }
                });
            });

        if changed {
            self.dispatch(UiCommand::UpdatePreferences { preferences: prefs });
        }
    }

    fn render_settings_logs(&mut self, ui: &mut Ui, ctx: &Context, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let prev_level = self.log_level_filter;
        ui.horizontal(|ui| {
            let seg_w = (ui.available_width() - 162.0).max(160.0);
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
                ui.spacing_mut().item_spacing.x = TOKENS.row_action_gap;
                if outline_pill_sized(
                    ui,
                    &pal,
                    &format!("{} Clear", ph::TRASH),
                    false,
                    Vec2::new(76.0, 34.0),
                    13.0,
                )
                .clicked()
                {
                    self.dispatch(UiCommand::ClearLogs);
                }
                if outline_pill_sized(
                    ui,
                    &pal,
                    &format!("{} Copy", ph::COPY),
                    false,
                    Vec2::new(74.0, 34.0),
                    13.0,
                )
                .clicked()
                {
                    let txt = self
                        .controller
                        .log_buffer()
                        .export_text(self.log_level_filter);
                    ctx.copy_text(txt);
                    self.push_toast(
                        ToastKind::Success,
                        "Copied redacted logs to clipboard",
                        None,
                    );
                }
            });
        });

        if self.log_level_filter != prev_level {
            self.dispatch(UiCommand::SetLogFilterLevel {
                level: self.log_level_filter,
            });
        }

        let log_bottom_reserve = if snap.last_black_box_call.is_some() {
            116.0
        } else {
            76.0
        };
        let log_scroll_h = (ui.available_height() - log_bottom_reserve - 28.0).max(160.0);

        ui.add_space(4.0);
        card_frame(&pal).show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt("logs-scroll")
                .max_height(log_scroll_h)
                .auto_shrink([false, false])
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
            ui.add_space(TOKENS.section_gap);
            if outline_pill_button(
                ui,
                &pal,
                &format!("{}  Export Call Black-Box JSON", ph::DOWNLOAD_SIMPLE),
                false,
                34.0,
            )
            .clicked()
            {
                self.dispatch(UiCommand::ExportCallBlackBox {
                    account_id: acc_id,
                    call_id,
                });
            }
        }

        ui.add_space(TOKENS.section_gap);
        if solid_button(
            ui,
            &format!("{}  Quit bmphone", ph::POWER),
            pal.red_danger,
            42.0,
        )
        .clicked()
        {
            self.allow_close_now = true;
            self.dispatch(UiCommand::Shutdown);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

fn render_linked_codec_dropdowns(ui: &mut Ui, codecs: &mut Vec<CodecChoice>) {
    if codecs.is_empty() {
        codecs.push(CodecChoice::Opus);
    }

    for row_pair in [[0usize, 1usize], [2usize, 3usize]] {
        ui.columns(2, |cols| {
            for (col_idx, slot) in row_pair.into_iter().enumerate() {
                let ui = &mut cols[col_idx];
                let slot_reachable = slot == 0 || codecs.len() >= slot;
                let current: Option<CodecChoice> = codecs.get(slot).copied();
                let prefix = format!("#{}", slot + 1);
                let selected_text = match current {
                    Some(c) => format!("{prefix}: {}", c.label()),
                    None => format!("{prefix}: — None —"),
                };

                // Available choices for this slot: all codecs not chosen in earlier slots `0..slot`
                let available: Vec<CodecChoice> = CodecChoice::ALL
                    .iter()
                    .copied()
                    .filter(|cand| !codecs.iter().take(slot).any(|prev| prev == cand))
                    .collect();

                let mut next_choice: Option<Option<CodecChoice>> = None;
                ui.add_enabled_ui(slot_reachable, |ui| {
                    egui::ComboBox::from_id_salt(("codec_priority_slot", slot))
                        .width(ui.available_width())
                        .selected_text(selected_text)
                        .show_ui(ui, |ui| {
                            if slot > 0
                                && ui.selectable_label(current.is_none(), "— None —").clicked()
                            {
                                next_choice = Some(None);
                            }
                            for cand in available {
                                if ui
                                    .selectable_label(current == Some(cand), cand.label())
                                    .clicked()
                                {
                                    next_choice = Some(Some(cand));
                                }
                            }
                        });
                });

                if let Some(choice) = next_choice {
                    match choice {
                        None => {
                            if slot > 0 && slot < codecs.len() {
                                codecs.truncate(slot);
                            }
                        }
                        Some(chosen) => {
                            if slot < codecs.len() {
                                codecs[slot] = chosen;
                            } else {
                                codecs.push(chosen);
                            }
                            let mut tail = slot + 1;
                            while tail < codecs.len() {
                                if codecs[tail] == chosen {
                                    codecs.remove(tail);
                                } else {
                                    tail += 1;
                                }
                            }
                        }
                    }
                }
            }
        });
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
