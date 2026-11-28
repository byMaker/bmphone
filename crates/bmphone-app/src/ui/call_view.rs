//! MODULE_CONTRACT: Multi-line active call view (`render_call_view`, up to 2 concurrent lines), incoming call card (`render_incoming_card`), and post-call outcome activity screen (`render_post_call_activity`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; call identity, timer, and codec metadata sit at the top, and bottom controls (`End Active Call`, 4-button dock, and DTMF/Transfer drawers) are pinned flush to the bottom.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    truncate_with_dots, ActiveCallLine, AppStateSnapshot, CallDirectionRecord, CallLinePhase,
    EchoCancellerBackend, LastCallOutcome, SipTransportKind, SrtpPolicy, TerminalCallState,
    UiCommand, MAX_SIP_TARGET_CHARS,
};
use egui::{
    Align, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Layout, Margin, Order,
    Pos2, RichText, Sense, Shadow, Stroke, StrokeKind, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::{
    card_frame, icon_badge, outline_icon_button, outline_pill_button, outline_pill_sized,
    paint_segmented_track, solid_button, solid_button_enabled, solid_button_sized,
    styled_input_clearable, tint_surface,
};
use crate::theme::{GnomeYaruPalette, TOKENS};
use crate::ui::{now_ms, BmphoneApp};

impl BmphoneApp {
    pub(super) fn render_call_view(&mut self, ui: &mut Ui, ctx: &Context, snap: &AppStateSnapshot) {
        let pal = self.palette;

        // 2-Line switcher: full width, split 50/50 into 2 equal 3-line buttons
        if snap.active_calls.len() > 1 {
            Frame::new()
                .fill(pal.bg_subtle)
                .stroke(Stroke::new(1.0_f32, pal.border))
                .corner_radius(CornerRadius::same(12))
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
                                CornerRadius::same(9),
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
                                        .size(12.5)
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
                                    .size(11.0)
                                    .color(pal.fg_muted),
                                )
                                .truncate(),
                            );
                            // Line 3: Phase status + live timer (without duplicate "Hold · Hold")
                            inner_ui.add(
                                egui::Label::new(
                                    RichText::new(phase_text)
                                        .monospace()
                                        .size(11.0)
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
                                    .size(12.0)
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
            ui.add(egui::Label::new(RichText::new(meta).size(12.0).color(pal.fg_muted)).truncate());
        });

        // Row 3 = Unified Audio Controls Row: `[ AEC: <Engine> ▾ ]  [ 🎚 AGC · DNR · ALC ▾ ]` (+ dev Dump)
        ui.add_space(5.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let aec_on = snap.preferences.audio.aec3_enabled;
            let backend = snap.preferences.audio.aec_backend;
            let (aec_rect, aec_clicked) = render_aec_dropdown_pill(
                ui,
                &pal,
                aec_on,
                backend,
                self.incall_aec_menu_open,
                snap.aec_delay_ms,
                snap.aec_erle_db,
            );
            self.incall_aec_pill_rect = Some(aec_rect);
            if aec_clicked {
                self.header_menu_open = false;
                self.incall_voice_menu_open = false;
                self.incall_aec_menu_open = !self.incall_aec_menu_open;
            }

            let (v_rect, v_clicked) = render_voice_enhancers_pill(
                ui,
                &pal,
                snap.preferences.audio.mic_agc,
                snap.preferences.audio.mic_noise_suppression,
                snap.preferences.audio.speaker_agc,
                self.incall_voice_menu_open,
            );
            self.incall_voice_pill_rect = Some(v_rect);
            if v_clicked {
                self.header_menu_open = false;
                self.incall_aec_menu_open = false;
                self.incall_voice_menu_open = !self.incall_voice_menu_open;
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
                            11.0,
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

        if self.incall_aec_menu_open {
            self.render_incall_aec_dropdown(ctx, snap);
        }
        if self.incall_voice_menu_open {
            self.render_incall_voice_popover(ctx, snap);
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
            ui.add_space(2.0);
            let warn_bg = tint_surface(
                pal.bg_card,
                pal.red_danger,
                if pal.is_dark { 0.20 } else { 0.10 },
            );
            let warn_border = tint_surface(pal.border, pal.red_danger, 0.55);
            Frame::new()
                .fill(warn_bg)
                .stroke(Stroke::new(1.0_f32, warn_border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{} SRTP configured on '{}', but peer negotiated unencrypted RTP",
                                ph::SHIELD_SLASH,
                                truncate_with_dots(&selected.account_label, 14)
                            ))
                            .size(11.0)
                            .color(pal.red_danger),
                        )
                        .truncate(),
                    )
                    .on_hover_text(
                        "Remote endpoint did not accept SDES-SRTP. Set SRTP to 'Req' in Account Settings to block unencrypted calls.",
                    );
                });
        } else if selected.srtp_active && selected.signaling_transport != SipTransportKind::Tls {
            ui.add_space(2.0);
            let warn_bg = tint_surface(
                pal.bg_card,
                pal.amber_warn,
                if pal.is_dark { 0.18 } else { 0.10 },
            );
            let warn_border = tint_surface(pal.border, pal.amber_warn, 0.50);
            Frame::new()
                .fill(warn_bg)
                .stroke(Stroke::new(1.0_f32, warn_border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{} Voice is SRTP, but SIP key exchange used unencrypted {}",
                                ph::LOCK_SIMPLE_OPEN,
                                selected.signaling_transport.label()
                            ))
                            .size(11.0)
                            .color(pal.amber_warn),
                        )
                        .truncate(),
                    )
                    .on_hover_text(
                        "SDES-SRTP keys were exchanged over cleartext SIP (Lab mode). Enable TLS transport in Account Settings for full protection.",
                    );
                });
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
                            self.show_incall_dtmf,
                            h,
                        )
                        .clicked()
                        {
                            self.show_incall_dtmf = !self.show_incall_dtmf;
                            if self.show_incall_dtmf {
                                self.show_incall_transfer = false;
                            }
                        }
                        if outline_pill_button(
                            &mut cols[3],
                            &pal,
                            &xfer_lbl,
                            self.show_incall_transfer,
                            h,
                        )
                        .clicked()
                        {
                            self.show_incall_transfer = !self.show_incall_transfer;
                            if self.show_incall_transfer {
                                self.show_incall_dtmf = false;
                            } else {
                                self.show_transfer_keypad = false;
                            }
                        }
                    });
                },
            );

            // Compact 3x4 DTMF keypad drawer directly above the 4-button row
            if self.show_incall_dtmf {
                ui.add_space(4.0);
                let row_h = 28.0;
                let row_gap = 4.0;
                let keypad_h = row_h * 4.0 + row_gap * 3.0;
                let pad_w = full_w.min(234.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(pad_w, keypad_h),
                    Layout::top_down(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = row_gap;
                        for row in [
                            ['1', '2', '3'],
                            ['4', '5', '6'],
                            ['7', '8', '9'],
                            ['*', '0', '#'],
                        ] {
                            ui.columns(3, |cols| {
                                for (i, ch) in row.into_iter().enumerate() {
                                    if outline_pill_button(
                                        &mut cols[i],
                                        &pal,
                                        &ch.to_string(),
                                        false,
                                        row_h,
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
                    },
                );

                // Sent DTMF digits readout bar directly above the 3x4 DTMF keypad
                let sent_digits = selected
                    .dtmf_history
                    .split(" (Rx")
                    .next()
                    .unwrap_or(&selected.dtmf_history)
                    .trim();
                if !sent_digits.is_empty() {
                    ui.add_space(3.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(pad_w, 22.0),
                        Layout::top_down(Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(sent_digits)
                                        .monospace()
                                        .size(13.5)
                                        .color(pal.accent_yaru)
                                        .strong(),
                                )
                                .truncate(),
                            );
                        },
                    );
                }
            }

            // Context-aware Transfer drawer directly above the 4-button row:
            // - 1 active line: Target input + inline `[#]` keypad toggle (opens familiar 3x4 mini dialpad above input) + 50/50 `[📞 Consult (2nd Line)]` & `[↗ Blind Transfer]`
            // - 2 active lines: Single full-width green `[⑂ Connect L1 <-> L2]` button
            if self.show_incall_transfer {
                ui.add_space(4.0);
                let has_second_line = snap.active_calls.len() >= 2;
                let same_account_consult = snap
                    .active_calls
                    .iter()
                    .find(|c| c.account_id == selected.account_id && c.call_id != selected.call_id);

                if !has_second_line {
                    let has_target = !self.transfer_target.trim().is_empty();
                    let action_h = 34.0;
                    let mut trigger_blind = false;
                    let mut trigger_consult = false;

                    ui.allocate_ui_with_layout(
                        Vec2::new(full_w, action_h),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.columns(2, |cols| {
                                if solid_button_enabled(
                                    &mut cols[0],
                                    &pal,
                                    &format!("{} Consult (2nd Line)", ph::PHONE_CALL),
                                    pal.green_online,
                                    action_h,
                                    has_target,
                                )
                                .on_hover_text(if has_target {
                                    "Hold current call and dial target on 2nd line to speak before transferring"
                                } else {
                                    "Enter or dial a number above to start a 2nd consultation line"
                                })
                                .clicked()
                                    && has_target
                                {
                                    trigger_consult = true;
                                }

                                if solid_button_enabled(
                                    &mut cols[1],
                                    &pal,
                                    &format!("{} Blind Transfer", ph::ARROW_BEND_UP_RIGHT),
                                    pal.accent_yaru,
                                    action_h,
                                    has_target,
                                )
                                .on_hover_text(if has_target {
                                    "Transfer active call immediately without consulting"
                                } else {
                                    "Enter or dial a number above to enable Blind Transfer"
                                })
                                .clicked()
                                    && has_target
                                {
                                    trigger_blind = true;
                                }
                            });
                        },
                    );

                    ui.add_space(4.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(full_w, TOKENS.input_height),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            let gap = TOKENS.row_action_gap;
                            ui.spacing_mut().item_spacing.x = gap;
                            let btn_sz = TOKENS.input_height;
                            let extra_btns = if has_target { 2.0 } else { 1.0 };
                            let input_w =
                                (full_w - btn_sz * extra_btns - gap * extra_btns).max(110.0);

                            let inp_resp = styled_input_clearable(
                                ui,
                                &pal,
                                &mut self.transfer_target,
                                "Enter or dial number to transfer…",
                                false,
                                input_w,
                            );
                            if inp_resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                && has_target
                            {
                                trigger_blind = true;
                            }

                            if has_target
                                && outline_icon_button(
                                    ui,
                                    &pal,
                                    ph::BACKSPACE,
                                    btn_sz,
                                    false,
                                    false,
                                )
                                .on_hover_text("Backspace")
                                .clicked()
                            {
                                self.transfer_target.pop();
                            }

                            if outline_icon_button(
                                ui,
                                &pal,
                                ph::HASH,
                                btn_sz,
                                self.show_transfer_keypad,
                                false,
                            )
                            .on_hover_text("Toggle compact keypad to dial transfer number")
                            .clicked()
                            {
                                self.show_transfer_keypad = !self.show_transfer_keypad;
                            }
                        },
                    );

                    // Familiar 3x4 compact keypad right above the transfer input
                    if self.show_transfer_keypad {
                        ui.add_space(4.0);
                        let row_h = 28.0;
                        let row_gap = 4.0;
                        let keypad_h = row_h * 4.0 + row_gap * 3.0;
                        let pad_w = full_w.min(234.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(pad_w, keypad_h),
                            Layout::top_down(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = row_gap;
                                for row in [
                                    ['1', '2', '3'],
                                    ['4', '5', '6'],
                                    ['7', '8', '9'],
                                    ['*', '0', '#'],
                                ] {
                                    ui.columns(3, |cols| {
                                        for (i, ch) in row.into_iter().enumerate() {
                                            if outline_pill_button(
                                                &mut cols[i],
                                                &pal,
                                                &ch.to_string(),
                                                false,
                                                row_h,
                                            )
                                            .clicked()
                                            {
                                                if self.transfer_target.chars().count()
                                                    < MAX_SIP_TARGET_CHARS
                                                {
                                                    self.transfer_target.push(ch);
                                                }
                                                self.dispatch(UiCommand::PlayDtmfFeedback {
                                                    digit: ch,
                                                });
                                            }
                                        }
                                    });
                                }
                            },
                        );
                    }

                    if trigger_consult {
                        let target = self.transfer_target.trim().to_string();
                        self.show_transfer_keypad = false;
                        self.dispatch(UiCommand::Dial {
                            account_id: Some(selected.account_id.clone()),
                            target,
                        });
                    } else if trigger_blind {
                        let target = self.transfer_target.trim().to_string();
                        self.show_transfer_keypad = false;
                        self.dispatch(UiCommand::BlindTransfer {
                            account_id: selected.account_id.clone(),
                            call_id: selected.call_id.clone(),
                            target,
                        });
                    }
                } else if let Some(consult) = same_account_consult {
                    let action_h = 38.0;
                    ui.allocate_ui_with_layout(
                        Vec2::new(full_w, action_h),
                        Layout::top_down(Align::Min),
                        |ui| {
                            if solid_button(
                                ui,
                                &format!("{}  Connect Active Lines", ph::ARROWS_MERGE),
                                pal.green_online,
                                action_h,
                            )
                            .on_hover_text(
                                "Complete Attended Transfer: connect Line One and Line Two together and leave the call",
                            )
                            .clicked()
                            {
                                self.show_transfer_keypad = false;
                                self.show_incall_transfer = false;
                                self.dispatch(UiCommand::AttendedTransfer {
                                    account_id: selected.account_id.clone(),
                                    call_id: selected.call_id.clone(),
                                    target_call_id: consult.call_id.clone(),
                                });
                            }
                        },
                    );
                } else {
                    ui.label(
                        RichText::new(
                            "Lines belong to different SIP accounts — end one line to transfer.",
                        )
                        .size(11.5)
                        .color(pal.fg_muted),
                    );
                }
            }
        });
    }

    fn render_incall_aec_dropdown(&mut self, ctx: &Context, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let menu_w = 228.0_f32;
        let screen = ctx.screen_rect();
        let anchor = self
            .incall_aec_pill_rect
            .map(|r| {
                let x = r
                    .left()
                    .clamp(12.0, (screen.right() - menu_w - 12.0).max(12.0));
                Pos2::new(x, r.bottom() + 5.0)
            })
            .unwrap_or_else(|| Pos2::new(14.0, 124.0));

        let aec_on = snap.preferences.audio.aec3_enabled;
        let cur_backend = snap.preferences.audio.aec_backend;
        let mut chosen_aec_action: Option<UiCommand> = None;

        let area_resp = egui::Area::new(Id::new("incall-aec-switcher-dropdown"))
            .order(Order::Foreground)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                ui.set_width(menu_w);
                Frame::new()
                    .fill(pal.bg_card)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(TOKENS.popover_radius))
                    .inner_margin(Margin::same(8))
                    .shadow(Shadow {
                        offset: [0, 6],
                        blur: 18,
                        spread: 0,
                        color: Color32::from_black_alpha(if pal.is_dark { 96 } else { 44 }),
                    })
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.label(
                            RichText::new("Echo Cancellation (AEC)")
                                .size(11.0)
                                .color(pal.fg_muted)
                                .strong(),
                        );
                        if render_aec_menu_item(ui, &pal, "Off (Clean Audio)", !aec_on) {
                            chosen_aec_action = Some(UiCommand::SetAecEnabled { enabled: false });
                        }
                        for backend in EchoCancellerBackend::ALL {
                            let is_sel = aec_on && cur_backend == backend;
                            if render_aec_menu_item(ui, &pal, backend.label(), is_sel) {
                                chosen_aec_action = Some(UiCommand::SetAecBackend { backend });
                            }
                        }
                        if aec_on {
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new(format!(
                                    "Delay: {} ms · ERLE: {:.1} dB",
                                    snap.aec_delay_ms, snap.aec_erle_db
                                ))
                                .monospace()
                                .size(10.5)
                                .color(pal.fg_muted),
                            );
                        }
                    });
            })
            .response;

        if let Some(cmd) = chosen_aec_action {
            self.dispatch(cmd);
            self.incall_aec_menu_open = false;
            return;
        }

        let esc_pressed = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let pointer_pressed = ctx.input(|i| i.pointer.primary_pressed());
        let pointer_pos = ctx.input(|i| i.pointer.interact_pos()).unwrap_or_default();
        let on_pill = self
            .incall_aec_pill_rect
            .is_some_and(|r| r.contains(pointer_pos));
        if esc_pressed || (pointer_pressed && !area_resp.rect.contains(pointer_pos) && !on_pill) {
            self.incall_aec_menu_open = false;
        }
    }

    fn render_incall_voice_popover(&mut self, ctx: &Context, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let screen = ctx.screen_rect();
        let menu_w = 296.0_f32.min((screen.width() - 24.0).max(240.0));
        let anchor = self
            .incall_voice_pill_rect
            .map(|r| {
                let x = r
                    .left()
                    .clamp(12.0, (screen.right() - menu_w - 12.0).max(12.0));
                Pos2::new(x, r.bottom() + 5.0)
            })
            .unwrap_or_else(|| Pos2::new(14.0, 124.0));

        let mut prefs = snap.preferences.clone();
        let mut prefs_changed = false;
        let mut dsp_cmd: Option<UiCommand> = None;

        let area_resp = egui::Area::new(Id::new("incall-voice-mixer-popover"))
            .order(Order::Foreground)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                ui.set_width(menu_w);
                Frame::new()
                    .fill(pal.bg_card)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(TOKENS.popover_radius))
                    .inner_margin(Margin::same(10))
                    .shadow(Shadow {
                        offset: [0, 6],
                        blur: 18,
                        spread: 0,
                        color: Color32::from_black_alpha(if pal.is_dark { 96 } else { 44 }),
                    })
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;

                        ui.label(
                            RichText::new("Microphone")
                                .size(11.0)
                                .color(pal.fg_muted)
                                .strong(),
                        );
                        prefs_changed |= super::settings_view::render_percentage_gain_slider(
                            ui,
                            &pal,
                            "incall_mic_gain_slider",
                            "Mic Gain",
                            &mut prefs.audio.mic_gain_db,
                            prefs.audio.mic_agc.is_active(),
                        );
                        let mut mic_agc = prefs.audio.mic_agc;
                        if render_dsp_level_menu_row(
                            ui,
                            &pal,
                            "incall_mic_agc_seg",
                            "Auto Gain (AGC)",
                            "Auto Mic Gain (Low +10 dB · Med +16 dB · High +24 dB) with residual-echo guard & limiter",
                            &mut mic_agc,
                        ) {
                            dsp_cmd = Some(UiCommand::SetMicAgc { level: mic_agc });
                        }
                        let mut mic_ns = prefs.audio.mic_noise_suppression;
                        if render_dsp_level_menu_row(
                            ui,
                            &pal,
                            "incall_mic_ns_seg",
                            "Noise Filter (DNR)",
                            "Spectral Noise Suppression (Low ~6 dB · Med ~12 dB · High ~21 dB)",
                            &mut mic_ns,
                        ) {
                            dsp_cmd = Some(UiCommand::SetMicNoiseSuppression { level: mic_ns });
                        }

                        ui.add_space(2.0);
                        let div_y = ui.cursor().top();
                        let div_rect = ui.available_rect_before_wrap();
                        ui.painter().line_segment(
                            [
                                Pos2::new(div_rect.left() + 2.0, div_y),
                                Pos2::new(div_rect.right() - 2.0, div_y),
                            ],
                            Stroke::new(1.0_f32, pal.border.gamma_multiply(0.7)),
                        );
                        ui.add_space(4.0);

                        ui.label(
                            RichText::new("Speakers")
                                .size(11.0)
                                .color(pal.fg_muted)
                                .strong(),
                        );
                        prefs_changed |= super::settings_view::render_percentage_gain_slider(
                            ui,
                            &pal,
                            "incall_spk_gain_slider",
                            "Speaker Gain",
                            &mut prefs.audio.speaker_gain_db,
                            false,
                        );
                        let mut spk_agc = prefs.audio.speaker_agc;
                        if render_dsp_level_menu_row(
                            ui,
                            &pal,
                            "incall_spk_agc_seg",
                            "Auto Level (ALC)",
                            "Incoming Speaker Normalization + Limiter (Low +10 dB · Med +16 dB · High +22 dB)",
                            &mut spk_agc,
                        ) {
                            dsp_cmd = Some(UiCommand::SetSpeakerAgc { level: spk_agc });
                        }
                    });
            })
            .response;

        if prefs_changed {
            self.dispatch(UiCommand::UpdatePreferences { preferences: prefs });
            return;
        }
        if let Some(cmd) = dsp_cmd {
            self.dispatch(cmd);
            return;
        }

        let esc_pressed = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let pointer_pressed = ctx.input(|i| i.pointer.primary_pressed());
        let pointer_pos = ctx.input(|i| i.pointer.interact_pos()).unwrap_or_default();
        let on_pill = self
            .incall_voice_pill_rect
            .is_some_and(|r| r.contains(pointer_pos));
        if esc_pressed || (pointer_pressed && !area_resp.rect.contains(pointer_pos) && !on_pill) {
            self.incall_voice_menu_open = false;
        }
    }

    fn render_incoming_card(&mut self, ui: &mut Ui, call: &ActiveCallLine) {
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
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::symmetric(12, 4))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "Incoming Call · {}",
                                truncate_with_dots(&call.account_label, 20)
                            ))
                            .size(12.0)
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

