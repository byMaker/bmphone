//! MODULE_CONTRACT: On-demand `#` dialpad view (`render_dialpad_tab`) with DTMF sidetone feedback.
//! INVARIANTS: `#![forbid(unsafe_code)]`; uses standardized `styled_input_with`, `circle_icon_button`, `outline_pill_button`, and `solid_button` components.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{AppStateSnapshot, UiCommand, MAX_SIP_TARGET_CHARS};
use egui::Ui;
use egui_phosphor::regular as ph;

use crate::components::{
    circle_icon_button, outline_pill_button, paint_backspace_icon, solid_button_enabled,
    styled_input_clearable_max,
};
use crate::theme::TOKENS;
use crate::ui::BmphoneApp;

impl BmphoneApp {
    pub(super) fn render_dialpad_tab(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        ui.horizontal(|ui| {
            let gap = ui.spacing().item_spacing.x;
            let inp_w = (ui.available_width() - TOKENS.input_height - gap - 2.0).max(130.0);
            styled_input_clearable_max(
                ui,
                &pal,
                &mut self.dialpad_input,
                "Number or SIP URI",
                true,
                inp_w,
                MAX_SIP_TARGET_CHARS,
            );
            if circle_icon_button(ui, &pal, TOKENS.input_height, false, |p, c, col| {
                paint_backspace_icon(p, c, 17.0, col);
            })
            .on_hover_text("Backspace")
            .clicked()
            {
                self.dialpad_input.pop();
            }
        });

        ui.add_space(8.0);
        let rows = [
            ['1', '2', '3'],
            ['4', '5', '6'],
            ['7', '8', '9'],
            ['*', '0', '#'],
        ];
        for row in rows {
            ui.columns(3, |cols| {
                for (i, ch) in row.into_iter().enumerate() {
                    if outline_pill_button(
                        &mut cols[i],
                        &pal,
                        &ch.to_string(),
                        false,
                        TOKENS.dialpad_key_height,
                    )
                    .clicked()
                    {
                        if self.dialpad_input.chars().count() < MAX_SIP_TARGET_CHARS {
                            self.dialpad_input.push(ch);
                        }
                        self.dispatch(UiCommand::PlayDtmfFeedback { digit: ch });
                    }
                }
            });
            ui.add_space(3.0);
        }

        ui.add_space(8.0);
        let active_lines = snap.active_calls.len();
        let has_input = !self.dialpad_input.trim().is_empty();
        let can_dial = active_lines < 2 && has_input;
        let call_label = match active_lines {
            0 => format!("{}  Call", ph::PHONE),
            1 => format!("{}  Call (2nd Line)", ph::PHONE_CALL),
            _ => format!("{}  2 Lines Active (Max)", ph::PROHIBIT),
        };
        if solid_button_enabled(
            ui,
            &pal,
            &call_label,
            pal.green_online,
            TOKENS.cta_height,
            can_dial,
        )
        .clicked()
            && can_dial
        {
            let target = self.dialpad_input.trim().to_string();
            self.dismiss_call_overlay = false;
            self.dispatch(UiCommand::Dial {
                account_id: None,
                target,
            });
        }
    }
}
