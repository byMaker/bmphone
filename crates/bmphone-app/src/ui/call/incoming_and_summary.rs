//! MODULE_CONTRACT: Centered incoming call card (`render_incoming_card`), post-call outcome summary screen (`render_post_call_activity`), and call timer formatters.
//! INVARIANTS: `#![forbid(unsafe_code)]`; post-call hold duration scales with terminal call classification (`compute_post_call_duration_secs`).
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    truncate_with_dots, ActiveCallLine, CallDirectionRecord, CallLinePhase, LastCallOutcome,
    TerminalCallState, UiCommand,
};
use egui::{Align, CornerRadius, Frame, Layout, Margin, RichText, Stroke, Ui, Vec2};
use egui_phosphor::regular as ph;

use crate::components::{card_frame, icon_badge, outline_pill_button, solid_button};
use crate::theme::TOKENS;
use crate::ui::{now_ms, BmphoneApp};

use super::popovers::{paint_security_chip, resolve_call_security_badges, security_chip_width};

impl BmphoneApp {
    pub(super) fn render_incoming_card(&mut self, ui: &mut Ui, call: &ActiveCallLine) {
        let pal = self.palette;
        let card_h_id = ui.make_persistent_id("incoming_call_card_h");
        let est_card_h = ui
            .ctx()
            .data(|d| d.get_temp::<f32>(card_h_id))
            .unwrap_or(232.0);
        let top_pad = ((ui.available_height() - est_card_h) * 0.5).max(8.0);
        ui.add_space(top_pad);

        let card_resp = card_frame(&pal).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(6.0);
                Frame::new()
                    .fill(pal.bg_subtle)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(TOKENS.radius_lg))
                    .inner_margin(Margin::symmetric(12, 4))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "Incoming Call · {}",
                                truncate_with_dots(&call.account_label, 20)
                            ))
                            .size(TOKENS.font_sub)
                            .color(pal.fg_muted),
                        );
                    });

                ui.add_space(8.0);
                let (
                    sig_icon,
                    sig_label,
                    sig_col,
                    sig_tip,
                    media_icon,
                    media_label,
                    media_col,
                    media_tip,
                ) = resolve_call_security_badges(call, &pal);
                let gap = 6.0_f32;
                let sig_w = security_chip_width(ui, sig_icon, sig_label);
                let media_w = security_chip_width(ui, media_icon, media_label);
                let total_chips_w = sig_w + gap + media_w;
                ui.allocate_ui_with_layout(
                    Vec2::new(total_chips_w, 22.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        paint_security_chip(ui, &pal, sig_icon, sig_label, sig_col, &sig_tip);
                        paint_security_chip(
                            ui,
                            &pal,
                            media_icon,
                            media_label,
                            media_col,
                            &media_tip,
                        );
                    },
                );

                ui.add_space(12.0);
                let title = truncate_with_dots(
                    call.peer_display.as_deref().unwrap_or(&call.peer_target),
                    28,
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(title)
                            .size(TOKENS.font_heading)
                            .color(pal.fg_primary)
                            .strong(),
                    )
                    .truncate(),
                );
                if call
                    .peer_display
                    .as_deref()
                    .is_some_and(|disp| !disp.eq_ignore_ascii_case(&call.peer_target))
                {
                    ui.add(
                        egui::Label::new(
                            RichText::new(truncate_with_dots(&call.peer_target, 36))
                                .monospace()
                                .size(TOKENS.font_sub)
                                .color(pal.fg_muted),
                        )
                        .truncate(),
                    );
                }
                ui.add_space(24.0);

                ui.columns(2, |cols| {
                    if solid_button(
                        &mut cols[0],
                        &format!("{}  Decline", ph::PHONE_DISCONNECT),
                        pal.red_danger,
                        TOKENS.form_btn_height,
                    )
                    .clicked()
                    {
                        self.dispatch(UiCommand::Hangup {
                            account_id: call.account_id.clone(),
                            call_id: call.call_id.clone(),
                        });
                    }
                    if solid_button(
                        &mut cols[1],
                        &format!("{}  Answer", ph::PHONE),
                        pal.green_online,
                        TOKENS.form_btn_height,
                    )
                    .clicked()
                    {
                        self.dispatch(UiCommand::Answer {
                            account_id: call.account_id.clone(),
                            call_id: call.call_id.clone(),
                        });
                    }
                });
                ui.add_space(6.0);
            });
        });
        let measured_h = card_resp.response.rect.height();
        if measured_h > 40.0 && (measured_h - est_card_h).abs() > 1.0 {
            ui.ctx().data_mut(|d| d.insert_temp(card_h_id, measured_h));
            ui.ctx().request_repaint();
        }
    }

    pub(in crate::ui) fn render_post_call_activity(
        &mut self,
        ui: &mut Ui,
        outcome: &LastCallOutcome,
        hold_secs: f32,
        elapsed_secs: f32,
    ) {
        let pal = self.palette;
        let fade_out = ((hold_secs - elapsed_secs) / 0.35).clamp(0.0, 1.0);
        ui.multiply_opacity(fade_out);

        let (icon, accent, heading, detail) = match outcome.state {
            TerminalCallState::Ended => {
                let (ended_icon, ended_col) = if outcome.direction == CallDirectionRecord::Inbound {
                    (ph::PHONE_INCOMING, pal.blue_peer)
                } else {
                    (ph::PHONE_OUTGOING, pal.green_online)
                };
                (
                    ended_icon,
                    ended_col,
                    "Call Ended",
                    format!(
                        "Duration {:02}:{:02} · {}",
                        outcome.duration_secs / 60,
                        outcome.duration_secs % 60,
                        outcome.account_label
                    ),
                )
            }
            TerminalCallState::Cancelled => (
                ph::PHONE_SLASH,
                pal.fg_muted,
                "Call Cancelled",
                format!("Cancelled via {}", outcome.account_label),
            ),
            TerminalCallState::Missed => (
                ph::PHONE_INCOMING,
                pal.red_danger,
                "Missed Call",
                format!("Inbound via {}", outcome.account_label),
            ),
            TerminalCallState::Busy => (
                ph::PROHIBIT,
                pal.amber_warn,
                "Line Busy",
                outcome.status_code.map_or_else(
                    || "Subscriber is on another call".to_string(),
                    |code| format!("SIP {code} · Subscriber is on another call"),
                ),
            ),
            TerminalCallState::NoAnswer => (
                ph::CLOCK,
                pal.amber_warn,
                "No Answer",
                "Subscriber did not answer in time".to_string(),
            ),
            TerminalCallState::Declined => (
                ph::PHONE_X,
                pal.red_danger,
                "Call Declined",
                "Remote party declined the call".to_string(),
            ),
            TerminalCallState::Unavailable => (
                ph::PHONE_SLASH,
                pal.red_danger,
                "Subscriber Unavailable",
                format_outcome_reason(outcome),
            ),
            TerminalCallState::Failed => (
                ph::WARNING_CIRCLE,
                pal.red_danger,
                "Call Failed",
                format_outcome_reason(outcome),
            ),
        };

        let top_pad = ((ui.available_height() - 236.0) * 0.42).max(12.0);
        ui.add_space(top_pad);
        card_frame(&pal).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(6.0);
                icon_badge(
                    ui,
                    &pal,
                    icon,
                    accent,
                    52.0,
                    if pal.is_dark { 0.22 } else { 0.12 },
                );

                ui.add_space(10.0);
                let title = truncate_with_dots(
                    outcome
                        .peer_display
                        .as_deref()
                        .unwrap_or(&outcome.peer_target),
                    28,
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(title)
                            .size(TOKENS.font_heading)
                            .color(pal.fg_primary)
                            .strong(),
                    )
                    .truncate(),
                );
                if outcome
                    .peer_display
                    .as_deref()
                    .is_some_and(|disp| !disp.eq_ignore_ascii_case(&outcome.peer_target))
                {
                    ui.add(
                        egui::Label::new(
                            RichText::new(truncate_with_dots(&outcome.peer_target, 36))
                                .monospace()
                                .size(TOKENS.font_sub)
                                .color(pal.fg_muted),
                        )
                        .truncate(),
                    );
                }

                ui.add_space(8.0);
                ui.label(
                    RichText::new(heading)
                        .size(TOKENS.font_section)
                        .color(accent)
                        .strong(),
                );
                ui.label(
                    RichText::new(detail)
                        .size(TOKENS.font_sub)
                        .color(pal.fg_muted),
                );
                ui.add_space(14.0);

                ui.columns(2, |cols| {
                    if solid_button(
                        &mut cols[0],
                        &format!("{}  Call Again", ph::PHONE),
                        pal.green_online,
                        TOKENS.call_pill_height,
                    )
                    .clicked()
                    {
                        self.dismiss_call_overlay = false;
                        self.dispatch(UiCommand::Dial {
                            account_id: Some(outcome.account_id.clone()),
                            target: outcome.peer_target.clone(),
                        });
                    }
                    if outline_pill_button(
                        &mut cols[1],
                        &pal,
                        &format!("{}  Close", ph::X),
                        false,
                        TOKENS.call_pill_height,
                    )
                    .clicked()
                    {
                        self.dispatch(UiCommand::DismissLastCallOutcome);
                    }
                });
                ui.add_space(4.0);
            });
        });
    }
}

