//! MODULE_CONTRACT: Settings views (`Accounts`, `Audio`, `General`, `Logs`, `About`) and SIP account profile editor (`render_account_editor_fields`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; uses standardized `section_header`, `list_row`, `card_frame`, `outline_button_sized`, and `outline_icon_button` components; enforces `MAX_SIP_ACCOUNTS = 10` and per-field character limits; zero background visualizer rendering in Settings.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    find_ringtone_preset, is_system_default_alias, spawn_ringtone_file_picker, truncate_with_dots,
    AccountId, AccountProfile, AppStateSnapshot, AudioDeviceItem, CodecChoice, ContactSortOrder,
    DtmfMode, LogLevel, MicTestPhase, RedactedSecret, SipTransportKind, SrtpPolicy, UiCommand,
    CUSTOM_RINGTONE_ID, MAX_ACCOUNT_LABEL_CHARS, MAX_DISPLAY_NAME_CHARS, MAX_HOST_DOMAIN_CHARS,
    MAX_SIP_ACCOUNTS, MAX_SIP_PASSWORD_CHARS, MAX_SIP_USERNAME_CHARS, MAX_UI_SCALE, MIN_UI_SCALE,
    RINGTONE_PRESETS, UI_SCALE_STEPS_PCT,
};
use egui::{
    Align, Align2, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Layout, Margin, OpenUrl,
    Order, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::{
    animated_collapsible, card_frame, circle_icon_button, compact_input_with, icon_badge,
    inline_pill_selector, labeled_control_row, labeled_input_row, labeled_password_row, lerp_color,
    list_row_3line, outline_button_sized, outline_icon_button, outline_icon_button_enabled,
    outline_pill_button, outline_pill_sized, paint_close_x, paint_segmented_track, popover_frame,
    section_header, segmented_tabs, segmented_tabs_compact, solid_button,
    solid_button_sized_enabled, tint_surface, ToastKind, COMPACT_INPUT_HEIGHT,
    COMPACT_SEGMENTED_HEIGHT,
};
use crate::theme::{ControlSize, TOKENS};
use crate::ui::{
    compute_section_fade, now_ms, AccountDraft, AudioHelpTopic, BmphoneApp, PendingConfirm,
    SettingsSection,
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
                (SettingsSection::General, "General"),
                (SettingsSection::Logs, "Logs"),
                (SettingsSection::About, "About"),
            ],
            &mut self.settings_section,
        );
        ui.add_space(TOKENS.section_gap);

        if self.settings_section != self.last_settings_section {
            if self.last_settings_section == SettingsSection::Audio && snap.tone_playing {
                self.dispatch(UiCommand::StopAudioPreview);
            }
            self.active_audio_help = None;
            self.last_settings_section = self.settings_section;
            self.settings_fade_start = Some(ctx.input(|i| i.time));
        }
        let sec_alpha = compute_section_fade(ctx, &mut self.settings_fade_start);
        ui.scope(|ui| {
            ui.set_opacity(sec_alpha);
            match self.settings_section {
                SettingsSection::Accounts => self.render_settings_accounts(ui, snap),
                SettingsSection::Audio => self.render_settings_audio(ui, ctx, snap),
                SettingsSection::General => self.render_settings_general(ui, snap),
                SettingsSection::Logs => self.render_settings_logs(ui, ctx, snap),
                SettingsSection::About => self.render_settings_about(ui, ctx),
            }
        });
    }

    fn render_settings_accounts(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        if let Some(ref edit_id) = self.account_draft.editing_id {
            if self.account_form_open && !snap.accounts.iter().any(|a| &a.profile.id == edit_id) {
                self.account_form_open = false;
            }
        }
        let adding_new_open = self.account_form_open && self.account_draft.editing_id.is_none();
        let at_limit = snap.accounts.len() >= MAX_SIP_ACCOUNTS;
        if adding_new_open && at_limit {
            self.account_form_open = false;
        }
        let editing_existing = self.account_form_open && self.account_draft.editing_id.is_some();
        let can_toggle_add = !editing_existing && (!at_limit || adding_new_open);
        let mut toggle_add = false;
        let header_title = format!("SIP Accounts ({}/{MAX_SIP_ACCOUNTS})", snap.accounts.len());
        Frame::new()
            .inner_margin(Margin::symmetric(2, 0))
            .show(ui, |ui| {
                section_header(ui, &pal, &header_title, TOKENS.font_section, 34.0, |ui| {
                    let resp = solid_button_sized_enabled(
                        ui,
                        &pal,
                        &format!("{} Add", ph::PLUS),
                        pal.accent_yaru,
                        Vec2::new(78.0, 34.0),
                        can_toggle_add,
                    );
                    if !can_toggle_add {
                        resp.on_hover_text(if editing_existing {
                            "Save or cancel current edit first"
                        } else {
                            "Maximum of 10 SIP accounts reached"
                        });
                    } else if resp.clicked() {
                        toggle_add = true;
                    }
                });
            });
        if toggle_add && can_toggle_add {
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
                        section_header(
                            ui,
                            &pal,
                            "New SIP Account",
                            TOKENS.font_body,
                            22.0,
                            |_ui| {},
                        );
                        ui.add_space(2.0);
                        self.render_account_editor_fields(ui, snap);
                    });
                    ui.add_space(TOKENS.section_gap);
                });

                if snap.accounts.is_empty() && !adding_new {
                    card_frame(&pal).show(ui, |ui| {
                        ui.label(
                            RichText::new("No SIP accounts configured yet. Click '+ Add' above.")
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
                            let can_edit_this = !self.account_form_open || is_editing_this;
                            let title =
                                truncate_with_dots(&acc.profile.label, MAX_ACCOUNT_LABEL_CHARS);
                            let default_badge = if acc.is_default_outbound {
                                let badge_col = if acc.profile.enabled {
                                    pal.green_online
                                } else {
                                    pal.fg_muted
                                };
                                Some(("Default", badge_col))
                            } else {
                                None
                            };
                            let status_tag = if acc.profile.do_not_disturb {
                                "DND"
                            } else {
                                acc.status.short_label()
                            };
                            let line2 = format!(
                                "{} · {status_tag}",
                                truncate_with_dots(&acc.profile.aor_display(), 32)
                            );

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

                            list_row_3line(
                                ui,
                                &pal,
                                &title,
                                default_badge,
                                &line2,
                                &line3,
                                134.0,
                                |ui| {
                                    let remove_tip = if can_edit_this {
                                        "Remove account"
                                    } else {
                                        "Save or cancel current edit first"
                                    };
                                    if outline_icon_button_enabled(
                                        ui,
                                        &pal,
                                        ph::TRASH,
                                        btn_h,
                                        false,
                                        true,
                                        can_edit_this,
                                    )
                                    .on_hover_text(remove_tip)
                                    .clicked()
                                        && can_edit_this
                                    {
                                        remove_clicked = true;
                                    }

                                    let on_fill = if acc.profile.enabled {
                                        pal.green_online
                                    } else {
                                        pal.fg_muted
                                    };
                                    let toggle_resp = solid_button_sized_enabled(
                                        ui,
                                        &pal,
                                        if acc.profile.enabled { "ON" } else { "OFF" },
                                        on_fill,
                                        Vec2::new(50.0, btn_h),
                                        can_edit_this,
                                    );
                                    if !can_edit_this {
                                        toggle_resp
                                            .on_hover_text("Save or cancel current edit first");
                                    } else if toggle_resp.clicked() {
                                        toggle_enabled = true;
                                    }

                                    let edit_tip = if is_editing_this {
                                        "Close editor"
                                    } else if can_edit_this {
                                        "Edit account"
                                    } else {
                                        "Save or cancel current edit first"
                                    };
                                    if outline_icon_button_enabled(
                                        ui,
                                        &pal,
                                        ph::PENCIL_SIMPLE,
                                        btn_h,
                                        is_editing_this,
                                        false,
                                        can_edit_this,
                                    )
                                    .on_hover_text(edit_tip)
                                    .clicked()
                                        && can_edit_this
                                    {
                                        edit_clicked = true;
                                    }
                                },
                            );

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
                                        has_saved_password: acc.has_password,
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
                                        per_transport: [None, None, None],
                                    };
                                    self.account_draft.save_current_transport_state();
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
                                    self.render_account_editor_fields(ui, snap);
                                },
                            );
                        });
                    }
                }
            });
    }

    fn render_account_editor_fields(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;

        render_editor_group_header(ui, &pal, "Identity & Credentials", true);
        labeled_input_row(
            ui,
            &pal,
            "acc_profile_name",
            "Account Name",
            &mut self.account_draft.label,
            "e.g. Work PBX",
            false,
            false,
            true,
            MAX_ACCOUNT_LABEL_CHARS,
        );
        labeled_input_row(
            ui,
            &pal,
            "acc_display_name",
            "Display Name",
            &mut self.account_draft.display_name,
            "Optional caller name",
            false,
            false,
            true,
            MAX_DISPLAY_NAME_CHARS,
        );
        labeled_input_row(
            ui,
            &pal,
            "acc_username",
            "Username",
            &mut self.account_draft.username,
            "e.g. 1001",
            false,
            false,
            true,
            MAX_SIP_USERNAME_CHARS,
        );
        labeled_password_row(
            ui,
            &pal,
            "acc_password",
            "Password",
            &mut self.account_draft.password,
            self.account_draft.has_saved_password,
            self.account_draft.editing_id.is_some(),
            MAX_SIP_PASSWORD_CHARS,
        );

        render_editor_group_header(ui, &pal, "Server & Security", false);
        labeled_control_row(ui, &pal, "Registrar", true, |ui, ctrl_w| {
            let gap = 8.0_f32;
            ui.spacing_mut().item_spacing.x = gap;
            let port_w = 72.0;
            let host_w = (ctrl_w - port_w - gap).max(76.0);
            compact_input_with(
                ui,
                &pal,
                "acc_reg_host",
                &mut self.account_draft.registrar_host,
                "e.g. 172.21.0.4 or pbx.local",
                false,
                true,
                MAX_HOST_DOMAIN_CHARS,
                host_w,
            );
            compact_input_with(
                ui,
                &pal,
                "acc_reg_port",
                &mut self.account_draft.registrar_port,
                "Port",
                true,
                false,
                5,
                port_w,
            );
            self.account_draft
                .registrar_port
                .retain(|c| c.is_ascii_digit());
        });

        let domain_hint = if self.account_draft.registrar_host.trim().is_empty() {
            "Same as Registrar (optional)".to_string()
        } else {
            self.account_draft.registrar_host.trim().to_string()
        };
        labeled_input_row(
            ui,
            &pal,
            "acc_domain",
            "SIP Domain",
            &mut self.account_draft.domain,
            &domain_hint,
            false,
            false,
            true,
            MAX_HOST_DOMAIN_CHARS,
        );

        let prev_tr = self.account_draft.transport;
        let mut selected_tr = prev_tr;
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
            &mut selected_tr,
        ) && selected_tr != prev_tr
        {
            self.account_draft.switch_transport(prev_tr, selected_tr);
        }

        let prev_srtp = self.account_draft.srtp_policy;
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
        if prev_srtp != self.account_draft.srtp_policy
            && self.account_draft.srtp_policy == SrtpPolicy::SdesRequired
            && self.account_draft.transport != SipTransportKind::Tls
        {
            // Keep UI friction-free when testing mandatory SDES-SRTP on UDP/TCP lab accounts.
            self.account_draft.allow_lab_cleartext_sdes = true;
        }

        if self.account_draft.transport == SipTransportKind::Tls {
            labeled_input_row(
                ui,
                &pal,
                "acc_tls_sni",
                "TLS SNI",
                &mut self.account_draft.tls_server_name,
                "Optional hostname",
                false,
                false,
                true,
                MAX_HOST_DOMAIN_CHARS,
            );
            ui.checkbox(
                &mut self.account_draft.tls_accept_invalid_certs,
                "Accept self-signed TLS certs (Lab)",
            );
        } else if self.account_draft.srtp_policy == SrtpPolicy::SdesRequired {
            if self.account_draft.allow_lab_cleartext_sdes {
                ui.label(
                    RichText::new(
                        "Lab mode: cleartext SDES allowed over UDP/TCP (use TLS in production)",
                    )
                    .size(TOKENS.font_tiny)
                    .color(pal.fg_muted),
                );
            } else {
                ui.label(
                    RichText::new("RFC 4568: SDES Required mandates TLS transport")
                        .size(TOKENS.font_tiny)
                        .color(pal.red_danger),
                );
            }
            ui.checkbox(
                &mut self.account_draft.allow_lab_cleartext_sdes,
                "Allow Lab Cleartext SDES",
            );
        }
        self.account_draft.save_current_transport_state();

        render_editor_group_header(ui, &pal, "Audio & DTMF", false);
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

        ui.add_space(4.0);
        render_linked_codec_dropdowns(ui, &pal, &mut self.account_draft.preferred_codecs);

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);
        ui.columns(2, |cols| {
            if solid_button(
                &mut cols[0],
                &format!("{}  Save", ph::FLOPPY_DISK),
                pal.accent_yaru,
                TOKENS.form_btn_height,
            )
            .clicked()
            {
                let is_new = self.account_draft.editing_id.is_none();
                if is_new && snap.accounts.len() >= MAX_SIP_ACCOUNTS {
                    self.push_toast(
                        ToastKind::Error,
                        format!("Maximum of {MAX_SIP_ACCOUNTS} SIP accounts reached"),
                        None,
                    );
                    return;
                }
                let id = self
                    .account_draft
                    .editing_id
                    .clone()
                    .unwrap_or_else(|| AccountId(format!("acc-{}", now_ms())));
                let reg_host = self.account_draft.registrar_host.trim().to_string();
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

    fn render_settings_audio(&mut self, ui: &mut Ui, ctx: &Context, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let mut prefs = snap.preferences.clone();
        let mut changed = false;
        let dsp_opts = [
            (bmphone_core::VoiceDspLevel::Off, "Off"),
            (bmphone_core::VoiceDspLevel::Low, "Low"),
            (bmphone_core::VoiceDspLevel::Medium, "Med"),
            (bmphone_core::VoiceDspLevel::High, "High"),
        ];

        ScrollArea::vertical()
            .id_salt("settings-audio-scroll")
            .show(ui, |ui| {
                card_frame(&pal).show(ui, |ui| {
                    let mut refresh_devices = false;
                    let mut start_mic_test = false;
                    let mic_btn_label = match snap.mic_test_phase {
                        MicTestPhase::Idle => format!("{} Test (3s)", ph::MICROPHONE),
                        MicTestPhase::Recording { remaining_ms } => {
                            format!(
                                "{} Rec {:.1}s…",
                                ph::MICROPHONE,
                                (remaining_ms as f32) / 1000.0
                            )
                        }
                        MicTestPhase::PlayingBack { remaining_ms } => {
                            format!("{} Play {:.1}s…", ph::PLAY, (remaining_ms as f32) / 1000.0)
                        }
                    };
                    let mic_testing = snap.mic_test_phase != MicTestPhase::Idle;

                    section_header(ui, &pal, "Microphone", TOKENS.font_body, 28.0, |ui| {
                        if outline_icon_button(ui, &pal, ph::ARROWS_CLOCKWISE, 28.0, false, false)
                            .on_hover_text("Refresh audio devices")
                            .clicked()
                        {
                            refresh_devices = true;
                        }
                        if outline_button_sized(
                            ui,
                            &pal,
                            &mic_btn_label,
                            mic_testing,
                            98.0,
                            ControlSize::Sm,
                        )
                        .on_hover_text("Record 3 seconds of microphone audio and play it back")
                        .clicked()
                        {
                            start_mic_test = true;
                        }
                    });
                    if refresh_devices {
                        self.dispatch(UiCommand::RefreshAudioDevices);
                    }
                    if start_mic_test {
                        self.dispatch(UiCommand::StartMicEchoTest);
                    }

                    ui.add_space(4.0);
                    let active_mic_id = prefs
                        .audio
                        .input_device
                        .as_deref()
                        .filter(|s| !is_system_default_alias(s))
                        .map(str::to_owned);
                    let selected_mic_label = resolve_selected_device_label(
                        active_mic_id.as_deref(),
                        &snap.audio_devices.inputs,
                    );
                    egui::ComboBox::from_id_salt("mic_device_combo")
                        .width(ui.available_width())
                        .selected_text(selected_mic_label)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(
                                    active_mic_id.is_none(),
                                    "System Default (PipeWire)",
                                )
                                .clicked()
                            {
                                prefs.audio.input_device = None;
                                changed = true;
                            }
                            for dev in &snap.audio_devices.inputs {
                                let is_sel = active_mic_id
                                    .as_deref()
                                    .is_some_and(|saved| saved == dev.id || saved == dev.label);
                                if ui
                                    .selectable_label(is_sel, short_device_label(&dev.label))
                                    .clicked()
                                {
                                    prefs.audio.input_device = Some(dev.id.clone());
                                    changed = true;
                                }
                            }
                        });

                    // Live 48 kHz microphone VU level bar
                    ui.add_space(3.0);
                    let vu_w = ui.available_width();
                    let (vu_rect, _) = ui.allocate_exact_size(Vec2::new(vu_w, 8.0), Sense::hover());
                    ui.painter().rect_filled(
                        vu_rect,
                        CornerRadius::same(TOKENS.radius_xs),
                        pal.bg_subtle,
                    );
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
                        ui.painter().rect_filled(
                            fill_rect,
                            CornerRadius::same(TOKENS.radius_xs),
                            vu_color,
                        );
                    }

                    changed |= render_percentage_gain_slider(
                        ui,
                        &pal,
                        "mic_gain_pct_slider",
                        "Mic Gain",
                        &mut prefs.audio.mic_gain_db,
                        prefs.audio.mic_agc.is_active(),
                    );
                    let (agc_changed, agc_help_clicked) = inline_pill_selector_with_help(
                        ui,
                        &pal,
                        "mic_agc_level_selector",
                        "Auto Gain",
                        self.active_audio_help
                            .is_some_and(|(t, _)| t == AudioHelpTopic::MicAutoGain),
                        &dsp_opts,
                        &mut prefs.audio.mic_agc,
                    );
                    changed |= agc_changed;
                    if let Some(btn_rect) = agc_help_clicked {
                        toggle_help_topic(
                            &mut self.active_audio_help,
                            AudioHelpTopic::MicAutoGain,
                            btn_rect,
                        );
                    }
                });

                ui.add_space(TOKENS.section_gap);
                card_frame(&pal).show(ui, |ui| {
                    let mut play_spk_test = false;
                    section_header(ui, &pal, "Speakers", TOKENS.font_body, 28.0, |ui| {
                        if outline_button_sized(
                            ui,
                            &pal,
                            &format!("{} Test", ph::SPEAKER_HIGH),
                            false,
                            78.0,
                            ControlSize::Sm,
                        )
                        .on_hover_text("Play speaker test chime")
                        .clicked()
                        {
                            play_spk_test = true;
                        }
                    });
                    if play_spk_test {
                        self.dispatch(UiCommand::PlaySpeakerTest);
                    }

                    ui.add_space(4.0);
                    let active_spk_id = prefs
                        .audio
                        .output_device
                        .as_deref()
                        .filter(|s| !is_system_default_alias(s))
                        .map(str::to_owned);
                    let selected_spk_label = resolve_selected_device_label(
                        active_spk_id.as_deref(),
                        &snap.audio_devices.outputs,
                    );
                    egui::ComboBox::from_id_salt("spk_device_combo")
                        .width(ui.available_width())
                        .selected_text(selected_spk_label)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(
                                    active_spk_id.is_none(),
                                    "System Default (PipeWire)",
                                )
                                .clicked()
                            {
                                prefs.audio.output_device = None;
                                changed = true;
                            }
                            for dev in &snap.audio_devices.outputs {
                                let is_sel = active_spk_id
                                    .as_deref()
                                    .is_some_and(|saved| saved == dev.id || saved == dev.label);
                                if ui
                                    .selectable_label(is_sel, short_device_label(&dev.label))
                                    .clicked()
                                {
                                    prefs.audio.output_device = Some(dev.id.clone());
                                    changed = true;
                                }
                            }
                        });

                    changed |= render_percentage_gain_slider(
                        ui,
                        &pal,
                        "speaker_gain_pct_slider",
                        "Speaker Gain",
                        &mut prefs.audio.speaker_gain_db,
                        false,
                    );
                    let (spk_agc_changed, spk_help_clicked) = inline_pill_selector_with_help(
                        ui,
                        &pal,
                        "speaker_agc_level_selector",
                        "Auto Level",
                        self.active_audio_help
                            .is_some_and(|(t, _)| t == AudioHelpTopic::SpeakerAutoLevel),
                        &dsp_opts,
                        &mut prefs.audio.speaker_agc,
                    );
                    changed |= spk_agc_changed;
                    if let Some(btn_rect) = spk_help_clicked {
                        toggle_help_topic(
                            &mut self.active_audio_help,
                            AudioHelpTopic::SpeakerAutoLevel,
                            btn_rect,
                        );
                    }
                });

                ui.add_space(TOKENS.section_gap);
                card_frame(&pal).show(ui, |ui| {
                    section_header(
                        ui,
                        &pal,
                        "Voice Clarity & Ringtone",
                        TOKENS.font_body,
                        22.0,
                        |_ui| {},
                    );

                    let selected_aec_text = if !prefs.audio.aec3_enabled {
                        "Off (Clean Audio)"
                    } else {
                        prefs.audio.aec_backend.label()
                    };
                    let (_, aec_help_clicked) = labeled_control_row_with_help(
                        ui,
                        &pal,
                        "Echo Cancel",
                        self.active_audio_help
                            .is_some_and(|(t, _)| t == AudioHelpTopic::EchoCancel),
                        true,
                        |ui, ctrl_w| {
                            egui::ComboBox::from_id_salt("aec_backend_dropdown")
                                .width(ctrl_w)
                                .selected_text(truncate_with_dots(selected_aec_text, 28))
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(
                                            !prefs.audio.aec3_enabled,
                                            "Off (Clean Audio)",
                                        )
                                        .clicked()
                                    {
                                        prefs.audio.aec3_enabled = false;
                                        changed = true;
                                    }
                                    for backend in bmphone_core::EchoCancellerBackend::ALL {
                                        let is_sel = prefs.audio.aec3_enabled
                                            && prefs.audio.aec_backend == backend;
                                        if ui.selectable_label(is_sel, backend.label()).clicked() {
                                            prefs.audio.aec3_enabled = true;
                                            prefs.audio.aec_backend = backend;
                                            changed = true;
                                        }
                                    }
                                });
                        },
                    );
                    if let Some(btn_rect) = aec_help_clicked {
                        toggle_help_topic(
                            &mut self.active_audio_help,
                            AudioHelpTopic::EchoCancel,
                            btn_rect,
                        );
                    }

                    let (ns_changed, ns_help_clicked) = inline_pill_selector_with_help(
                        ui,
                        &pal,
                        "mic_ns_level_selector",
                        "Noise Filter",
                        self.active_audio_help
                            .is_some_and(|(t, _)| t == AudioHelpTopic::NoiseSuppress),
                        &dsp_opts,
                        &mut prefs.audio.mic_noise_suppression,
                    );
                    changed |= ns_changed;
                    if let Some(btn_rect) = ns_help_clicked {
                        toggle_help_topic(
                            &mut self.active_audio_help,
                            AudioHelpTopic::NoiseSuppress,
                            btn_rect,
                        );
                    }

                    ui.add_space(4.0);
                    let div_y = ui.cursor().top();
                    let avail_r = ui.available_rect_before_wrap();
                    ui.painter().line_segment(
                        [
                            Pos2::new(avail_r.left() + 2.0, div_y),
                            Pos2::new(avail_r.right() - 2.0, div_y),
                        ],
                        Stroke::new(1.0_f32, pal.border_subtle()),
                    );
                    ui.add_space(5.0);

                    let custom_name = prefs.audio.custom_ringtone_name.clone();
                    let has_custom = custom_name.is_some();
                    let is_custom_active =
                        prefs.audio.ringtone_id == CUSTOM_RINGTONE_ID && has_custom;
                    let selected_ringtone_label = if is_custom_active {
                        format!("Custom · {}", custom_name.as_deref().unwrap_or("Audio"))
                    } else {
                        find_ringtone_preset(&prefs.audio.ringtone_id)
                            .label
                            .to_string()
                    };

                    let mut preview_clicked = false;
                    let mut browse_clicked = false;
                    let mut remove_custom_clicked = false;
                    let mut newly_selected_ringtone: Option<String> = None;
                    let picker_open = self.pending_ringtone_picker.is_some();

                    labeled_control_row(ui, &pal, "Ringtone", true, |ui, ctrl_w| {
                        let gap = 6.0_f32;
                        ui.spacing_mut().item_spacing.x = gap;
                        let btn_sz = COMPACT_INPUT_HEIGHT;
                        let combo_w = (ctrl_w - btn_sz * 2.0 - gap * 2.0).max(80.0);
                        egui::ComboBox::from_id_salt("ringtone_preset_combo")
                            .width(combo_w)
                            .selected_text(truncate_with_dots(&selected_ringtone_label, 20))
                            .show_ui(ui, |ui| {
                                if let Some(ref cname) = custom_name {
                                    let custom_item =
                                        format!("Custom · {}", truncate_with_dots(cname, 22));
                                    if ui
                                        .selectable_label(
                                            prefs.audio.ringtone_id == CUSTOM_RINGTONE_ID,
                                            custom_item,
                                        )
                                        .clicked()
                                    {
                                        prefs.audio.ringtone_id = CUSTOM_RINGTONE_ID.to_string();
                                        newly_selected_ringtone =
                                            Some(CUSTOM_RINGTONE_ID.to_string());
                                        changed = true;
                                    }
                                }
                                for preset in RINGTONE_PRESETS {
                                    if ui
                                        .selectable_label(
                                            prefs.audio.ringtone_id == preset.id,
                                            preset.label,
                                        )
                                        .clicked()
                                    {
                                        prefs.audio.ringtone_id = preset.id.to_string();
                                        newly_selected_ringtone = Some(preset.id.to_string());
                                        changed = true;
                                    }
                                }
                            });

                        if outline_icon_button_enabled(
                            ui,
                            &pal,
                            ph::FOLDER_OPEN,
                            btn_sz,
                            picker_open,
                            false,
                            !picker_open,
                        )
                        .on_hover_text(
                            "Choose custom ringtone file (MP3, WAV, OGG, Opus, FLAC, M4A)",
                        )
                        .clicked()
                            && !picker_open
                        {
                            browse_clicked = true;
                        }

                        let icon = if snap.tone_playing {
                            ph::STOP
                        } else {
                            ph::PLAY
                        };
                        let tip = if snap.tone_playing {
                            "Stop preview"
                        } else {
                            "Preview ringtone (up to 20s)"
                        };
                        if outline_icon_button(ui, &pal, icon, btn_sz, snap.tone_playing, false)
                            .on_hover_text(tip)
                            .clicked()
                        {
                            preview_clicked = true;
                        }
                    });

                    ui.horizontal(|ui| {
                        let status_text = if let Some(ref cname) = custom_name {
                            format!("Custom file: {}", truncate_with_dots(cname, 28))
                        } else {
                            "Supports: MP3, WAV, OGG, Opus, FLAC, M4A".to_string()
                        };
                        ui.add(
                            egui::Label::new(
                                RichText::new(status_text)
                                    .size(TOKENS.font_tiny)
                                    .color(pal.fg_muted),
                            )
                            .truncate(),
                        );
                        if has_custom {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Label::new(
                                            RichText::new(format!("{} Remove", ph::X))
                                                .size(TOKENS.font_tiny)
                                                .color(pal.red_danger),
                                        )
                                        .sense(Sense::CLICK),
                                    )
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text("Remove imported custom ringtone")
                                    .clicked()
                                {
                                    remove_custom_clicked = true;
                                }
                            });
                        }
                    });

                    if browse_clicked {
                        self.pending_ringtone_picker = Some(spawn_ringtone_file_picker());
                    } else if remove_custom_clicked {
                        self.dispatch(UiCommand::ClearCustomRingtone);
                    } else if preview_clicked {
                        if snap.tone_playing {
                            self.dispatch(UiCommand::StopAudioPreview);
                        } else {
                            self.dispatch(UiCommand::PreviewRingtone {
                                ringtone_id: prefs.audio.ringtone_id.clone(),
                            });
                        }
                    } else if let Some(new_id) = newly_selected_ringtone {
                        if snap.tone_playing {
                            self.dispatch(UiCommand::PreviewRingtone {
                                ringtone_id: new_id,
                            });
                        }
                    }
                });
            });

        if changed {
            self.dispatch(UiCommand::UpdatePreferences { preferences: prefs });
        }

        if self.active_audio_help.is_some() {
            self.render_audio_help_popover(ctx);
        }
    }

    fn render_settings_general(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let mut prefs = snap.preferences.clone();
        let mut changed = false;

        ScrollArea::vertical()
            .id_salt("settings-general-scroll")
            .show(ui, |ui| {
                card_frame(&pal).show(ui, |ui| {
                    section_header(
                        ui,
                        &pal,
                        "Desktop Behavior & Scale",
                        TOKENS.font_body,
                        22.0,
                        |_ui| {},
                    );
                    let current_pct = ((prefs.ui_scale.clamp(MIN_UI_SCALE, MAX_UI_SCALE) * 10.0)
                        .round() as i32
                        * 10)
                        .clamp(90, 180);
                    labeled_control_row(ui, &pal, "Interface Scale", true, |ui, ctrl_w| {
                        egui::ComboBox::from_id_salt("ui_scale_dropdown")
                            .width(ctrl_w)
                            .selected_text(format!("{current_pct}%"))
                            .show_ui(ui, |ui| {
                                for pct in UI_SCALE_STEPS_PCT {
                                    if ui
                                        .selectable_label(current_pct == pct, format!("{pct}%"))
                                        .clicked()
                                    {
                                        prefs.ui_scale = (pct as f32) / 100.0;
                                        changed = true;
                                    }
                                }
                            });
                    });

                    changed |= ui
                        .checkbox(
                            &mut prefs.close_to_tray,
                            "Close [×] hides bmphone to background",
                        )
                        .changed();
                    if prefs.close_to_tray && !snap.tray_available {
                        ui.label(
                            RichText::new(
                                "Note: No system tray detected; launch bmphone again from app menu to reopen.",
                            )
                            .size(TOKENS.font_tiny)
                            .color(pal.fg_muted),
                        );
                    }
                });

                ui.add_space(TOKENS.section_gap);
                card_frame(&pal).show(ui, |ui| {
                    section_header(ui, &pal, "Voice Visualizer", TOKENS.font_body, 22.0, |_ui| {});
                    changed |= inline_pill_selector(
                        ui,
                        &pal,
                        "visualizer_enabled_toggle",
                        "Spectrum Bars",
                        &[(false, "Off"), (true, "On")],
                        &mut prefs.audio.visualizer.enabled,
                    );
                });

                ui.add_space(TOKENS.section_gap);
                card_frame(&pal).show(ui, |ui| {
                    section_header(
                        ui,
                        &pal,
                        "Contacts Directory",
                        TOKENS.font_body,
                        22.0,
                        |_ui| {},
                    );
                    changed |= inline_pill_selector(
                        ui,
                        &pal,
                        "contact_sort_order_toggle",
                        "Sort Contacts",
                        &[
                            (ContactSortOrder::ByName, "Name (A–Z)"),
                            (ContactSortOrder::ByExtension, "Extension"),
                        ],
                        &mut prefs.contact_sort_order,
                    );
                });
            });

        if changed {
            self.dispatch(UiCommand::UpdatePreferences { preferences: prefs });
        }
    }

    fn render_audio_help_popover(&mut self, ctx: &Context) {
        let Some((topic, anchor_rect)) = self.active_audio_help else {
            return;
        };
        let pal = self.palette;
        let screen = ctx.screen_rect();
        let pop_w = 296.0_f32.min((screen.width() - 24.0).max(220.0));
        let est_h = 192.0_f32;
        let x = anchor_rect
            .left()
            .clamp(12.0, (screen.right() - pop_w - 12.0).max(12.0));
        let y = if anchor_rect.bottom() + est_h + 10.0 <= screen.bottom() {
            anchor_rect.bottom() + 6.0
        } else {
            (anchor_rect.top() - est_h - 6.0).max(40.0)
        };

        let (title, summary, bullets): (&str, &str, [&str; 3]) = match topic {
            AudioHelpTopic::MicAutoGain => (
                "Microphone Auto Gain (AGC)",
                "Automatically levels your voice and prevents loud peaks from clipping without boosting background silence. While active, manual Mic Gain is set to Auto.",
                [
                    "Low — Gentle lift (+10 dB max). Best for speakerphone.",
                    "Med — Balanced leveling (+16 dB max) for headsets and USB mics.",
                    "High — Strong boost (+24 dB max) for very quiet laptop mics.",
                ],
            ),
            AudioHelpTopic::SpeakerAutoLevel => (
                "Speaker Auto Level (ALC)",
                "Balances quiet and loud callers to a steady listening level and softens sudden loud clicks. The Speaker Gain slider still controls your headphone volume.",
                [
                    "Low — Peak limiter + gentle lift (+10 dB) with zero hiss boost.",
                    "Med — Balanced everyday caller normalization (+16 dB max).",
                    "High — Maximum boost (+22 dB max) for whisper-quiet callers.",
                ],
            ),
            AudioHelpTopic::EchoCancel => (
                "Acoustic Echo Cancellation (AEC)",
                "Removes your speakers' sound from your microphone so the caller doesn't hear an echo. Keep Off when wearing headphones for purest audio.",
                [
                    "Built-in — Dual-filter P-MDF tuned for wide desktop/USB delays.",
                    "Sonora — Pure-Rust port of WebRTC APM (AEC3 + HPF).",
                    "AEC3 — Pure-Rust WebRTC linear AEC3 graph pipeline.",
                ],
            ),
            AudioHelpTopic::NoiseSuppress => (
                "Microphone Noise Filter (DNR)",
                "Reduces steady background microphone noise such as fans, air conditioning, and high-frequency USB interference.",
                [
                    "Low (~6 dB) — Light hiss cleanup keeping natural voice warmth.",
                    "Med (~12 dB) — Office background, fan, and USB whine cleanup.",
                    "High (~21 dB) — Strong suppression for noisy environments.",
                ],
            ),
        };

        let mut close_clicked = false;
        let area_resp = egui::Area::new(Id::new(("audio-help-popover", topic as u8)))
            .order(Order::Foreground)
            .fixed_pos(Pos2::new(x, y))
            .show(ctx, |ui| {
                ui.set_width(pop_w);
                popover_frame(&pal, 12).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(
                            RichText::new(ph::QUESTION)
                                .size(TOKENS.font_body)
                                .color(pal.accent_yaru),
                        );
                        ui.label(
                            RichText::new(title)
                                .size(TOKENS.font_label)
                                .color(pal.fg_primary)
                                .strong(),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if circle_icon_button(ui, &pal, 20.0, false, |p, c, col| {
                                paint_close_x(p, c, 8.5, col);
                            })
                            .clicked()
                            {
                                close_clicked = true;
                            }
                        });
                    });
                    ui.add_space(5.0);
                    ui.label(
                        RichText::new(summary)
                            .size(TOKENS.font_sub)
                            .color(pal.fg_muted),
                    );
                    ui.add_space(6.0);
                    for bullet in bullets {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(
                                RichText::new("•")
                                    .size(TOKENS.font_tiny)
                                    .color(pal.accent_yaru)
                                    .strong(),
                            );
                            ui.label(
                                RichText::new(bullet)
                                    .size(TOKENS.font_tiny)
                                    .color(pal.fg_primary),
                            );
                        });
                    }
                });
            })
            .response;

        let esc_pressed = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let pointer_pressed = ctx.input(|i| i.pointer.primary_pressed());
        let pointer_pos = ctx.input(|i| i.pointer.interact_pos()).unwrap_or_default();
        let on_anchor = anchor_rect.expand(4.0).contains(pointer_pos);
        if close_clicked
            || esc_pressed
            || (pointer_pressed && !area_resp.rect.contains(pointer_pos) && !on_anchor)
        {
            self.active_audio_help = None;
        }
    }

    fn render_settings_logs(&mut self, ui: &mut Ui, ctx: &Context, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let prev_level = self.log_level_filter;
        ui.horizontal(|ui| {
            let seg_w = (ui.available_width() - 166.0).clamp(150.0, 214.0);
            segmented_tabs_compact(
                ui,
                &pal,
                "log_level_tabs",
                seg_w,
                &[
                    (LogLevel::Info, "INFO+"),
                    (LogLevel::Warn, "WARN+"),
                    (LogLevel::Error, "ERROR"),
                ],
                &mut self.log_level_filter,
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = TOKENS.row_action_gap;
                if outline_pill_sized(
                    ui,
                    &pal,
                    &format!("{} Clear", ph::TRASH),
                    false,
                    Vec2::new(76.0, COMPACT_SEGMENTED_HEIGHT),
                    TOKENS.font_sub,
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
                    Vec2::new(74.0, COMPACT_SEGMENTED_HEIGHT),
                    TOKENS.font_sub,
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

        ui.add_space(TOKENS.section_gap.min(8.0));
        let avail_h = ui.available_height();
        let item_gap = ui.spacing().item_spacing.y;
        let has_dump = crate::IS_DEV_MODE;
        let has_export = snap.last_black_box_call.is_some();
        let has_footer = has_dump || has_export;
        let footer_id = ui.id().with(("logs_footer_h", has_dump, has_export));
        let est_footer_h =
            (if has_dump { 142.0 } else { 0.0 }) + (if has_export { 44.0 } else { 0.0 });
        let measured_footer_h = if has_footer {
            ui.ctx()
                .data(|d| d.get_temp::<f32>(footer_id))
                .unwrap_or(est_footer_h)
        } else {
            0.0
        };
        let log_card_chrome = f32::from(TOKENS.card_margin) * 2.0 + 4.0;
        let gap_to_footer = if has_footer {
            (TOKENS.section_gap - item_gap).max(0.0)
        } else {
            0.0
        };
        let footer_reserve = if has_footer {
            measured_footer_h + gap_to_footer + item_gap * 2.0
        } else {
            0.0
        };
        let log_scroll_h = (avail_h - footer_reserve - log_card_chrome - 4.0).max(72.0);

        ScrollArea::vertical()
            .id_salt("logs-page-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                card_frame(&pal).show(ui, |ui| {
                    ScrollArea::vertical()
                        .id_salt("logs-scroll")
                        .max_height(log_scroll_h)
                        .min_scrolled_height(log_scroll_h)
                        .auto_shrink([false, false])
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            if snap.logs.is_empty() {
                                ui.label(
                                    RichText::new("No log entries at selected level.")
                                        .monospace()
                                        .size(TOKENS.font_sub)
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
                                            .size(TOKENS.font_sub)
                                            .color(col),
                                    );
                                }
                            }
                        });
                });

                if has_footer {
                    ui.add_space(gap_to_footer);
                    let footer_resp = ui.vertical(|ui| {
                        if crate::IS_DEV_MODE {
                            card_frame(&pal).show(ui, |ui| {
                                let mut auto_dump = snap.aec_dump.auto_record_calls;
                                let prev_auto = auto_dump;
                                inline_pill_selector(
                                    ui,
                                    &pal,
                                    "aec_dump_auto_calls",
                                    "AEC Call Dump",
                                    &[(false, "Manual"), (true, "Auto")],
                                    &mut auto_dump,
                                );
                                if auto_dump != prev_auto {
                                    self.dispatch(UiCommand::SetAecDumpAuto { enabled: auto_dump });
                                }

                                ui.add_space(4.0);
                                if snap.aec_dump.is_recording {
                                    let secs = snap.aec_dump.recorded_ms / 1_000;
                                    let tenths = (snap.aec_dump.recorded_ms % 1_000) / 100;
                                    if solid_button(
                                        ui,
                                        &format!(
                                            "{}  Stop & Save 5-WAV Stack ({secs}.{tenths}s)",
                                            ph::STOP_CIRCLE
                                        ),
                                        pal.red_danger,
                                        34.0,
                                    )
                                    .clicked()
                                    {
                                        self.dispatch(UiCommand::StopAecDump);
                                    }
                                } else if outline_pill_button(
                                    ui,
                                    &pal,
                                    &format!("{}  Start New 5-WAV AEC Dump", ph::RECORD),
                                    false,
                                    34.0,
                                )
                                .clicked()
                                {
                                    self.dispatch(UiCommand::StartAecDump);
                                }

                                let status_note = if let Some(ref folder) =
                                    snap.aec_dump.last_saved_folder
                                {
                                    format!(
                                        "Saved {} · {}/{folder}",
                                        snap.aec_dump.saved_count, snap.aec_dump.base_dir_display
                                    )
                                } else {
                                    format!(
                                        "Output: {}/<date>_dump-NNN/ (5 WAV + meta.json)",
                                        snap.aec_dump.base_dir_display
                                    )
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(status_note)
                                            .monospace()
                                            .size(TOKENS.font_tiny)
                                            .color(pal.fg_muted),
                                    )
                                    .truncate(),
                                );
                            });
                        }

                        if let Some((acc_id, call_id)) = snap.last_black_box_call.clone() {
                            if crate::IS_DEV_MODE {
                                ui.add_space(TOKENS.section_gap);
                            }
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
                    });

                    let actual_footer_h = footer_resp.response.rect.height();
                    if (actual_footer_h - measured_footer_h).abs() > 0.5 {
                        ui.ctx()
                            .data_mut(|d| d.insert_temp(footer_id, actual_footer_h));
                        ui.ctx().request_repaint();
                    }
                }
            });
    }

    fn render_settings_about(&mut self, ui: &mut Ui, ctx: &Context) {
        let pal = self.palette;
        let version_badge = concat!("v", env!("CARGO_PKG_VERSION"));

        ScrollArea::vertical()
            .id_salt("settings-about-scroll")
            .show(ui, |ui| {
                // Hero App Identity Card (GNOME / Libadwaita About style)
                card_frame(&pal).show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(6.0);
                        icon_badge(
                            ui,
                            &pal,
                            ph::PHONE_CALL,
                            pal.accent_yaru,
                            54.0,
                            if pal.is_dark { 0.22 } else { 0.14 },
                        );
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("bmphone")
                                .size(TOKENS.font_heading)
                                .color(pal.fg_primary)
                                .strong(),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(version_badge)
                                .monospace()
                                .size(TOKENS.font_sub)
                                .color(pal.fg_muted),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Minimalist Linux Desktop SIP Softphone")
                                .size(TOKENS.font_sub)
                                .color(pal.fg_primary),
                        );
                        ui.label(
                            RichText::new("Powered by bmsip · 100% Safe Rust · PipeWire / ALSA")
                                .size(TOKENS.font_tiny)
                                .color(pal.fg_muted),
                        );
                        ui.add_space(4.0);
                    });
                });

                ui.add_space(TOKENS.section_gap);

                // Author & Project Links Card
                card_frame(&pal).show(ui, |ui| {
                    section_header(
                        ui,
                        &pal,
                        "Author & Project",
                        TOKENS.font_body,
                        22.0,
                        |_ui| {},
                    );
                    ui.add_space(2.0);

                    render_about_kv_row(
                        ui,
                        &pal,
                        ph::USER_CIRCLE,
                        "Author",
                        "Sergei Z. (byMaker)",
                        None,
                        None,
                    );
                    ui.separator();

                    let mut open_web = false;
                    let mut copy_web = false;
                    render_about_kv_row(
                        ui,
                        &pal,
                        ph::GLOBE,
                        "Website",
                        "bymaker.com",
                        Some("Open https://bymaker.com"),
                        Some((&mut open_web, &mut copy_web)),
                    );
                    if open_web {
                        ctx.open_url(OpenUrl::new_tab("https://bymaker.com"));
                    } else if copy_web {
                        ctx.copy_text("https://bymaker.com".to_string());
                        self.push_toast(ToastKind::Success, "Copied website URL", None);
                    }
                    ui.separator();

                    let mut open_gh = false;
                    let mut copy_gh = false;
                    render_about_kv_row(
                        ui,
                        &pal,
                        ph::GITHUB_LOGO,
                        "GitHub",
                        "github.com/byMaker/bmphone",
                        Some("Open https://github.com/byMaker/bmphone"),
                        Some((&mut open_gh, &mut copy_gh)),
                    );
                    if open_gh {
                        ctx.open_url(OpenUrl::new_tab("https://github.com/byMaker/bmphone"));
                    } else if copy_gh {
                        ctx.copy_text("https://github.com/byMaker/bmphone".to_string());
                        self.push_toast(ToastKind::Success, "Copied GitHub repository URL", None);
                    }
                    ui.separator();

                    let mut open_mail = false;
                    let mut copy_mail = false;
                    render_about_kv_row(
                        ui,
                        &pal,
                        ph::ENVELOPE_SIMPLE,
                        "Contact",
                        "git@bymaker.com",
                        Some("Send email to git@bymaker.com"),
                        Some((&mut open_mail, &mut copy_mail)),
                    );
                    if open_mail {
                        ctx.open_url(OpenUrl::new_tab("mailto:git@bymaker.com"));
                    } else if copy_mail {
                        ctx.copy_text("git@bymaker.com".to_string());
                        self.push_toast(ToastKind::Success, "Copied git@bymaker.com", None);
                    }
                });

                ui.add_space(TOKENS.section_gap);

                // License & Commercial Terms Card
                card_frame(&pal).show(ui, |ui| {
                    section_header(ui, &pal, "License", TOKENS.font_body, 24.0, |ui| {
                        let (lic_bg, lic_border) = pal.tinted_pair(pal.green_online);
                        Frame::new()
                            .fill(lic_bg)
                            .stroke(Stroke::new(1.0_f32, lic_border))
                            .corner_radius(CornerRadius::same(TOKENS.radius_sm))
                            .inner_margin(Margin::symmetric(8, 2))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("AGPL-3.0-only")
                                        .monospace()
                                        .size(TOKENS.font_micro)
                                        .color(pal.green_online)
                                        .strong(),
                                );
                            });
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Copyright © 2026 Sergei Z. (byMaker)")
                            .size(TOKENS.font_sub)
                            .color(pal.fg_primary)
                            .strong(),
                    );
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(
                            "This program is free software distributed under the GNU Affero General Public License v3.0 (AGPL-3.0-only), without any warranty.",
                        )
                        .size(TOKENS.font_sub)
                        .color(pal.fg_muted),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Commercial Licensing: Dual-licensing for closed-source or proprietary integrations is available from the copyright holder at git@bymaker.com.",
                        )
                        .size(TOKENS.font_sub)
                        .color(pal.fg_muted),
                    );
                });

                ui.add_space(TOKENS.section_gap);

                // Third-Party Open-Source Notices Card
                card_frame(&pal).show(ui, |ui| {
                    let toggle_lbl = if self.about_notices_open {
                        format!("{} Hide", ph::CARET_UP)
                    } else {
                        format!("{} Show", ph::CARET_DOWN)
                    };
                    let mut toggle_notices = false;
                    section_header(
                        ui,
                        &pal,
                        "Third-Party Credits",
                        TOKENS.font_body,
                        28.0,
                        |ui| {
                            if outline_button_sized(
                                ui,
                                &pal,
                                &toggle_lbl,
                                self.about_notices_open,
                                74.0,
                                ControlSize::Sm,
                            )
                            .clicked()
                            {
                                toggle_notices = true;
                            }
                        },
                    );
                    if toggle_notices {
                        self.about_notices_open = !self.about_notices_open;
                    }

                    animated_collapsible(
                        ui,
                        "about_third_party_notices",
                        self.about_notices_open,
                        |ui| {
                            ui.add_space(4.0);
                            ui.separator();
                            ui.add_space(4.0);
                            for (idx, (crate_name, license_tag, desc, url)) in [
                                (
                                    "bmsip",
                                    "AGPL-3.0-only",
                                    "byMaker Sans-I/O SIP, SDP, RTP/SRTP & audio core",
                                    "https://github.com/byMaker/bmsip",
                                ),
                                (
                                    "sonora",
                                    "BSD-3-Clause",
                                    "Pure-Rust WebRTC AudioProcessing (AEC3, AGC2 & NS)",
                                    "https://github.com/dignifiedquire/sonora",
                                ),
                                (
                                    "aec3",
                                    "MIT OR BSD-3-Clause",
                                    "Pure-Rust WebRTC AEC3 pipeline port",
                                    "https://github.com/RubyBit/aec3-rs",
                                ),
                                (
                                    "opus-pure",
                                    "MIT OR Apache-2.0",
                                    "Pure-Rust RFC 6716 Opus audio codec",
                                    "https://github.com/stephenberry/opus-pure",
                                ),
                                (
                                    "symphonia",
                                    "MPL-2.0",
                                    "Pure-Rust MP3, WAV, FLAC, OGG & M4A audio decoding",
                                    "https://github.com/pdeljanov/Symphonia",
                                ),
                                (
                                    "cpal",
                                    "Apache-2.0",
                                    "Cross-platform low-latency audio I/O",
                                    "https://github.com/RustAudio/cpal",
                                ),
                                (
                                    "rtrb",
                                    "MIT OR Apache-2.0",
                                    "Wait-free realtime SPSC ring buffer",
                                    "https://github.com/mgeier/rtrb",
                                ),
                                (
                                    "egui & eframe",
                                    "MIT OR Apache-2.0",
                                    "Immediate-mode Linux Wayland/X11 GUI",
                                    "https://github.com/emilk/egui",
                                ),
                                (
                                    "egui-phosphor",
                                    "MIT",
                                    "Phosphor icon set for egui",
                                    "https://github.com/amPerl/egui-phosphor",
                                ),
                                (
                                    "rustls",
                                    "Apache-2.0 / ISC / MIT",
                                    "Modern memory-safe TLS 1.2 & 1.3",
                                    "https://github.com/rustls/rustls",
                                ),
                                (
                                    "keyring",
                                    "MIT OR Apache-2.0",
                                    "Linux Secret Service / OS Keyring storage",
                                    "https://github.com/hwchen/keyring-rs",
                                ),
                                (
                                    "ksni",
                                    "Apache-2.0",
                                    "StatusNotifierItem D-Bus system tray",
                                    "https://github.com/iovxw/ksni",
                                ),
                            ]
                            .into_iter()
                            .enumerate()
                            {
                                if idx > 0 {
                                    ui.add_space(2.0);
                                    ui.separator();
                                    ui.add_space(2.0);
                                }
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(crate_name)
                                            .monospace()
                                            .size(TOKENS.font_sub)
                                            .color(pal.fg_primary)
                                            .strong(),
                                    );
                                    ui.label(
                                        RichText::new(format!("({license_tag})"))
                                            .monospace()
                                            .size(TOKENS.font_tiny)
                                            .color(pal.accent_yaru),
                                    );
                                    ui.with_layout(
                                        Layout::right_to_left(Align::Center),
                                        |ui| {
                                            if outline_icon_button(
                                                ui,
                                                &pal,
                                                ph::ARROW_SQUARE_OUT,
                                                26.0,
                                                false,
                                                false,
                                            )
                                            .on_hover_text(format!("Open {url}"))
                                            .clicked()
                                            {
                                                ctx.open_url(OpenUrl::new_tab(url));
                                            }
                                        },
                                    );
                                });
                                ui.label(
                                    RichText::new(desc)
                                        .size(TOKENS.font_tiny)
                                        .color(pal.fg_muted),
                                );
                                let short_url = url.strip_prefix("https://").unwrap_or(url);
                                if ui
                                    .add(
                                        egui::Label::new(
                                            RichText::new(short_url)
                                                .monospace()
                                                .size(TOKENS.font_tiny)
                                                .color(pal.accent_yaru)
                                                .underline(),
                                        )
                                        .sense(Sense::CLICK)
                                        .truncate(),
                                    )
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .on_hover_text(format!("Open {url}"))
                                    .clicked()
                                {
                                    ctx.open_url(OpenUrl::new_tab(url));
                                }
                                ui.add_space(2.0);
                            }
                        },
                    );
                });
            });
    }
}

