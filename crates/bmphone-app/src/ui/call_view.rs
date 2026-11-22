//! MODULE_CONTRACT: Multi-line active call view (`render_call_view`), centered call stage (`render_centered_call_hero`), incoming call card (`render_incoming_card`), and post-call outcome activity screen (`render_post_call_activity`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; call identity, timer, codec metadata, and phase status badges are vertically centered in the open canvas above the bottom control bar.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    ActiveCallLine, AppStateSnapshot, CallDirectionRecord, CallLinePhase, LastCallOutcome,
    TerminalCallState, UiCommand,
};
use egui::{
    Align, Color32, Context, CornerRadius, CursorIcon, Frame, Layout, Margin, RichText, Sense,
    Stroke, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::{
    card_frame, icon_badge, outline_pill_button, outline_pill_sized, solid_button,
    solid_button_sized, styled_input_with,
};
use crate::theme::TOKENS;
use crate::ui::{now_ms, BmphoneApp, PrimaryTab};

impl BmphoneApp {
    pub(super) fn render_call_view(&mut self, ui: &mut Ui, ctx: &Context, snap: &AppStateSnapshot) {
        let pal = self.palette;

        // Multi-line switcher strip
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
                                .interact(Sense::click())
                                .on_hover_cursor(CursorIcon::PointingHand);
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
            ui.add_space(TOKENS.section_gap);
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

        // Top utility chips (AEC & Visualizer style)
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = TOKENS.row_action_gap;
                let style = snap.preferences.audio.visualizer.style;
                if outline_pill_sized(
                    ui,
                    &pal,
                    &format!("{} {}", ph::WAVEFORM, style.short_label()),
                    false,
                    Vec2::new(88.0, 30.0),
                    TOKENS.font_sub,
                )
                .on_hover_text(format!("Style: {} (click to cycle)", style.label()))
                .clicked()
                {
                    let next_style = style.next();
                    self.dispatch(UiCommand::SetVisualizerStyle { style: next_style });
                }

                let aec_on = snap.preferences.audio.aec3_enabled;
                let aec_label = if aec_on { "AEC: ON" } else { "AEC: OFF" };
                if outline_pill_sized(
                    ui,
                    &pal,
                    aec_label,
                    aec_on,
                    Vec2::new(82.0, 30.0),
                    TOKENS.font_sub,
                )
                .on_hover_text(
                    "Toggle internal AEC3 echo cancellation live (OFF = clean direct audio)",
                )
                .clicked()
                {
                    self.dispatch(UiCommand::SetAecEnabled { enabled: !aec_on });
                }
            });
        });

        let has_consult = snap
            .active_calls
            .iter()
            .any(|c| c.account_id == selected.account_id && c.call_id != selected.call_id);
        let dtmf_h = if self.show_incall_dtmf { 74.0 } else { 0.0 };
        let xfer_h = if self.show_incall_transfer {
            if has_consult {
                136.0
            } else {
                94.0
            }
        } else {
            0.0
        };
        let hero_h = (ui.available_height() - (dtmf_h + xfer_h + 102.0)).max(108.0);
        let hero_w = ui.available_width();
        ui.allocate_ui_with_layout(
            Vec2::new(hero_w, hero_h),
            Layout::top_down(Align::Center),
            |ui| {
                self.render_centered_call_hero(ui, ctx, selected, hero_h);
            },
        );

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
            for row in [
                ['1', '2', '3', '4', '5', '6'],
                ['7', '8', '9', '*', '0', '#'],
            ] {
                ui.columns(6, |cols| {
                    for (i, ch) in row.into_iter().enumerate() {
                        if outline_pill_button(
                            &mut cols[i],
                            &pal,
                            &ch.to_string(),
                            false,
                            TOKENS.chip_height,
                        )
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

        ui.add_space(TOKENS.section_gap);
        let is_held = selected.phase.is_locally_held();
        let mute_lbl = if snap.muted {
            format!("{} Unmute", ph::MICROPHONE_SLASH)
        } else {
            format!("{} Mute", ph::MICROPHONE)
        };
        let hold_lbl = if is_held {
            format!("{} Resume", ph::PLAY)
        } else {
            format!("{} Hold", ph::PAUSE)
        };
        let dtmf_lbl = format!("{} DTMF", ph::HASH);
        let xfer_lbl = format!("{} Xfer", ph::ARROW_BEND_UP_RIGHT);
        ui.columns(4, |cols| {
            let h = TOKENS.call_pill_height;
            if outline_pill_button(&mut cols[0], &pal, &mute_lbl, snap.muted, h).clicked() {
                self.dispatch(UiCommand::SetMuted { muted: !snap.muted });
            }
            if outline_pill_button(&mut cols[1], &pal, &hold_lbl, is_held, h).clicked() {
                self.dispatch(UiCommand::SetHold {
                    account_id: selected.account_id.clone(),
                    call_id: selected.call_id.clone(),
                    hold: !is_held,
                });
            }
            if outline_pill_button(&mut cols[2], &pal, &dtmf_lbl, self.show_incall_dtmf, h)
                .clicked()
            {
                self.show_incall_dtmf = !self.show_incall_dtmf;
            }
            if outline_pill_button(&mut cols[3], &pal, &xfer_lbl, self.show_incall_transfer, h)
                .clicked()
            {
                self.show_incall_transfer = !self.show_incall_transfer;
            }
        });

        ui.add_space(TOKENS.section_gap);
        if solid_button(
            ui,
            &format!("{}  End Active Call", ph::PHONE_DISCONNECT),
            pal.red_danger,
            TOKENS.cta_height,
        )
        .clicked()
        {
            self.dispatch(UiCommand::Hangup {
                account_id: selected.account_id.clone(),
                call_id: selected.call_id.clone(),
            });
        }
    }

    fn render_centered_call_hero(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        call: &ActiveCallLine,
        avail_h: f32,
    ) {
        let pal = self.palette;
        let t = ctx.input(|i| i.time) as f32;
        let pulse = 0.5 + 0.5 * (t * 3.2).sin();

        let show_target_sub = call
            .peer_display
            .as_deref()
            .is_some_and(|disp| !disp.eq_ignore_ascii_case(&call.peer_target));
        let has_chips = !call.dtmf_history.is_empty() || call.last_transfer_status.is_some();
        let phase_badge = match call.phase {
            CallLinePhase::Dialing => Some((ph::PHONE_OUTGOING, pal.accent_yaru)),
            CallLinePhase::Ringing => Some((ph::BELL_RINGING, pal.green_online)),
            CallLinePhase::EarlyMedia => Some((ph::SPEAKER_HIGH, pal.blue_peer)),
            CallLinePhase::OnHold { .. } => Some((ph::PAUSE, pal.amber_warn)),
            CallLinePhase::Incoming | CallLinePhase::Active => None,
        };
        let show_resume = call.phase.is_locally_held();

        let est_h = 92.0
            + if show_target_sub { 20.0 } else { 0.0 }
            + if phase_badge.is_some() { 54.0 } else { 0.0 }
            + if has_chips { 26.0 } else { 0.0 }
            + if show_resume { 42.0 } else { 0.0 };
        let top_pad = ((avail_h - est_h) * 0.44).max(4.0);

        ui.vertical_centered(|ui| {
            ui.add_space(top_pad);

            if let Some((icon, accent)) = phase_badge {
                let badge_tint =
                    if matches!(call.phase, CallLinePhase::Dialing | CallLinePhase::Ringing) {
                        0.12 + 0.10 * pulse
                    } else {
                        0.16
                    };
                icon_badge(ui, &pal, icon, accent, 44.0, badge_tint);
                ui.add_space(8.0);
            }

            let name = call.peer_display.as_deref().unwrap_or(&call.peer_target);
            ui.add(
                egui::Label::new(
                    RichText::new(name)
                        .size(TOKENS.font_hero)
                        .color(pal.fg_primary)
                        .strong(),
                )
                .truncate(),
            );
            if show_target_sub {
                ui.add(
                    egui::Label::new(
                        RichText::new(&call.peer_target)
                            .monospace()
                            .size(TOKENS.font_sub)
                            .color(pal.fg_muted),
                    )
                    .truncate(),
                );
            }

            ui.add_space(4.0);
            let timer_text = format_call_timer(call);
            let timer_col = phase_badge.map_or(pal.fg_primary, |(_, accent)| accent);
            ui.label(
                RichText::new(timer_text)
                    .monospace()
                    .size(TOKENS.font_timer)
                    .color(timer_col)
                    .strong(),
            );

            ui.add_space(2.0);
            let codec_str = call.negotiated_codec.as_deref().unwrap_or("Negotiating");
            let sec_str = if call.srtp_active { " · SRTP" } else { "" };
            let dir_str = match call.direction {
                CallDirectionRecord::Inbound => "Inbound",
                CallDirectionRecord::Outbound => "Outbound",
            };
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "{} · {dir_str} · {codec_str}{sec_str}",
                        call.account_label
                    ))
                    .size(13.0)
                    .color(pal.fg_muted),
                )
                .truncate(),
            );

            if has_chips {
                let mut parts: Vec<String> = Vec::new();
                if !call.dtmf_history.is_empty() {
                    parts.push(format!("DTMF: {}", call.dtmf_history));
                }
                if let Some(ref xfer) = call.last_transfer_status {
                    parts.push(format!("Xfer: {xfer}"));
                }
                ui.add_space(6.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(parts.join(" · "))
                            .monospace()
                            .size(12.0)
                            .color(pal.fg_muted),
                    )
                    .truncate(),
                );
            }

            if show_resume {
                ui.add_space(10.0);
                if outline_pill_sized(
                    ui,
                    &pal,
                    &format!("{}  Resume Call", ph::PLAY),
                    true,
                    Vec2::new(152.0, TOKENS.row_btn_height),
                    13.0,
                )
                .clicked()
                {
                    self.dispatch(UiCommand::SetHold {
                        account_id: call.account_id.clone(),
                        call_id: call.call_id.clone(),
                        hold: false,
                    });
                }
            }
        });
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
                        .size(TOKENS.font_heading)
                        .color(pal.fg_primary)
                        .strong(),
                );
                ui.label(
                    RichText::new(&call.peer_target)
                        .monospace()
                        .size(TOKENS.font_sub)
                        .color(pal.fg_muted),
                );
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
    }

    pub(super) fn render_post_call_activity(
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
            TerminalCallState::Ended => (
                ph::CHECK_CIRCLE,
                pal.green_online,
                "Call Ended",
                format!(
                    "Duration {:02}:{:02} · {}",
                    outcome.duration_secs / 60,
                    outcome.duration_secs % 60,
                    outcome.account_label
                ),
            ),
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
                let title = outcome
                    .peer_display
                    .as_deref()
                    .unwrap_or(&outcome.peer_target);
                ui.label(
                    RichText::new(title)
                        .size(TOKENS.font_heading)
                        .color(pal.fg_primary)
                        .strong(),
                );
                ui.label(
                    RichText::new(&outcome.peer_target)
                        .monospace()
                        .size(TOKENS.font_sub)
                        .color(pal.fg_muted),
                );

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

pub(super) fn compute_post_call_duration_secs(state: TerminalCallState) -> f32 {
    match state {
        TerminalCallState::Cancelled => 1.6,
        TerminalCallState::Ended => 2.6,
        TerminalCallState::Missed
        | TerminalCallState::Busy
        | TerminalCallState::NoAnswer
        | TerminalCallState::Declined
        | TerminalCallState::Unavailable
        | TerminalCallState::Failed => 4.5,
    }
}

fn format_outcome_reason(outcome: &LastCallOutcome) -> String {
    outcome.status_code.map_or_else(
        || outcome.reason.clone(),
        |code| format!("SIP {code} · {}", outcome.reason),
    )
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
