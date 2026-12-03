//! MODULE_CONTRACT: `Settings -> Accounts` list view (`render_settings_accounts`), inline SIP account profile editor (`render_account_editor_fields`), and linked 4-slot codec priority selectors.
//! INVARIANTS: `#![forbid(unsafe_code)]`; enforces `MAX_SIP_ACCOUNTS = 10`, single-row edit lock, per-transport port/SRTP preservation, and OS Keyring secret redaction.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    truncate_with_dots, AccountId, AccountProfile, AppStateSnapshot, CodecChoice, DtmfMode,
    RedactedSecret, SipTransportKind, SrtpPolicy, UiCommand, VoicemailMwiPolicy,
    MAX_ACCOUNT_LABEL_CHARS, MAX_DISPLAY_NAME_CHARS, MAX_HOST_DOMAIN_CHARS,
    MAX_PICKUP_PREFIX_CHARS, MAX_SIP_ACCOUNTS, MAX_SIP_PASSWORD_CHARS, MAX_SIP_TARGET_CHARS,
    MAX_SIP_USERNAME_CHARS,
};
use egui::{Frame, Margin, RichText, ScrollArea, Ui, Vec2};
use egui_phosphor::regular as ph;

use crate::components::{
    animated_collapsible, card_frame, compact_input_with, inline_pill_selector,
    labeled_control_row, labeled_input_row, labeled_password_row, list_row_3line,
    outline_icon_button_enabled, outline_pill_button, section_header, solid_button,
    solid_button_sized_enabled, ToastKind,
};
use crate::theme::{GnomeYaruPalette, TOKENS};
use crate::ui::{now_ms, AccountDraft, BmphoneApp, PendingConfirm};

use super::render_editor_group_header;

impl BmphoneApp {
    pub(super) fn render_settings_accounts(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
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
                            let vm_unread = acc.voicemail.unread_count();
                            let vm_tag = if vm_unread > 0 {
                                format!(" · {vm_unread} VM")
                            } else {
                                String::new()
                            };
                            let line2 = format!(
                                "{} · {status_tag}{vm_tag}",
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
                                self.active_popover = None;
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
                                        voicemail_mwi: acc.profile.voicemail_mwi,
                                        voicemail_target: acc
                                            .profile
                                            .voicemail_target
                                            .clone()
                                            .unwrap_or_default(),
                                        pickup_prefix: acc.profile.pickup_prefix.clone(),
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

        render_editor_group_header(ui, &pal, "Voicemail, MWI & BLF", false);
        labeled_input_row(
            ui,
            &pal,
            "acc_voicemail_target",
            "Voicemail",
            &mut self.account_draft.voicemail_target,
            "Auto from PBX or e.g. *97",
            false,
            false,
            true,
            MAX_SIP_TARGET_CHARS,
        );
        inline_pill_selector(
            ui,
            &pal,
            "acc_voicemail_mwi",
            "MWI",
            &[
                (VoicemailMwiPolicy::Auto, "Auto"),
                (VoicemailMwiPolicy::Subscribe, "Sub"),
                (VoicemailMwiPolicy::Unsolicited, "Push"),
                (VoicemailMwiPolicy::Disabled, "Off"),
            ],
            &mut self.account_draft.voicemail_mwi,
        );
        labeled_input_row(
            ui,
            &pal,
            "acc_pickup_prefix",
            "Pickup Prefix",
            &mut self.account_draft.pickup_prefix,
            "** (empty = SIP Replaces)",
            false,
            false,
            true,
            MAX_PICKUP_PREFIX_CHARS,
        );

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
                profile.voicemail_mwi = self.account_draft.voicemail_mwi;
                profile.voicemail_target = (!self.account_draft.voicemail_target.trim().is_empty())
                    .then(|| self.account_draft.voicemail_target.trim().to_string());
                profile.pickup_prefix = self.account_draft.pickup_prefix.trim().to_string();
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
}

fn render_linked_codec_dropdowns(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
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