fn render_about_kv_row(
    ui: &mut Ui,
    pal: &crate::theme::GnomeYaruPalette,
    icon: &str,
    label: &str,
    value: &str,
    open_tip: Option<&str>,
    actions: Option<(&mut bool, &mut bool)>,
) {
    let reserve_w = if actions.is_some() { 66.0 } else { 4.0 };
    ui.horizontal(|ui| {
        let left_w = (ui.available_width() - reserve_w).max(120.0);
        ui.allocate_ui_with_layout(
            Vec2::new(left_w, 34.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                ui.label(
                    RichText::new(icon)
                        .size(TOKENS.font_section)
                        .color(pal.fg_muted),
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(64.0, 32.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(label)
                                    .size(TOKENS.font_sub)
                                    .color(pal.fg_muted),
                            )
                            .truncate(),
                        );
                    },
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(value)
                            .size(TOKENS.font_sub)
                            .color(pal.fg_primary)
                            .strong(),
                    )
                    .truncate(),
                );
            },
        );
        if let Some((open_clicked, copy_clicked)) = actions {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if outline_icon_button(ui, pal, ph::COPY, 28.0, false, false)
                    .on_hover_text("Copy to clipboard")
                    .clicked()
                {
                    *copy_clicked = true;
                }
                if outline_icon_button(ui, pal, ph::ARROW_SQUARE_OUT, 28.0, false, false)
                    .on_hover_text(open_tip.unwrap_or("Open"))
                    .clicked()
                {
                    *open_clicked = true;
                }
            });
        }
    });
}