pub(super) fn compute_post_call_duration_secs(state: TerminalCallState) -> f32 {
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

#[allow(clippy::type_complexity)]
fn resolve_call_security_badges<'a>(
    call: &ActiveCallLine,
    pal: &GnomeYaruPalette,
) -> (
    &'static str,
    &'static str,
    Color32,
    String,
    &'static str,
    &'a str,
    Color32,
    String,
) {
    let (sig_icon, sig_label, sig_col, sig_tip) = match call.signaling_transport {
        SipTransportKind::Tls => (
            ph::LOCK_KEY,
            "TLS",
            pal.green_online,
            "Signaling channel encrypted (SIP over TLS)".to_string(),
        ),
        SipTransportKind::Udp | SipTransportKind::Tcp => {
            let tr = call.signaling_transport.label();
            (
                ph::LOCK_SIMPLE_OPEN,
                tr,
                pal.red_danger,
                format!(
                    "Signaling channel is NOT encrypted (cleartext SIP over {tr}). Enable TLS in Account Settings."
                ),
            )
        }
    };

    let media_pending = call.negotiated_codec.is_none()
        && matches!(
            call.phase,
            CallLinePhase::Dialing | CallLinePhase::Ringing | CallLinePhase::Incoming
        );
    let (media_icon, media_label, media_col, media_tip) = if call.srtp_active {
        let tip = if call.signaling_transport == SipTransportKind::Tls {
            "Media channel encrypted (SDES-SRTP)".to_string()
        } else {
            format!(
                "Media encrypted (SDES-SRTP), but key exchange used unencrypted {} signaling (Lab mode). Enable TLS in Account Settings.",
                call.signaling_transport.label()
            )
        };
        (ph::SHIELD_CHECK, "SRTP", pal.green_online, tip)
    } else if media_pending && call.configured_srtp != SrtpPolicy::Disabled {
        (
            ph::SHIELD,
            "SRTP…",
            pal.amber_warn,
            "Negotiating SDES-SRTP media encryption…".to_string(),
        )
    } else if call.configured_srtp != SrtpPolicy::Disabled {
        (
            ph::SHIELD_SLASH,
            "RTP !",
            pal.red_danger,
            "Account has SRTP configured, but remote peer negotiated unencrypted RTP! Set SRTP to 'Req' in Account Settings to block unencrypted calls.".to_string(),
        )
    } else {
        (
            ph::SHIELD_SLASH,
            "RTP",
            pal.red_danger,
            "Media channel is NOT encrypted (Plain RTP). Enable SRTP in Account Settings."
                .to_string(),
        )
    };

    (
        sig_icon,
        sig_label,
        sig_col,
        sig_tip,
        media_icon,
        media_label,
        media_col,
        media_tip,
    )
}

