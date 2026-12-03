//! MODULE_CONTRACT: Multi-line active call view (`render_call_view`, up to 2 concurrent lines) with top call header, codec/security chips, audio enhancer pills, and bottom-anchored 4-button dock.
//! INVARIANTS: `#![forbid(unsafe_code)]`; delegates DTMF & Transfer drawers (`drawers.rs`), floating AEC/Voice popovers (`popovers.rs`), and incoming/post-call screens (`incoming_and_summary.rs`).
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

mod drawers;
mod incoming_and_summary;
mod popovers;

pub(super) use incoming_and_summary::compute_post_call_duration_secs;

use bmphone_core::{
    truncate_with_dots, ActiveCallLine, AppStateSnapshot, CallLinePhase, SipTransportKind,
    SrtpPolicy, UiCommand,
};
use egui::{
    Align, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Layout, Margin, RichText,
    Sense, Stroke, StrokeKind, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::{
    outline_pill_button, outline_pill_sized, solid_button, solid_button_sized,
};
use crate::theme::TOKENS;
use crate::ui::{ActivePopover, BmphoneApp};

use incoming_and_summary::{format_call_elapsed_mmss, format_call_timer};
use popovers::{
    paint_codec_chip, paint_security_chip, render_aec_dropdown_pill, render_call_warning_banner,
    render_voice_enhancers_pill, resolve_call_security_badges,
};

impl BmphoneApp {
    pub(super) fn render_call_view(&mut self, ui: &mut Ui, ctx: &Context, snap: &AppStateSnapshot) {
        let pal = self.palette;

        // 2-Line switcher: full width, split 50/50 into 2 equal 3-line buttons
        if snap.active_calls.len() > 1 {
            Frame::new()
                .fill(pal.bg_subtle)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(CornerRadius::same(TOKENS.radius_lg))
                .inner_margin(Margin::same(4))
                .show(ui, |ui| {
                    let count = snap.active_calls.len().min(2);
                    ui.columns(2, |cols| {
                        for (idx, line) in snap.active_calls.iter().take(count).enumerate() {
                            let is_active = line.has_audio_focus;
                            let title = line.peer_display.as_deref().unwrap_or(&line.peer_target);
                            let (phase_text, phase_col) = match line.phase {
                                CallLinePhase::Incoming => {
                                    ("Incoming".to_string(), pal.accent_yaru)
                                }
                                CallLinePhase::Dialing => ("Dialing…".to_string(), pal.accent_yaru),
                                CallLinePhase::Ringing => {
                                    ("Ringing…".to_string(), pal.green_online)
                                }
                                CallLinePhase::EarlyMedia => {
                                    ("Early Media…".to_string(), pal.blue_peer)
                                }
                                CallLinePhase::OnHold { .. } => (
                                    format!("On Hold · {}", format_call_elapsed_mmss(line)),
                                    pal.amber_warn,
                                ),
                                CallLinePhase::Active => {
                                    let label = if is_active { "Active" } else { "Standby" };
                                    let col = if is_active {
                                        pal.green_online
                                    } else {
                                        pal.fg_muted
                                    };
                                    (format!("{label} · {}", format_call_elapsed_mmss(line)), col)
                                }
                            };

                            let col_ui = &mut cols[idx];
                            let col_w = col_ui.available_width();
                            let card_h = 56.0;
                            let (rect, resp) = col_ui
                                .allocate_exact_size(Vec2::new(col_w, card_h), Sense::click());
                            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                            let hovered = resp.hovered();

                            let bg = if is_active || hovered {
                                pal.bg_card
                            } else {
                                Color32::TRANSPARENT
                            };
                            let border = if is_active {
                                Stroke::new(1.0_f32, pal.accent_yaru)
                            } else if hovered {
                                Stroke::new(1.0_f32, pal.border)
                            } else {
                                Stroke::NONE
                            };

                            col_ui.painter().rect(
                                rect,
                                CornerRadius::same(TOKENS.radius_md),
                                bg,
                                border,
                                StrokeKind::Inside,
                            );

                            let inner_rect = rect.shrink2(Vec2::new(8.0, 5.0));
                            let mut inner_ui = col_ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(inner_rect)
                                    .layout(Layout::top_down(Align::Min)),
                            );
                            inner_ui.set_clip_rect(inner_rect);
                            inner_ui.spacing_mut().item_spacing.y = 1.0;

                            // Line 1: Line number + Peer name
                            let line_title = match idx {
                                0 => format!("Line One · {title}"),
                                1 => format!("Line Two · {title}"),
                                _ => format!("Line {} · {title}", idx + 1),
                            };
                            inner_ui.add(
                                egui::Label::new(
                                    RichText::new(line_title)
                                        .size(TOKENS.font_sub)
                                        .color(if is_active {
                                            pal.fg_primary
                                        } else {
                                            pal.fg_muted
                                        })
                                        .strong(),
                                )
                                .truncate(),
                            );
                            // Line 2: Account label / target URI
                            inner_ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "{} · {}",
                                        line.account_label, line.peer_target
                                    ))
                                    .size(TOKENS.font_tiny)
                                    .color(pal.fg_muted),
                                )
                                .truncate(),
                            );
                            // Line 3: Phase status + live timer (without duplicate "Hold · Hold")
                            inner_ui.add(
                                egui::Label::new(
                                    RichText::new(phase_text)
                                        .monospace()
                                        .size(TOKENS.font_tiny)
                                        .color(phase_col)
                                        .strong(),
                                )
                                .truncate(),
                            );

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

        let selected_idx = snap
            .active_calls
            .iter()
            .position(|c| c.phase == CallLinePhase::Incoming)
            .or_else(|| snap.active_calls.iter().position(|c| c.has_audio_focus))
            .unwrap_or(0);
        let selected: &ActiveCallLine = &snap.active_calls[selected_idx];

        if selected.phase == CallLinePhase::Incoming {
            self.render_incoming_card(ui, selected);
            return;
        }

        if selected.is_voicemail_call
            && selected.phase == CallLinePhase::Active
            && self.incall.auto_dtmf_opened_call_id.as_deref() != Some(selected.call_id.as_str())
        {
            self.incall.auto_dtmf_opened_call_id = Some(selected.call_id.clone());
            self.incall.show_dtmf = true;
            self.incall.show_transfer = false;
            self.incall.show_transfer_keypad = false;
        }

        let show_target_sub = selected
            .peer_display
            .as_deref()
            .is_some_and(|disp| !disp.eq_ignore_ascii_case(&selected.peer_target));

        // Top Call Details Header:
        // Row 1 = Peer identity (left) + live Call Timer (right)
        let timer_text = format_call_timer(selected);
        let timer_col = match selected.phase {
            CallLinePhase::Dialing => pal.accent_yaru,
            CallLinePhase::Ringing => pal.green_online,
            CallLinePhase::EarlyMedia => pal.blue_peer,
            CallLinePhase::OnHold { .. } => pal.amber_warn,
            CallLinePhase::Incoming | CallLinePhase::Active => pal.fg_primary,
        };
        let timer_w = ui.fonts(|f| {
            f.layout_no_wrap(
                timer_text.clone(),
                FontId::monospace(TOKENS.font_timer),
                timer_col,
            )
            .size()
            .x
        });

        ui.horizontal(|ui| {
            let name = truncate_with_dots(
                selected
                    .peer_display
                    .as_deref()
                    .unwrap_or(&selected.peer_target),
                24,
            );
            let identity_max_w = (ui.available_width() - timer_w - 10.0).max(96.0);
            ui.allocate_ui_with_layout(
                Vec2::new(identity_max_w, 28.0),
                Layout::left_to_right(Align::Center),
                |ui| {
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
                                RichText::new(truncate_with_dots(&selected.peer_target, 28))
                                    .monospace()
                                    .size(TOKENS.font_sub)
                                    .color(pal.fg_muted),
                            )
                            .truncate(),
                        );
                    }
                },
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(timer_text)
                        .monospace()
                        .size(TOKENS.font_timer)
                        .color(timer_col)
                        .strong(),
                );
            });
        });

        // Row 2 = Read-only Line Codec, Security Chips, and Account Label
        let (sig_icon, sig_label, sig_col, sig_tip, media_icon, media_label, media_col, media_tip) =
            resolve_call_security_badges(selected, &pal);
        let (codec_label, codec_col, codec_tip) = match selected.negotiated_codec.as_deref() {
            Some(c) if !c.trim().is_empty() => {
                (c, pal.blue_peer, format!("Active voice codec: {c}"))
            }
            _ => ("…", pal.fg_muted, "Negotiating audio codec…".to_string()),
        };
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            paint_codec_chip(ui, &pal, codec_label, codec_col, &codec_tip);
            paint_security_chip(ui, &pal, sig_icon, sig_label, sig_col, &sig_tip);
            paint_security_chip(ui, &pal, media_icon, media_label, media_col, &media_tip);
            let meta = format!("· {}", truncate_with_dots(&selected.account_label, 24));
            ui.add(
                egui::Label::new(
                    RichText::new(meta)
                        .size(TOKENS.font_sub)
                        .color(pal.fg_muted),
                )
                .truncate(),
            );
        });

        // Row 3 = Unified Audio Controls Row: `[ AEC: <Engine> ▾ ]  [ 🎚 AGC · DNR · ALC ▾ ]` (+ dev Dump)
        ui.add_space(5.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let aec_on = snap.preferences.audio.aec3_enabled;
            let backend = snap.preferences.audio.aec_backend;
            let aec_open = matches!(self.active_popover, Some(ActivePopover::InCallAec(_)));
            let (aec_rect, aec_clicked) = render_aec_dropdown_pill(
                ui,
                &pal,
                aec_on,
                backend,
                aec_open,
                snap.aec_delay_ms,
                snap.aec_erle_db,
            );
            if aec_open {
                self.active_popover = Some(ActivePopover::InCallAec(aec_rect));
            }
            if aec_clicked {
                self.active_popover = if aec_open {
                    None
                } else {
                    Some(ActivePopover::InCallAec(aec_rect))
                };
            }

            let voice_open = matches!(self.active_popover, Some(ActivePopover::InCallVoice(_)));
            let (v_rect, v_clicked) = render_voice_enhancers_pill(
                ui,
                &pal,
                snap.preferences.audio.mic_agc,
                snap.preferences.audio.mic_noise_suppression,
                snap.preferences.audio.speaker_agc,
                voice_open,
            );
            if voice_open {
                self.active_popover = Some(ActivePopover::InCallVoice(v_rect));
            }
            if v_clicked {
                self.active_popover = if voice_open {
                    None
                } else {
                    Some(ActivePopover::InCallVoice(v_rect))
                };
            }

            if crate::IS_DEV_MODE {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if snap.aec_dump.is_recording {
                        let secs = snap.aec_dump.recorded_ms / 1_000;
                        let dump_lbl =
                            format!("{} {:02}:{:02}", ph::STOP_CIRCLE, secs / 60, secs % 60);
                        if solid_button_sized(
                            ui,
                            &dump_lbl,
                            pal.red_danger,
                            Vec2::new(68.0, 26.0),
                        )
                        .on_hover_text(
                            "Stop & save current 5-WAV AEC dump stack (click again to start next stack)",
                        )
                        .clicked()
                        {
                            self.dispatch(UiCommand::StopAecDump);
                        }
                    } else {
                        let dump_lbl = format!("{} Dump", ph::RECORD);
                        if outline_pill_sized(
                            ui,
                            &pal,
                            &dump_lbl,
                            snap.aec_dump.auto_record_calls,
                            Vec2::new(64.0, 26.0),
                            TOKENS.font_tiny,
                        )
                        .on_hover_text(
                            "Record synchronized 5-WAV AEC dump stack into artifacts/aec-dump/",
                        )
                        .clicked()
                        {
                            self.dispatch(UiCommand::StartAecDump);
                        }
                    }
                });
            }
        });

        match self.active_popover {
            Some(ActivePopover::InCallAec(pill_rect)) => {
                self.render_incall_aec_dropdown(ctx, snap, pill_rect);
            }
            Some(ActivePopover::InCallVoice(pill_rect)) => {
                self.render_incall_voice_popover(ctx, snap, pill_rect);
            }
            _ => {}
        }

        // Explicit inline security warning when account configured SRTP but call connected unencrypted
        let media_established = selected.negotiated_codec.is_some()
            || matches!(
                selected.phase,
                CallLinePhase::EarlyMedia | CallLinePhase::Active | CallLinePhase::OnHold { .. }
            );
        if selected.configured_srtp != SrtpPolicy::Disabled
            && !selected.srtp_active
            && media_established
        {
            render_call_warning_banner(
                ui,
                &pal,
                pal.red_danger,
                &format!(
                    "{} SRTP configured on '{}', but peer negotiated unencrypted RTP",
                    ph::SHIELD_SLASH,
                    truncate_with_dots(&selected.account_label, 14)
                ),
                "Remote endpoint did not accept SDES-SRTP. Set SRTP to 'Req' in Account Settings to block unencrypted calls.",
            );
        } else if selected.srtp_active && selected.signaling_transport != SipTransportKind::Tls {
            render_call_warning_banner(
                ui,
                &pal,
                pal.amber_warn,
                &format!(
                    "{} Voice is SRTP, but SIP key exchange used unencrypted {}",
                    ph::LOCK_SIMPLE_OPEN,
                    selected.signaling_transport.label()
                ),
                "SDES-SRTP keys were exchanged over cleartext SIP (Lab mode). Enable TLS transport in Account Settings for full protection.",
            );
        }

        // Keyboard DTMF input (`0-9, *, #`) during an active call whenever no text box holds focus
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

        // Bottom-anchored Call Control Dock: guaranteed flush to bottom without clipping
        let full_w = ui.available_width();
        let end_btn_label = if snap.active_calls.len() > 1 {
            match selected_idx {
                0 => format!("{}  End Line One", ph::PHONE_DISCONNECT),
                1 => format!("{}  End Line Two", ph::PHONE_DISCONNECT),
                _ => format!("{}  End Active Call", ph::PHONE_DISCONNECT),
            }
        } else {
            format!("{}  End Call", ph::PHONE_DISCONNECT)
        };
        #[cfg(test)]
        let top_section_bottom_y = ui.cursor().top() - ui.spacing().item_spacing.y;
        ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
            if solid_button(ui, &end_btn_label, pal.red_danger, TOKENS.cta_height).clicked() {
                self.dispatch(UiCommand::Hangup {
                    account_id: selected.account_id.clone(),
                    call_id: selected.call_id.clone(),
                });
            }

            ui.add_space(4.0);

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

            ui.allocate_ui_with_layout(
                Vec2::new(full_w, TOKENS.call_pill_height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.columns(4, |cols| {
                        let h = TOKENS.call_pill_height;
                        if outline_pill_button(&mut cols[0], &pal, &mute_lbl, snap.muted, h)
                            .clicked()
                        {
                            self.dispatch(UiCommand::SetMuted { muted: !snap.muted });
                        }
                        if outline_pill_button(&mut cols[1], &pal, &hold_lbl, is_held, h).clicked()
                        {
                            self.dispatch(UiCommand::SetHold {
                                account_id: selected.account_id.clone(),
                                call_id: selected.call_id.clone(),
                                hold: !is_held,
                            });
                        }
                        if outline_pill_button(
                            &mut cols[2],
                            &pal,
                            &dtmf_lbl,
                            self.incall.show_dtmf,
                            h,
                        )
                        .clicked()
                        {
                            self.incall.show_dtmf = !self.incall.show_dtmf;
                            if self.incall.show_dtmf {
                                self.incall.show_transfer = false;
                            }
                        }
                        if outline_pill_button(
                            &mut cols[3],
                            &pal,
                            &xfer_lbl,
                            self.incall.show_transfer,
                            h,
                        )
                        .clicked()
                        {
                            self.incall.show_transfer = !self.incall.show_transfer;
                            if self.incall.show_transfer {
                                self.incall.show_dtmf = false;
                            } else {
                                self.incall.show_transfer_keypad = false;
                            }
                        }
                    });
                },
            );

            if self.incall.show_dtmf {
                self.render_incall_dtmf_drawer(ui, &pal, selected, full_w);
            }
            if self.incall.show_transfer {
                self.render_incall_transfer_drawer(ui, &pal, snap, selected, full_w);
            }
            #[cfg(test)]
            {
                self.last_call_layout_gap_px = Some(ui.min_rect().top() - top_section_bottom_y);
            }
        });
    }
}
