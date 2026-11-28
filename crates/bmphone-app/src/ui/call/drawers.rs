//! MODULE_CONTRACT: Bottom-docked in-call ITU-T Q.23 DTMF keypad drawer (`render_incall_dtmf_drawer`), Blind/Attended Transfer drawer (`render_incall_transfer_drawer`), and shared compact 3x4 keypad grid.
//! INVARIANTS: `#![forbid(unsafe_code)]`; shares `render_compact_3x4_keypad` across DTMF sending and transfer target dialing so button sizing and layout never diverge.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{ActiveCallLine, AppStateSnapshot, UiCommand, MAX_SIP_TARGET_CHARS};
use egui::{Align, Layout, RichText, Ui, Vec2};
use egui_phosphor::regular as ph;

use crate::components::{
    outline_icon_button, outline_pill_button, solid_button, solid_button_enabled,
    styled_input_clearable,
};
use crate::theme::{GnomeYaruPalette, TOKENS};
use crate::ui::BmphoneApp;

impl BmphoneApp {
    pub(super) fn render_incall_dtmf_drawer(
        &mut self,
        ui: &mut Ui,
        pal: &GnomeYaruPalette,
        selected: &ActiveCallLine,
        full_w: f32,
    ) {
        ui.add_space(4.0);
        let pad_w = full_w.min(234.0);
        if let Some(ch) = render_compact_3x4_keypad(ui, pal, pad_w) {
            self.dispatch(UiCommand::SendDtmf {
                account_id: selected.account_id.clone(),
                call_id: selected.call_id.clone(),
                digit: ch,
            });
        }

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
                                .size(TOKENS.font_label)
                                .color(pal.accent_yaru)
                                .strong(),
                        )
                        .truncate(),
                    );
                },
            );
        }
    }

    pub(super) fn render_incall_transfer_drawer(
        &mut self,
        ui: &mut Ui,
        pal: &GnomeYaruPalette,
        snap: &AppStateSnapshot,
        selected: &ActiveCallLine,
        full_w: f32,
    ) {
        ui.add_space(4.0);
        let has_second_line = snap.active_calls.len() >= 2;
        let same_account_consult = snap
            .active_calls
            .iter()
            .find(|c| c.account_id == selected.account_id && c.call_id != selected.call_id);

        if !has_second_line {
            let has_target = !self.incall.transfer_target.trim().is_empty();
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
                            pal,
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
                            pal,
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
                    let input_w = (full_w - btn_sz * extra_btns - gap * extra_btns).max(110.0);

                    let inp_resp = styled_input_clearable(
                        ui,
                        pal,
                        &mut self.incall.transfer_target,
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
                        && outline_icon_button(ui, pal, ph::BACKSPACE, btn_sz, false, false)
                            .on_hover_text("Backspace")
                            .clicked()
                    {
                        self.incall.transfer_target.pop();
                    }

                    if outline_icon_button(
                        ui,
                        pal,
                        ph::HASH,
                        btn_sz,
                        self.incall.show_transfer_keypad,
                        false,
                    )
                    .on_hover_text("Toggle compact keypad to dial transfer number")
                    .clicked()
                    {
                        self.incall.show_transfer_keypad = !self.incall.show_transfer_keypad;
                    }
                },
            );

            if self.incall.show_transfer_keypad {
                ui.add_space(4.0);
                if let Some(ch) = render_compact_3x4_keypad(ui, pal, full_w.min(234.0)) {
                    if self.incall.transfer_target.chars().count() < MAX_SIP_TARGET_CHARS {
                        self.incall.transfer_target.push(ch);
                    }
                    self.dispatch(UiCommand::PlayDtmfFeedback { digit: ch });
                }
            }

            if trigger_consult {
                let target = self.incall.transfer_target.trim().to_string();
                self.incall.show_transfer_keypad = false;
                self.dispatch(UiCommand::Dial {
                    account_id: Some(selected.account_id.clone()),
                    target,
                });
            } else if trigger_blind {
                let target = self.incall.transfer_target.trim().to_string();
                self.incall.show_transfer_keypad = false;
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
                        self.incall.show_transfer_keypad = false;
                        self.incall.show_transfer = false;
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
                RichText::new("Lines belong to different SIP accounts — end one line to transfer.")
                    .size(TOKENS.font_tiny)
                    .color(pal.fg_muted),
            );
        }
    }
}

fn render_compact_3x4_keypad(ui: &mut Ui, pal: &GnomeYaruPalette, pad_w: f32) -> Option<char> {
    let row_h = 28.0;
    let row_gap = 4.0;
    let keypad_h = row_h * 4.0 + row_gap * 3.0;
    let mut pressed = None;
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
                        if outline_pill_button(&mut cols[i], pal, &ch.to_string(), false, row_h)
                            .clicked()
                        {
                            pressed = Some(ch);
                        }
                    }
                });
            }
        },
    );
    pressed
}
