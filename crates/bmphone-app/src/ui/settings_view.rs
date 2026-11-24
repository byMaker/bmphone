//! MODULE_CONTRACT: Settings views (`Accounts`, `General`, `Logs`) and SIP account profile editor (`render_account_editor_fields`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; uses standardized `section_header`, `list_row`, `card_frame`, `outline_button_sized`, and `outline_icon_button` components; enforces `MAX_SIP_ACCOUNTS = 10` and per-field character limits; zero background visualizer rendering in Settings.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    find_ringtone_preset, is_system_default_alias, truncate_with_dots, AccountId, AccountProfile,
    AppStateSnapshot, AudioDeviceItem, CodecChoice, DtmfMode, LogLevel, MicTestPhase,
    RedactedSecret, SipTransportKind, SrtpPolicy, UiCommand, MAX_ACCOUNT_LABEL_CHARS,
    MAX_DISPLAY_NAME_CHARS, MAX_HOST_DOMAIN_CHARS, MAX_SIP_ACCOUNTS, MAX_SIP_PASSWORD_CHARS,
    MAX_SIP_USERNAME_CHARS, MAX_UI_SCALE, MIN_UI_SCALE, RINGTONE_PRESETS, UI_SCALE_STEPS_PCT,
};
use egui::{
    Align, Align2, Context, CornerRadius, FontId, Frame, Layout, Margin, Pos2, Rect, RichText,
    ScrollArea, Sense, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::{
    animated_collapsible, card_frame, compact_input_with, inline_pill_selector,
    labeled_control_row, labeled_input_row, list_row_3line, outline_button_sized,
    outline_icon_button, outline_icon_button_enabled, outline_pill_button, outline_pill_sized,
    section_header, segmented_tabs, solid_button, solid_button_sized_enabled, ToastKind,
    COMPACT_INPUT_HEIGHT, FORM_LABEL_WIDTH,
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
                (SettingsSection::General, "General"),
                (SettingsSection::Logs, "Logs"),
            ],
            &mut self.settings_section,
        );
        ui.add_space(TOKENS.section_gap);

        if self.settings_section != self.last_settings_section {
            if self.last_settings_section == SettingsSection::General && snap.tone_playing {
                self.dispatch(UiCommand::StopAudioPreview);
            }
            self.last_settings_section = self.settings_section;
            self.settings_fade_start = Some(ctx.input(|i| i.time));
        }
        let sec_alpha = compute_section_fade(ctx, &mut self.settings_fade_start);
        ui.scope(|ui| {
            ui.set_opacity(sec_alpha);
            match self.settings_section {
                SettingsSection::Accounts => self.render_settings_accounts(ui, snap),
                SettingsSection::General => self.render_settings_general(ui, snap),
                SettingsSection::Logs => self.render_settings_logs(ui, ctx, snap),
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
        labeled_input_row(
            ui,
            &pal,
            "acc_password",
            "Password",
            &mut self.account_draft.password,
            "OS Keyring",
            true,
            true,
            false,
            MAX_SIP_PASSWORD_CHARS,
        );

        render_editor_group_header(ui, &pal, "Server & Security", false);
        labeled_input_row(
            ui,
            &pal,
            "acc_domain",
            "SIP Domain",
            &mut self.account_draft.domain,
            "e.g. pbx.company.com",
            false,
            false,
            true,
            MAX_HOST_DOMAIN_CHARS,
        );

        {
            let total_w = ui.available_width();
            let (_, row_rect) = ui.allocate_space(Vec2::new(total_w, COMPACT_INPUT_HEIGHT));
            let label_w = FORM_LABEL_WIDTH.min((total_w * 0.38).max(68.0));
            let mut lbl_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(Rect::from_min_size(
                        row_rect.min,
                        Vec2::new(label_w, COMPACT_INPUT_HEIGHT),
                    ))
                    .layout(Layout::left_to_right(Align::Center)),
            );
            lbl_ui.add(
                egui::Label::new(RichText::new("Registrar").size(13.5).color(pal.fg_muted))
                    .truncate(),
            );

            let ctrl_rect = Rect::from_min_max(
                Pos2::new(row_rect.left() + label_w + 8.0, row_rect.top()),
                row_rect.max,
            );
            let mut ctrl_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(ctrl_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            ctrl_ui.spacing_mut().item_spacing.x = 8.0;
            let port_w = 72.0;
            let host_w = (ctrl_rect.width() - port_w - 8.0).max(76.0);
            compact_input_with(
                &mut ctrl_ui,
                &pal,
                "acc_reg_host",
                &mut self.account_draft.registrar_host,
                "Host (or domain)",
                false,
                true,
                MAX_HOST_DOMAIN_CHARS,
                host_w,
            );
            compact_input_with(
                &mut ctrl_ui,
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
        }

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
            if self.account_draft.transport == SipTransportKind::Tls
                && !self.account_draft.tls_accept_invalid_certs
                && self
                    .account_draft
                    .tls_ca_cert_pem
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
            {
                // Lab PBXs use self-signed certificates; enable automatically on TLS selection
                // when no custom CA certificate is configured.
                self.account_draft.tls_accept_invalid_certs = true;
            }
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

    fn render_settings_general(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let mut prefs = snap.preferences.clone();
        let mut changed = false;

        ScrollArea::vertical()
            .id_salt("settings-general-scroll")
            .show(ui, |ui| {
                card_frame(&pal).show(ui, |ui| {
                    let mut refresh = false;
                    section_header(
                        ui,
                        &pal,
                        "Audio Devices & Self-Test",
                        TOKENS.font_body,
                        28.0,
                        |ui| {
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
                        },
                    );
                    if refresh {
                        self.dispatch(UiCommand::RefreshAudioDevices);
                    }

                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Microphone")
                            .size(TOKENS.font_sub)
                            .color(pal.fg_muted),
                    );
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

                    changed |= render_percentage_gain_slider(
                        ui,
                        &pal,
                        "mic_gain_pct_slider",
                        "Mic Gain",
                        &mut prefs.audio.mic_gain_db,
                    );

                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Speakers / Output")
                            .size(TOKENS.font_sub)
                            .color(pal.fg_muted),
                    );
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
                    );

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
                    section_header(
                        ui,
                        &pal,
                        "Ringtone & Call Audio",
                        TOKENS.font_body,
                        22.0,
                        |_ui| {},
                    );

                    let active_preset = find_ringtone_preset(&prefs.audio.ringtone_id);
                    let mut preview_clicked = false;
                    let mut newly_selected_ringtone: Option<String> = None;
                    labeled_control_row(ui, &pal, "Ringtone", true, |ui, ctrl_w| {
                        let gap = 8.0_f32;
                        ui.spacing_mut().item_spacing.x = gap;
                        let play_btn_sz = COMPACT_INPUT_HEIGHT;
                        let combo_w = (ctrl_w - play_btn_sz - gap).max(96.0);
                        egui::ComboBox::from_id_salt("ringtone_preset_combo")
                            .width(combo_w)
                            .selected_text(truncate_with_dots(active_preset.label, 24))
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
                                        newly_selected_ringtone = Some(preset.id.to_string());
                                        changed = true;
                                    }
                                }
                            });
                        let icon = if snap.tone_playing {
                            ph::STOP
                        } else {
                            ph::PLAY
                        };
                        let tip = if snap.tone_playing {
                            "Stop preview"
                        } else {
                            "Preview ringtone"
                        };
                        if outline_icon_button(ui, &pal, icon, play_btn_sz, snap.tone_playing, false)
                            .on_hover_text(tip)
                            .clicked()
                        {
                            preview_clicked = true;
                        }
                    });
                    if preview_clicked {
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

                    let selected_aec_text = if !prefs.audio.aec3_enabled {
                        "Off (Clean Audio)"
                    } else {
                        prefs.audio.aec_backend.label()
                    };
                    labeled_control_row(ui, &pal, "Echo Cancel", true, |ui, ctrl_w| {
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
                    });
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
            246.0
        } else {
            206.0
        };
        let log_scroll_h = (ui.available_height() - log_bottom_reserve - 28.0).max(120.0);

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

        ui.add_space(TOKENS.section_gap);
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
                        "{}  Stop & Save 4-WAV Stack ({secs}.{tenths}s)",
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
                &format!("{}  Start New 4-WAV AEC Dump", ph::RECORD),
                false,
                34.0,
            )
            .clicked()
            {
                self.dispatch(UiCommand::StartAecDump);
            }

            let status_note = if let Some(ref folder) = snap.aec_dump.last_saved_folder {
                format!(
                    "Saved {} · {}/{folder}",
                    snap.aec_dump.saved_count, snap.aec_dump.base_dir_display
                )
            } else {
                format!(
                    "Output: {}/<date>_dump-NNN/ (4 WAV + meta.json)",
                    snap.aec_dump.base_dir_display
                )
            };
            ui.add(
                egui::Label::new(
                    RichText::new(status_note)
                        .monospace()
                        .size(11.0)
                        .color(pal.fg_muted),
                )
                .truncate(),
            );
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

/// Full-width gain slider (`0%..=200%`, `100%` = `0 dB` unity) without numeric input box.
fn render_percentage_gain_slider(
    ui: &mut Ui,
    pal: &crate::theme::GnomeYaruPalette,
    id_salt: &str,
    label: &str,
    gain_db: &mut f32,
) -> bool {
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

            ui.spacing_mut().slider_width = slider_w;
            ui.spacing_mut().interact_size.y = row_h;
            ui.add(egui::Slider::new(&mut pct, 0..=200).show_value(false));

            let (pct_rect, _) = ui.allocate_exact_size(Vec2::new(pct_w, row_h), Sense::hover());
            ui.painter().text(
                Pos2::new(pct_rect.right(), pct_rect.center().y),
                Align2::RIGHT_CENTER,
                format!("{pct}%"),
                FontId::proportional(TOKENS.font_sub),
                pal.fg_primary,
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

fn short_device_label(raw: &str) -> String {
    let line = raw.lines().next().unwrap_or(raw).trim();
    truncate_with_dots(line, 44)
}