/// Unified dropdown pill button for Echo Cancellation (`[ AEC: <Engine> ▾ ]` / `[ AEC: Off ▾ ]`).
fn render_aec_dropdown_pill(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    aec_on: bool,
    backend: EchoCancellerBackend,
    menu_open: bool,
    delay_ms: u16,
    erle_db: f32,
) -> (egui::Rect, bool) {
    use egui::emath::GuiRounding as _;

    let label = if aec_on {
        format!("AEC: {}", backend.short_badge())
    } else {
        "AEC: Off".to_string()
    };
    let active = aec_on || menu_open;
    let fg_col = if aec_on {
        pal.accent_yaru
    } else if menu_open {
        pal.fg_primary
    } else {
        pal.fg_muted
    };
    let chevron = if menu_open {
        ph::CARET_UP
    } else {
        ph::CARET_DOWN
    };
    let lbl_galley = ui.fonts(|f| f.layout_no_wrap(label, FontId::proportional(11.5), fg_col));
    let chev_galley = ui.fonts(|f| {
        f.layout_no_wrap(
            chevron.to_string(),
            FontId::proportional(10.5),
            if aec_on {
                pal.accent_yaru
            } else {
                pal.fg_muted
            },
        )
    });
    let w = (lbl_galley.size().x + chev_galley.size().x + 22.0).clamp(78.0, 124.0);
    let h = 26.0_f32;
    let tip = if aec_on {
        format!(
            "Echo Cancellation: {} (Delay {delay_ms} ms · ERLE {erle_db:.1} dB) — click to switch",
            backend.label()
        )
    } else {
        "Echo Cancellation is Off — click to enable or choose engine".to_string()
    };
    let (raw_rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::CLICK);
    let resp = resp
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tip);
    let ppp = ui.painter().pixels_per_point();
    let rect = raw_rect.round_to_pixels(ppp);

    let base_fill = if active {
        tint_surface(
            pal.bg_card,
            pal.accent_yaru,
            if pal.is_dark { 0.20 } else { 0.10 },
        )
    } else {
        pal.bg_card
    };
    let fill = if resp.hovered() {
        tint_surface(base_fill, pal.accent_yaru, 0.12)
    } else {
        base_fill
    };
    let border_col = if active {
        pal.accent_yaru
    } else if resp.hovered() {
        tint_surface(pal.border, pal.accent_yaru, 0.55)
    } else {
        pal.border
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(9),
        fill,
        Stroke::new(1.0_f32, border_col),
        StrokeKind::Inside,
    );

    let cy = rect.center().y;
    ui.painter().galley(
        Pos2::new(rect.left() + 9.0, cy - lbl_galley.size().y * 0.5),
        lbl_galley,
        fg_col,
    );
    ui.painter().galley(
        Pos2::new(
            rect.right() - 8.0 - chev_galley.size().x,
            cy - chev_galley.size().y * 0.5,
        ),
        chev_galley,
        if aec_on {
            pal.accent_yaru
        } else {
            pal.fg_muted
        },
    );

    (rect, resp.clicked())
}