fn render_editor_group_header(
    ui: &mut Ui,
    pal: &crate::theme::GnomeYaruPalette,
    title: &str,
    first: bool,
) {
    if !first {
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(2.0);
    }
    ui.label(
        RichText::new(title)
            .size(TOKENS.font_tiny)
            .color(pal.fg_muted)
            .strong(),
    );
}

fn gain_db_to_pct(db: f32) -> i32 {
    if !db.is_finite() {
        return 100;
    }
    if db <= -20.0 {
        0
    } else if db < 0.0 {
        (100.0 + db / 0.20).round().clamp(1.0, 100.0) as i32
    } else {
        (100.0 + db / 0.12).round().clamp(100.0, 200.0) as i32
    }
}

fn gain_pct_to_db(pct: i32) -> f32 {
    let p = pct.clamp(0, 200);
    if p == 0 {
        -60.0
    } else if p <= 100 {
        ((p - 100) as f32) * 0.20
    } else {
        ((p - 100) as f32) * 0.12
    }
}

/// Full-width gain slider (`0%..=200%`, `100%` = `0 dB` unity) with a `100%` center detent tick mark
/// and magnetic snap around `100%` (plus double-click reset to `100%`).
pub(super) fn render_percentage_gain_slider(
    ui: &mut Ui,
    pal: &crate::theme::GnomeYaruPalette,
    id_salt: &str,
    label: &str,
    gain_db: &mut f32,
    auto_controlled: bool,
) -> bool {
    use egui::emath::GuiRounding as _;

    let row_h = 26.0;
    let total_w = ui.available_width();
    let label_w = 92.0_f32.min((total_w * 0.34).max(68.0));
    let pct_w = 42.0_f32;
    let gap = 8.0_f32;
    let slider_w = (total_w - label_w - pct_w - gap * 2.0).max(80.0);

    let mut pct = gain_db_to_pct(*gain_db);
    let prev_pct = pct;

    ui.push_id(id_salt, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let (lbl_rect, _) = ui.allocate_exact_size(Vec2::new(label_w, row_h), Sense::hover());
            ui.painter().text(
                Pos2::new(lbl_rect.left(), lbl_rect.center().y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(TOKENS.font_sub),
                pal.fg_muted,
            );

            let sense = if auto_controlled {
                Sense::hover()
            } else {
                Sense::click_and_drag()
            };
            let (raw_track_rect, resp) = ui.allocate_exact_size(Vec2::new(slider_w, row_h), sense);
            let resp = if auto_controlled {
                resp.on_hover_text(
                    "Controlled automatically while Auto Mic Gain is active (set Auto Mic Gain to Off for manual trim)",
                )
            } else {
                resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            };
            let ppp = ui.painter().pixels_per_point();
            let track_rect = raw_track_rect.round_to_pixels(ppp);

            let handle_r = 9.0_f32;
            let rail_left = track_rect.left() + handle_r;
            let rail_right = (track_rect.right() - handle_r).max(rail_left + 20.0);
            let rail_w = rail_right - rail_left;
            let cy = track_rect.center().y;

            if !auto_controlled {
                if resp.double_clicked() {
                    pct = 100;
                } else if resp.dragged() || resp.clicked() {
                    if let Some(ptr) = resp.interact_pointer_pos() {
                        let raw_pct = (((ptr.x - rail_left) / rail_w).clamp(0.0, 1.0)) * 200.0;
                        // Magnetic sticky snap zone (`±5%`) around 100% unity gain
                        pct = if (raw_pct - 100.0).abs() <= 5.0 {
                            100
                        } else {
                            raw_pct.round().clamp(0.0, 200.0) as i32
                        };
                    }
                }
            }

            let painter = ui.painter();
            let mid_x = (rail_left + rail_w * 0.5).round_to_pixels(ppp);

            // 1. Center 100% detent tick mark (painted behind rail & knob so tips peek cleanly above/below)
            let tick_col = if auto_controlled {
                pal.fg_disabled()
            } else if pct == 100 {
                pal.accent_yaru.gamma_multiply(0.85)
            } else {
                pal.fg_subtle()
            };
            painter.line_segment(
                [Pos2::new(mid_x, cy - 11.5), Pos2::new(mid_x, cy + 11.5)],
                Stroke::new(1.5_f32, tick_col),
            );

            // 2. Horizontal rounded slider rail
            let rail_rect = egui::Rect::from_min_max(
                Pos2::new(rail_left - 3.0, cy - 3.0),
                Pos2::new(rail_right + 3.0, cy + 3.0),
            );
            painter.rect_filled(rail_rect, CornerRadius::same(TOKENS.radius_xs), pal.bg_subtle);

            // 3. Circular handle
            let shown_pct = if auto_controlled { 100 } else { pct };
            let knob_x = rail_left + ((shown_pct as f32) / 200.0) * rail_w;
            let knob_center = Pos2::new(knob_x, cy);
            let is_down = !auto_controlled && resp.is_pointer_button_down_on();
            let is_hovered = !auto_controlled && resp.hovered();
            let knob_fill = if is_down {
                tint_surface(
                    pal.bg_card,
                    pal.accent_yaru,
                    if pal.is_dark { 0.24 } else { 0.12 },
                )
            } else if is_hovered {
                pal.bg_card
            } else {
                pal.bg_subtle
            };
            let knob_stroke = if auto_controlled {
                Stroke::new(1.0_f32, pal.border)
            } else if is_down || is_hovered {
                Stroke::new(1.5_f32, pal.accent_yaru)
            } else {
                Stroke::new(1.0_f32, lerp_color(pal.border, pal.fg_primary, 0.65))
            };
            painter.circle(knob_center, handle_r, knob_fill, knob_stroke);

            let (pct_rect, _) = ui.allocate_exact_size(Vec2::new(pct_w, row_h), Sense::hover());
            let (right_text, pct_col) = if auto_controlled {
                ("Auto".to_string(), pal.accent_yaru)
            } else if pct == 100 {
                (format!("{pct}%"), pal.fg_primary)
            } else {
                (
                    format!("{pct}%"),
                    lerp_color(pal.fg_primary, pal.accent_yaru, 0.35),
                )
            };
            ui.painter().text(
                Pos2::new(pct_rect.right(), pct_rect.center().y),
                Align2::RIGHT_CENTER,
                right_text,
                FontId::proportional(TOKENS.font_sub),
                pct_col,
            );
        });
    });

    if pct != prev_pct {
        *gain_db = gain_pct_to_db(pct);
        true
    } else {
        false
    }
}

