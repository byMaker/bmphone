//! MODULE_CONTRACT: Multi-line active call view (`render_call_view`, up to 2 concurrent lines), incoming call card (`render_incoming_card`), and post-call outcome activity screen (`render_post_call_activity`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; call identity, timer, and codec metadata sit at the top, and bottom controls (`End Active Call`, 4-button dock, and DTMF/Transfer drawers) are pinned flush to the bottom.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    truncate_with_dots, ActiveCallLine, AppStateSnapshot, CallDirectionRecord, CallLinePhase,
    LastCallOutcome, TerminalCallState, UiCommand, MAX_SIP_TARGET_CHARS,
};
use egui::{
    Align, Color32, Context, CornerRadius, CursorIcon, Frame, Layout, Margin, RichText, Sense,
    Stroke, StrokeKind, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::{
    card_frame, icon_badge, outline_icon_button, outline_pill_button, outline_pill_sized,
    solid_button, solid_button_enabled, solid_button_sized, styled_input_clearable,
};
use crate::theme::TOKENS;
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

        // Top Call Details Header: Row 1 = Peer identity on left + AEC toggle on right
        ui.horizontal(|ui| {
            let name = truncate_with_dots(
                selected
                    .peer_display
                    .as_deref()
                    .unwrap_or(&selected.peer_target),
                24,
            );
            let identity_max_w = (ui.available_width() - 158.0).max(96.0);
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
                ui.spacing_mut().item_spacing.x = 6.0;
                let aec_on = snap.preferences.audio.aec3_enabled;
                let backend = snap.preferences.audio.aec_backend;
                let aec_label = if aec_on {
                    format!("AEC: {}", backend.short_badge())
                } else {
                    "AEC: OFF".to_string()
                };
                let aec_tip = if aec_on {
                    format!(
                        "{} · Delay {} ms · ERLE {:.1} dB (click to turn off)",
                        backend.label(),
                        snap.aec_delay_ms,
                        snap.aec_erle_db
                    )
                } else {
                    format!(
                        "Echo cancellation is OFF (click to enable {})",
                        backend.label()
                    )
                };
                if outline_pill_sized(
                    ui,
                    &pal,
                    &aec_label,
                    aec_on,
                    Vec2::new(88.0, TOKENS.chip_height),
                    11.5,
                )
                .on_hover_text(aec_tip)
                .clicked()
                {
                    self.dispatch(UiCommand::SetAecEnabled { enabled: !aec_on });
                }

                if snap.aec_dump.is_recording {
                    let secs = snap.aec_dump.recorded_ms / 1_000;
                    let dump_lbl = format!("{} {:02}:{:02}", ph::STOP_CIRCLE, secs / 60, secs % 60);
                    if solid_button_sized(
                        ui,
                        &dump_lbl,
                        pal.red_danger,
                        Vec2::new(72.0, TOKENS.chip_height),
                    )
                    .on_hover_text(
                        "Stop & save current 4-WAV AEC dump stack (click again to start next stack)",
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
                        Vec2::new(68.0, TOKENS.chip_height),
                        11.5,
                    )
                    .on_hover_text("Record synchronized 4-WAV AEC dump stack into artifacts/aec-dump/")
                    .clicked()
                    {
                        self.dispatch(UiCommand::StartAecDump);
                    }
                }
            });
        });

        // Top Call Details Header: Row 2 = Live Timer · Account · Codec [· SRTP] [· DTMF]
        ui.horizontal(|ui| {
            let timer_text = format_call_timer(selected);
            let timer_col = match selected.phase {
                CallLinePhase::Dialing => pal.accent_yaru,
                CallLinePhase::Ringing => pal.green_online,
                CallLinePhase::EarlyMedia => pal.blue_peer,
                CallLinePhase::OnHold { .. } => pal.amber_warn,
                CallLinePhase::Incoming | CallLinePhase::Active => pal.fg_primary,
            };
            ui.label(
                RichText::new(timer_text)
                    .monospace()
                    .size(TOKENS.font_timer)
                    .color(timer_col)
                    .strong(),
            );

            let codec_str = selected
                .negotiated_codec
                .as_deref()
                .unwrap_or("Negotiating");
            let sec_str = if selected.srtp_active { " · SRTP" } else { "" };
            let meta = format!(
                "· {} · {codec_str}{sec_str}",
                truncate_with_dots(&selected.account_label, 18)
            );
            ui.add(
                egui::Label::new(
                    RichText::new(meta)
                        .size(TOKENS.font_sub)
                        .color(pal.fg_muted),
                )
                .truncate(),
            );
        });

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
                            RichText::new(format!(
                                "Incoming Call · {}",
                                truncate_with_dots(&call.account_label, 20)
                            ))
                            .size(12.0)
                            .color(pal.fg_muted),
                        );
                    });

                ui.add_space(18.0);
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