fn paint_codec_chip(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    codec_label: &str,
    accent: Color32,
    tooltip: &str,
) {
    use egui::emath::GuiRounding as _;

    let galley =
        ui.fonts(|f| f.layout_no_wrap(codec_label.to_string(), FontId::monospace(10.5), accent));
    let chip_w = (galley.size().x + 14.0).max(42.0);
    let chip_h = 21.0;
    let (raw_rect, resp) = ui.allocate_exact_size(Vec2::new(chip_w, chip_h), Sense::hover());
    let ppp = ui.painter().pixels_per_point();
    let rect = raw_rect.round_to_pixels(ppp);
    let bg = tint_surface(pal.bg_card, accent, if pal.is_dark { 0.20 } else { 0.10 });
    let border = tint_surface(pal.border, accent, 0.50);
    ui.painter().rect(
        rect,
        CornerRadius::same(7),
        bg,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    ui.painter().galley(
        Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        accent,
    );
    let _ = resp.on_hover_text(tooltip);
}

fn render_aec_menu_item(ui: &mut Ui, pal: &GnomeYaruPalette, label: &str, selected: bool) -> bool {
    let w = ui.available_width();
    let h = 30.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::CLICK);
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let hovered = resp.hovered();

    if selected {
        let fill = tint_surface(
            pal.bg_card,
            pal.accent_yaru,
            if pal.is_dark { 0.22 } else { 0.11 },
        );
        ui.painter().rect(
            rect,
            CornerRadius::same(8),
            fill,
            Stroke::new(1.0_f32, tint_surface(pal.border, pal.accent_yaru, 0.50)),
            StrokeKind::Inside,
        );
    } else if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(8), pal.bg_subtle);
    }

    let text_col = if selected {
        pal.accent_yaru
    } else {
        pal.fg_primary
    };
    ui.painter().text(
        Pos2::new(rect.left() + 9.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.5),
        text_col,
    );
    if selected {
        ui.painter().text(
            Pos2::new(rect.right() - 9.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            ph::CHECK,
            FontId::proportional(12.5),
            pal.accent_yaru,
        );
    }

    resp.clicked()
}