fn resolve_selected_device_label(active_id: Option<&str>, available: &[AudioDeviceItem]) -> String {
    let Some(saved) = active_id else {
        return "System Default (PipeWire)".to_string();
    };
    if let Some(found) = available.iter().find(|d| d.id == saved || d.label == saved) {
        return short_device_label(&found.label);
    }
    short_device_label(saved)
}

fn render_linked_codec_dropdowns(
    ui: &mut Ui,
    pal: &crate::theme::GnomeYaruPalette,
    codecs: &mut Vec<CodecChoice>,
) {
    if codecs.is_empty() {
        codecs.push(CodecChoice::Opus);
    }

    for slot in 0..4usize {
        let slot_reachable = slot == 0 || codecs.len() >= slot;
        let current: Option<CodecChoice> = codecs.get(slot).copied();
        let selected_text = match current {
            Some(c) => c.label().to_string(),
            None => "— None —".to_string(),
        };
        let available: Vec<CodecChoice> = CodecChoice::ALL
            .iter()
            .copied()
            .filter(|cand| !codecs.iter().take(slot).any(|prev| prev == cand))
            .collect();

        let mut next_choice: Option<Option<CodecChoice>> = None;
        labeled_control_row(
            ui,
            pal,
            &format!("Codec {}", slot + 1),
            slot_reachable,
            |ui, ctrl_w| {
                egui::ComboBox::from_id_salt(("codec_priority_slot", slot))
                    .width(ctrl_w)
                    .selected_text(selected_text)
                    .show_ui(ui, |ui| {
                        if slot > 0 && ui.selectable_label(current.is_none(), "— None —").clicked()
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
            },
        );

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
}

fn toggle_help_topic(
    slot: &mut Option<(AudioHelpTopic, Rect)>,
    topic: AudioHelpTopic,
    btn_rect: Rect,
) {
    if slot.is_some_and(|(cur, _)| cur == topic) {
        *slot = None;
    } else {
        *slot = Some((topic, btn_rect));
    }
}

fn render_inline_help_button(
    ui: &mut Ui,
    pal: &crate::theme::GnomeYaruPalette,
    active: bool,
    id_salt: &str,
) -> Option<Rect> {
    ui.push_id(("help_btn", id_salt), |ui| {
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::CLICK);
        let resp = resp
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Click for explanation & preset guide");
        let hovered = resp.hovered();
        if active || hovered {
            let fill = if active {
                pal.tinted_bg(pal.accent_yaru)
            } else {
                pal.bg_subtle
            };
            ui.painter().circle_filled(rect.center(), 8.5, fill);
        }
        let col = if active || hovered {
            pal.accent_yaru
        } else {
            pal.fg_muted
        };
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            ph::QUESTION,
            FontId::proportional(TOKENS.font_label),
            col,
        );
        resp.clicked().then_some(rect)
    })
    .inner
}

fn inline_pill_selector_with_help<T: Copy + PartialEq>(
    ui: &mut Ui,
    pal: &crate::theme::GnomeYaruPalette,
    id_salt: &str,
    label: &str,
    help_active: bool,
    items: &[(T, &str)],
    current: &mut T,
) -> (bool, Option<Rect>) {
    let row_h = COMPACT_INPUT_HEIGHT;
    let total_w = ui.available_width();
    let (_, row_rect) = ui.allocate_space(Vec2::new(total_w, row_h));
    let label_w = 112.0_f32.min((total_w * 0.38).max(68.0));

    let label_rect = Rect::from_min_size(row_rect.min, Vec2::new(label_w, row_h));
    let mut lbl_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(label_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    lbl_ui.spacing_mut().item_spacing.x = 3.0;
    lbl_ui.add(
        egui::Label::new(
            RichText::new(label)
                .size(TOKENS.font_label)
                .color(pal.fg_muted),
        )
        .truncate(),
    );
    let help_clicked = render_inline_help_button(&mut lbl_ui, pal, help_active, id_salt);

    let ctrl_left = row_rect.left() + label_w + 8.0;
    let track_rect = Rect::from_min_max(Pos2::new(ctrl_left, row_rect.top()), row_rect.max);
    let changed = paint_segmented_track(
        ui,
        pal,
        id_salt,
        track_rect,
        TOKENS.radius_md,
        TOKENS.radius_sm,
        TOKENS.font_label,
        items,
        current,
    );
    (changed, help_clicked)
}

fn labeled_control_row_with_help<R>(
    ui: &mut Ui,
    pal: &crate::theme::GnomeYaruPalette,
    label: &str,
    help_active: bool,
    enabled: bool,
    add_control: impl FnOnce(&mut Ui, f32) -> R,
) -> (R, Option<Rect>) {
    let row_h = COMPACT_INPUT_HEIGHT;
    let total_w = ui.available_width();
    let label_w = 112.0_f32.min((total_w * 0.38).max(68.0));
    let ctrl_w = (total_w - label_w - 8.0).max(68.0);
    let lbl_col = if enabled {
        pal.fg_muted
    } else {
        pal.fg_disabled()
    };

    let mut help_clicked = None;
    let out = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (lbl_rect, _) = ui.allocate_exact_size(Vec2::new(label_w, row_h), Sense::hover());
            let mut lbl_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(lbl_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            lbl_ui.spacing_mut().item_spacing.x = 3.0;
            lbl_ui.add(
                egui::Label::new(RichText::new(label).size(TOKENS.font_label).color(lbl_col))
                    .truncate(),
            );
            help_clicked = render_inline_help_button(&mut lbl_ui, pal, help_active, label);

            ui.spacing_mut().interact_size.y = row_h;
            ui.add_enabled_ui(enabled, |ui| add_control(ui, ctrl_w))
                .inner
        })
        .inner;
    (out, help_clicked)
}

fn short_device_label(raw: &str) -> String {
    let line = raw.lines().next().unwrap_or(raw).trim();
    truncate_with_dots(line, 44)
}