pub(in crate::ui) fn compute_post_call_duration_secs(state: TerminalCallState) -> f32 {
    match state {
        TerminalCallState::Cancelled => 3.2,
        TerminalCallState::Ended => 5.2,
        TerminalCallState::Missed
        | TerminalCallState::Busy
        | TerminalCallState::NoAnswer
        | TerminalCallState::Declined
        | TerminalCallState::Unavailable
        | TerminalCallState::Failed => 9.0,
    }
}

fn format_outcome_reason(outcome: &LastCallOutcome) -> String {
    outcome.status_code.map_or_else(
        || outcome.reason.clone(),
        |code| format!("SIP {code} · {}", outcome.reason),
    )
}

pub(super) fn format_call_elapsed_mmss(call: &ActiveCallLine) -> String {
    call.connected_at_epoch_ms
        .map(|conn| {
            let secs = now_ms().saturating_sub(conn) / 1_000;
            format!("{:02}:{:02}", secs / 60, secs % 60)
        })
        .unwrap_or_else(|| "00:00".to_string())
}

pub(super) fn format_call_timer(call: &ActiveCallLine) -> String {
    match call.phase {
        CallLinePhase::Dialing => "Dialing…".to_string(),
        CallLinePhase::Ringing => "Ringing…".to_string(),
        CallLinePhase::Incoming => "Incoming…".to_string(),
        CallLinePhase::EarlyMedia => "Early Media…".to_string(),
        CallLinePhase::OnHold {
            local_hold,
            remote_hold,
        } => {
            let elapsed = format_call_elapsed_mmss(call);
            let prefix = if local_hold {
                "Hold"
            } else if remote_hold {
                "Peer Hold"
            } else {
                "Hold"
            };
            format!("{prefix} · {elapsed}")
        }
        CallLinePhase::Active => format_call_elapsed_mmss(call),
    }
}