/// Dedicated dropdown pill `[ 🎚 AGC · DNR · ALC ▾ ]` highlighting active DSP modules individually.
fn render_voice_enhancers_pill(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    mic_agc: bmphone_core::VoiceDspLevel,
    mic_ns: bmphone_core::VoiceDspLevel,
    speaker_agc: bmphone_core::VoiceDspLevel,
    menu_open: bool,
) -> (egui::Rect, bool) {
    use egui::emath::GuiRounding as _;

    let any_on = mic_agc.is_active() || mic_ns.is_active() || speaker_agc.is_active();
    let active = any_on || menu_open;
    let muted_off = pal.fg_muted.gamma_multiply(0.62);
    let dot_col = pal.fg_muted.gamma_multiply(0.45);
    let main_icon_col = if active {
        pal.accent_yaru
    } else {
        pal.fg_muted
    };
    let chev = if menu_open {
        ph::CARET_UP
    } else {
        ph::CARET_DOWN
    };

    let font_badge = FontId::proportional(11.0);
    let font_sep = FontId::proportional(11.0);
    let icon_g = ui.fonts(|f| {
        f.layout_no_wrap(
            ph::FADERS_HORIZONTAL.to_string(),
            FontId::proportional(11.5),
            main_icon_col,
        )
    });
    let agc_col = if mic_agc.is_active() {
        pal.accent_yaru
    } else {
        muted_off
    };
    let dnr_col = if mic_ns.is_active() {
        pal.accent_yaru
    } else {
        muted_off
    };
    let alc_col = if speaker_agc.is_active() {
        pal.accent_yaru
    } else {
        muted_off
    };
    let agc_g = ui.fonts(|f| f.layout_no_wrap("AGC".to_string(), font_badge.clone(), agc_col));
    let sep1_g = ui.fonts(|f| f.layout_no_wrap("·".to_string(), font_sep.clone(), dot_col));
    let dnr_g = ui.fonts(|f| f.layout_no_wrap("DNR".to_string(), font_badge.clone(), dnr_col));
    let sep2_g = ui.fonts(|f| f.layout_no_wrap("·".to_string(), font_sep, dot_col));
    let alc_g = ui.fonts(|f| f.layout_no_wrap("ALC".to_string(), font_badge, alc_col));
    let chev_g = ui.fonts(|f| {
        f.layout_no_wrap(
            chev.to_string(),
            FontId::proportional(10.5),
            if any_on {
                pal.accent_yaru
            } else {
                pal.fg_muted
            },
        )
    });

    let content_w = icon_g.size().x
        + 5.0
        + agc_g.size().x
        + 3.0
        + sep1_g.size().x
        + 3.0
        + dnr_g.size().x
        + 3.0
        + sep2_g.size().x
        + 3.0
        + alc_g.size().x
        + 6.0
        + chev_g.size().x;
    let w = (content_w + 18.0).max(122.0);
    let h = 26.0_f32;
    let tip = format!(
        "Voice Enhancers — AGC: {} · DNR: {} · ALC: {} (click to adjust)",
        mic_agc.short_label(),
        mic_ns.short_label(),
        speaker_agc.short_label()
    );

    let (raw_rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::CLICK);
    let resp = resp
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tip);
    let ppp = ui.painter().pixels_per_point();
    let rect = raw_rect.round_to_pixels(ppp);

    let base_fill = if active {
        tint_surface(
            pal.bg_card,
            pal.accent_yaru,
            if pal.is_dark { 0.20 } else { 0.10 },
        )
    } else {
        pal.bg_card
    };
    let fill = if resp.hovered() {
        tint_surface(base_fill, pal.accent_yaru, 0.12)
    } else {
        base_fill
    };
    let border_col = if active {
        pal.accent_yaru
    } else if resp.hovered() {
        tint_surface(pal.border, pal.accent_yaru, 0.55)
    } else {
        pal.border
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(9),
        fill,
        Stroke::new(1.0_f32, border_col),
        StrokeKind::Inside,
    );

    let cy = rect.center().y;
    let mut x = rect.left() + 9.0;
    for (galley, col, gap_after) in [
        (icon_g, main_icon_col, 5.0),
        (agc_g, agc_col, 3.0),
        (sep1_g, dot_col, 3.0),
        (dnr_g, dnr_col, 3.0),
        (sep2_g, dot_col, 3.0),
        (alc_g, alc_col, 6.0),
    ] {
        let gw = galley.size().x;
        let gh = galley.size().y;
        ui.painter()
            .galley(Pos2::new(x, cy - gh * 0.5), galley, col);
        x += gw + gap_after;
    }
    let chev_w = chev_g.size().x;
    let chev_h = chev_g.size().y;
    ui.painter().galley(
        Pos2::new(rect.right() - 8.0 - chev_w, cy - chev_h * 0.5),
        chev_g,
        if any_on {
            pal.accent_yaru
        } else {
            pal.fg_muted
        },
    );

    (rect, resp.clicked())
}

