//! MODULE_CONTRACT: Draggable frameless HeaderBar (`render_header_bar`) and floating account switcher dropdown overlay (`render_account_dropdown_overlay`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; uses standardized `status_dropdown_pill`, `dropdown_account_row`, and `circle_icon_button` components; single-profile rows are non-clickable.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{truncate_with_dots, AccountRegistrationStatus, AppStateSnapshot, UiCommand};
use egui::{
    Align, Color32, Context, CornerRadius, CursorIcon, FontId, Id, Layout, Pos2, Rect, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::buttons::control_radius;
use crate::components::{
    anchored_popover, circle_icon_button, dropdown_account_row, outline_icon_button,
    outline_pill_button, paint_close_x, paint_hash_icon, paint_minimize_dash, solid_button_sized,
    status_dropdown_pill, tint_surface,
};
use crate::theme::TOKENS;
use crate::ui::{ActivePopover, BmphoneApp, PrimaryTab, SettingsSection};

impl BmphoneApp {
    pub(super) fn render_header_bar(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        snap: &AppStateSnapshot,
    ) {
        let pal = self.palette;
        ui.horizontal(|ui| {
            let enabled_accounts: Vec<_> =
                snap.accounts.iter().filter(|a| a.profile.enabled).collect();
            let (dot_color, pill_text) = if snap.preferences.do_not_disturb {
                let dnd_col = if snap.online_account_count > 0 {
                    pal.blue_peer
                } else if enabled_accounts.iter().any(|a| {
                    matches!(
                        a.status,
                        AccountRegistrationStatus::Registering
                            | AccountRegistrationStatus::Unregistering
                    )
                }) {
                    pal.amber_warn
                } else if enabled_accounts
                    .iter()
                    .any(|a| matches!(a.status, AccountRegistrationStatus::Failed { .. }))
                {
                    pal.red_danger
                } else {
                    pal.fg_muted
                };
                (dnd_col, "Do Not Disturb".to_string())
            } else if snap.accounts.is_empty() {
                (pal.fg_muted, "Add SIP Account".to_string())
            } else if enabled_accounts.is_empty() {
                (pal.fg_muted, "No Active Line".to_string())
            } else {
                let default_acc = snap
                    .default_outbound_account
                    .as_ref()
                    .and_then(|id| {
                        enabled_accounts
                            .iter()
                            .copied()
                            .find(|a| &a.profile.id == id)
                    })
                    .or_else(|| enabled_accounts.first().copied());

                if let Some(acc) = default_acc {
                    let c = account_dot_color(&pal, &acc.status, acc.profile.do_not_disturb);
                    let short_lbl = truncate_with_dots(&acc.profile.label, 18);
                    let txt = if acc.profile.do_not_disturb {
                        format!("{short_lbl} · DND")
                    } else {
                        format!("{short_lbl} · {} online", snap.online_account_count)
                    };
                    (c, txt)
                } else {
                    (pal.fg_muted, "No Active Line".to_string())
                }
            };

            let show_return_call = !snap.active_calls.is_empty() && self.dismiss_call_overlay;
            let show_voicemail_pill = snap.total_unread_voicemails > 0;
            let mut right_reserve = if show_return_call { 206.0 } else { 120.0 };
            if show_voicemail_pill {
                right_reserve += 58.0;
            }
            let max_pill_w = (ui.available_width() - right_reserve - 20.0).clamp(112.0, 224.0);
            let is_open = matches!(self.active_popover, Some(ActivePopover::HeaderAccounts(_)));
            let (raw_rect, pill_resp) = status_dropdown_pill(
                ui,
                ctx,
                &pal,
                "header-account-pill",
                dot_color,
                pill_text,
                is_open,
                max_pill_w,
            );
            if is_open {
                self.active_popover = Some(ActivePopover::HeaderAccounts(raw_rect));
            }
            if pill_resp.clicked() {
                self.active_popover = if is_open {
                    None
                } else {
                    Some(ActivePopover::HeaderAccounts(raw_rect))
                };
            }

            let drag_w = (ui.available_width() - right_reserve).max(8.0);
            let (_, drag_resp) = ui.allocate_exact_size(
                Vec2::new(drag_w, TOKENS.header_btn_size),
                Sense::click_and_drag(),
            );
            let in_top_resize_strip = ctx
                .input(|i| i.pointer.hover_pos())
                .is_some_and(|p| p.y <= ctx.screen_rect().top() + 6.0);
            if !in_top_resize_strip
                && ((drag_resp.hovered() && ctx.input(|i| i.pointer.primary_pressed()))
                    || drag_resp.drag_started())
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                if circle_icon_button(ui, &pal, TOKENS.header_btn_size, false, |p, c, col| {
                    paint_close_x(p, c, 13.5, col);
                })
                .on_hover_text(if snap.preferences.close_to_tray {
                    "Hide to background"
                } else {
                    "Quit bmphone"
                })
                .clicked()
                {
                    self.handle_close_action(ctx, snap);
                }

                if circle_icon_button(ui, &pal, TOKENS.header_btn_size, false, |p, c, col| {
                    paint_minimize_dash(p, c, 14.0, col);
                })
                .on_hover_text("Minimize")
                .clicked()
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }

                let pad_active = self.tab == PrimaryTab::Dialpad
                    && (snap.active_calls.is_empty() || self.dismiss_call_overlay);
                if circle_icon_button(ui, &pal, TOKENS.header_btn_size, pad_active, |p, c, col| {
                    paint_hash_icon(p, c, 14.5, col);
                })
                .on_hover_text("Dialpad")
                .clicked()
                {
                    self.dismiss_call_overlay = true;
                    if snap.last_call_outcome.is_some() {
                        self.dispatch(UiCommand::DismissLastCallOutcome);
                    }
                    self.tab = if self.tab == PrimaryTab::Dialpad {
                        PrimaryTab::Contacts
                    } else {
                        PrimaryTab::Dialpad
                    };
                }

                if show_voicemail_pill {
                    let vm_accent = if snap.has_urgent_voicemail {
                        pal.red_danger
                    } else {
                        pal.amber_warn
                    };
                    let (vm_bg, vm_border) = pal.tinted_pair(vm_accent);
                    let vm_label = format!("{} {}", ph::VOICEMAIL, snap.total_unread_voicemails);
                    let galley = ui.fonts(|f| {
                        f.layout_no_wrap(vm_label, FontId::proportional(TOKENS.font_sub), vm_accent)
                    });
                    let pill_w = (galley.size().x + 18.0).clamp(44.0, 74.0);
                    let (vm_rect, vm_resp) = ui.allocate_exact_size(
                        Vec2::new(pill_w, TOKENS.header_btn_size),
                        Sense::click(),
                    );
                    let vm_resp = vm_resp.on_hover_cursor(CursorIcon::PointingHand);
                    let fill = if vm_resp.hovered() {
                        tint_surface(vm_bg, vm_accent, 0.14)
                    } else {
                        vm_bg
                    };
                    ui.painter().rect(
                        vm_rect,
                        CornerRadius::same(control_radius(TOKENS.header_btn_size)),
                        fill,
                        Stroke::new(1.0_f32, vm_border),
                        StrokeKind::Inside,
                    );
                    let text_pos = Pos2::new(
                        vm_rect.center().x - galley.size().x * 0.5,
                        vm_rect.center().y - galley.size().y * 0.5,
                    );
                    ui.painter().galley(text_pos, galley, vm_accent);
                    let vm_tip = format!(
                        "{} unread voicemail{} — click to listen",
                        snap.total_unread_voicemails,
                        if snap.total_unread_voicemails == 1 {
                            ""
                        } else {
                            "s"
                        }
                    );
                    if vm_resp.on_hover_text(vm_tip).clicked() {
                        let unread_accounts: Vec<_> = snap
                            .accounts
                            .iter()
                            .filter(|a| a.profile.enabled && a.voicemail.unread_count() > 0)
                            .map(|a| a.profile.id.clone())
                            .collect();
                        if unread_accounts.len() == 1 {
                            self.dismiss_call_overlay = false;
                            self.dispatch(UiCommand::DialVoicemail {
                                account_id: Some(unread_accounts[0].clone()),
                            });
                        } else {
                            self.active_popover = Some(ActivePopover::HeaderAccounts(raw_rect));
                        }
                    }
                }

                if show_return_call
                    && solid_button_sized(
                        ui,
                        &format!("{} Call ({})", ph::PHONE_CALL, snap.active_calls.len()),
                        pal.green_online,
                        Vec2::new(82.0, TOKENS.row_btn_height),
                    )
                    .clicked()
                {
                    self.dismiss_call_overlay = false;
                }
            });
        });
    }

    pub(super) fn render_account_dropdown_overlay(
        &mut self,
        ctx: &Context,
        snap: &AppStateSnapshot,
        pill_rect: Rect,
    ) {
        let pal = self.palette;
        let anchor = Pos2::new(pill_rect.left().max(12.0), pill_rect.bottom() + 6.0);
        let drop_w = (ctx.screen_rect().width() - 28.0).clamp(276.0, 360.0);

        let ((), should_close) = anchored_popover(
            ctx,
            &pal,
            Id::new("account-switcher-dropdown"),
            anchor,
            drop_w,
            12,
            pill_rect,
            0.0,
            |ui| {
                ScrollArea::vertical()
                    .id_salt("account-dropdown-list")
                    .max_height(240.0)
                    .show(ui, |ui| {
                        let enabled_accounts: Vec<_> =
                            snap.accounts.iter().filter(|a| a.profile.enabled).collect();
                        if snap.accounts.is_empty() {
                            ui.label(
                                RichText::new("No SIP accounts configured yet.")
                                    .size(TOKENS.font_sub)
                                    .color(pal.fg_muted),
                            );
                        } else if enabled_accounts.is_empty() {
                            ui.label(
                                RichText::new("No enabled SIP accounts.")
                                    .size(TOKENS.font_sub)
                                    .color(pal.fg_muted),
                            );
                        }
                        let active_id = snap
                            .default_outbound_account
                            .as_ref()
                            .filter(|id| enabled_accounts.iter().any(|a| &a.profile.id == *id))
                            .or_else(|| enabled_accounts.first().map(|a| &a.profile.id));
                        let multi_accounts = enabled_accounts.len() > 1;
                        for acc in enabled_accounts {
                            let dnd_on =
                                acc.profile.do_not_disturb || snap.preferences.do_not_disturb;
                            let status_color = account_dot_color(&pal, &acc.status, dnd_on);
                            let is_active = active_id == Some(&acc.profile.id);
                            let can_switch = multi_accounts && !is_active;
                            let state_str = if dnd_on {
                                "DND"
                            } else {
                                acc.status.short_label()
                            };
                            let detail = format!(
                                "({}) · {state_str}",
                                truncate_with_dots(&acc.profile.username, 16)
                            );
                            let has_unread = acc.voicemail.unread_count() > 0;
                            let show_vm_btn =
                                has_unread || acc.voicemail.effective_target.is_some();
                            let right_btns_w = if show_vm_btn { 101.0 } else { 68.0 };
                            let mut select_clicked = false;
                            let mut toggle_dnd = false;
                            let mut reconnect_clicked = false;
                            let mut call_vm_clicked = false;

                            ui.horizontal(|ui| {
                                let label_w = (ui.available_width() - right_btns_w).max(86.0);
                                let resp = dropdown_account_row(
                                    ui,
                                    ctx,
                                    &pal,
                                    label_w,
                                    status_color,
                                    &acc.profile.label,
                                    &detail,
                                    is_active,
                                    can_switch,
                                );
                                if can_switch && resp.clicked() {
                                    select_clicked = true;
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    if outline_icon_button(
                                        ui,
                                        &pal,
                                        ph::ARROWS_CLOCKWISE,
                                        28.0,
                                        false,
                                        false,
                                    )
                                    .on_hover_text("Reconnect this SIP line")
                                    .clicked()
                                    {
                                        reconnect_clicked = true;
                                    }
                                    if outline_icon_button(
                                        ui,
                                        &pal,
                                        ph::BELL_SLASH,
                                        28.0,
                                        dnd_on,
                                        dnd_on,
                                    )
                                    .on_hover_text("Do Not Disturb for this line")
                                    .clicked()
                                    {
                                        toggle_dnd = true;
                                    }
                                    if show_vm_btn {
                                        let target_hint = acc
                                            .voicemail
                                            .effective_target
                                            .as_deref()
                                            .map(|t| acc.profile.compact_voicemail_target_label(t));
                                        let vm_tip = if has_unread {
                                            match target_hint {
                                                Some(ref tgt) => format!(
                                                    "Voicemail: {} new, {} saved ({tgt}) — click to call",
                                                    acc.voicemail.unread_count(),
                                                    acc.voicemail.old_messages
                                                ),
                                                None => format!(
                                                    "Voicemail: {} new, {} saved — set number in Settings",
                                                    acc.voicemail.unread_count(),
                                                    acc.voicemail.old_messages
                                                ),
                                            }
                                        } else {
                                            match target_hint {
                                                Some(ref tgt) => format!("Call Voicemail ({tgt})"),
                                                None => "Call Voicemail".to_string(),
                                            }
                                        };
                                        if outline_icon_button(
                                            ui,
                                            &pal,
                                            ph::VOICEMAIL,
                                            28.0,
                                            has_unread,
                                            false,
                                        )
                                        .on_hover_text(vm_tip)
                                        .clicked()
                                        {
                                            call_vm_clicked = true;
                                        }
                                    }
                                });
                            });

                            if select_clicked {
                                self.dispatch(UiCommand::SetDefaultOutboundAccount {
                                    account_id: Some(acc.profile.id.clone()),
                                });
                                self.active_popover = None;
                            } else if call_vm_clicked {
                                self.active_popover = None;
                                self.dismiss_call_overlay = false;
                                self.dispatch(UiCommand::DialVoicemail {
                                    account_id: Some(acc.profile.id.clone()),
                                });
                            } else if toggle_dnd {
                                self.dispatch(UiCommand::SetAccountDnd {
                                    account_id: acc.profile.id.clone(),
                                    enabled: !dnd_on,
                                });
                            } else if reconnect_clicked {
                                self.dispatch(UiCommand::ReconnectAccount {
                                    account_id: acc.profile.id.clone(),
                                });
                            }
                        }
                    });

                ui.separator();
                if outline_pill_button(
                    ui,
                    &pal,
                    &format!("{}  Manage", ph::SLIDERS_HORIZONTAL),
                    false,
                    TOKENS.row_btn_height,
                )
                .clicked()
                {
                    self.active_popover = None;
                    self.dismiss_call_overlay = true;
                    if snap.last_call_outcome.is_some() {
                        self.dispatch(UiCommand::DismissLastCallOutcome);
                    }
                    self.tab = PrimaryTab::Settings;
                    self.settings_section = SettingsSection::Accounts;
                }
            },
        );

        if should_close {
            self.active_popover = None;
        }
    }
}

fn account_dot_color(
    pal: &crate::theme::GnomeYaruPalette,
    status: &AccountRegistrationStatus,
    dnd: bool,
) -> Color32 {
    match status {
        AccountRegistrationStatus::Registered { .. } => {
            if dnd {
                pal.blue_peer
            } else {
                pal.green_online
            }
        }
        AccountRegistrationStatus::Registering | AccountRegistrationStatus::Unregistering => {
            pal.amber_warn
        }
        AccountRegistrationStatus::Failed { .. } => pal.red_danger,
        AccountRegistrationStatus::Disabled => pal.fg_muted,
    }
}