fn render_dsp_level_menu_row(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    id_salt: &str,
    label: &str,
    tooltip: &str,
    current: &mut bmphone_core::VoiceDspLevel,
) -> bool {
    let w = ui.available_width();
    let h = 28.0_f32;
    let (_, row_rect) = ui.allocate_space(Vec2::new(w, h));
    let label_w = 104.0_f32;

    let lbl_rect = egui::Rect::from_min_size(row_rect.min, Vec2::new(label_w, h));
    let lbl_resp = ui.interact(lbl_rect, ui.id().with((id_salt, "lbl")), Sense::hover());
    let _ = lbl_resp.on_hover_text(tooltip);

    let text_col = if current.is_active() {
        pal.fg_primary
    } else {
        pal.fg_muted
    };
    ui.painter().text(
        Pos2::new(lbl_rect.left() + 4.0, lbl_rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(11.8),
        text_col,
    );

    let track_rect = egui::Rect::from_min_max(
        Pos2::new(row_rect.left() + label_w + 4.0, row_rect.top()),
        row_rect.max,
    );
    let opts = [
        (bmphone_core::VoiceDspLevel::Off, "Off"),
        (bmphone_core::VoiceDspLevel::Low, "Low"),
        (bmphone_core::VoiceDspLevel::Medium, "Med"),
        (bmphone_core::VoiceDspLevel::High, "High"),
    ];
    paint_segmented_track(ui, pal, id_salt, track_rect, 8, 6, 11.0, &opts, current)
}

fn security_chip_width(ui: &Ui, icon: &str, label: &str) -> f32 {
    let text = format!("{icon} {label}");
    let galley = ui.fonts(|f| f.layout_no_wrap(text, FontId::proportional(11.0), Color32::WHITE));
    (galley.size().x + 12.0).max(46.0)
}

fn paint_security_chip(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    icon: &str,
    label: &str,
    accent: Color32,
    tooltip: &str,
) {
    use egui::emath::GuiRounding as _;

    let text = format!("{icon} {label}");
    let galley = ui.fonts(|f| f.layout_no_wrap(text, FontId::proportional(11.0), accent));
    let chip_w = (galley.size().x + 12.0).max(46.0);
    let chip_h = 21.0;
    let (raw_rect, resp) = ui.allocate_exact_size(Vec2::new(chip_w, chip_h), Sense::hover());
    let ppp = ui.painter().pixels_per_point();
    let rect = raw_rect.round_to_pixels(ppp);
    let bg = tint_surface(pal.bg_card, accent, if pal.is_dark { 0.22 } else { 0.12 });
    let border = tint_surface(pal.border, accent, 0.55);
    ui.painter().rect(
        rect,
        CornerRadius::same(7),
        bg,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
    ui.painter().galley(
        Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        accent,
    );
    let _ = resp.on_hover_text(tooltip);
}

fn format_call_elapsed_mmss(call: &ActiveCallLine) -> String {
    call.connected_at_epoch_ms
        .map(|conn| {
            let secs = now_ms().saturating_sub(conn) / 1_000;
            format!("{:02}:{:02}", secs / 60, secs % 60)
        })
        .unwrap_or_else(|| "00:00".to_string())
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
