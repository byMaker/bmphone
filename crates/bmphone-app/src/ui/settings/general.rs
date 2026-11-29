//! MODULE_CONTRACT: `Settings -> General` view (`Appearance`, `Desktop Behavior & Scale`, `Voice Visualizer`, and `Contacts Directory` sort order).
//! INVARIANTS: `#![forbid(unsafe_code)]`; enforces discrete `UI_SCALE_STEPS_PCT` (`90%..180%`) and standardized `card_frame` / `inline_pill_selector` geometry.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    AppStateSnapshot, ContactSortOrder, ThemePreference, UiCommand, MAX_UI_SCALE, MIN_UI_SCALE,
    UI_SCALE_STEPS_PCT,
};
use egui::{RichText, ScrollArea, Ui};

use crate::components::{card_frame, inline_pill_selector, labeled_control_row, section_header};
use crate::theme::TOKENS;
use crate::ui::BmphoneApp;

impl BmphoneApp {
    pub(super) fn render_settings_general(&mut self, ui: &mut Ui, snap: &AppStateSnapshot) {
        let pal = self.palette;
        let mut prefs = (*snap.preferences).clone();
        let mut changed = false;

        ScrollArea::vertical()
            .id_salt("settings-general-scroll")
            .show(ui, |ui| {
                card_frame(&pal).show(ui, |ui| {
                    section_header(ui, &pal, "Appearance", TOKENS.font_body, 22.0, |_ui| {});
                    changed |= inline_pill_selector(
                        ui,
                        &pal,
                        "theme_preference_toggle",
                        "Theme",
                        &[
                            (ThemePreference::Auto, "Auto"),
                            (ThemePreference::Light, "Light"),
                            (ThemePreference::Dark, "Dark"),
                        ],
                        &mut prefs.theme_preference,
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
                        "Contacts Directory",
                        TOKENS.font_body,
                        22.0,
                        |_ui| {},
                    );
                    changed |= inline_pill_selector(
                        ui,
                        &pal,
                        "contact_sort_order_toggle",
                        "Sort Contacts",
                        &[
                            (ContactSortOrder::ByName, "Name (A–Z)"),
                            (ContactSortOrder::ByExtension, "Extension"),
                        ],
                        &mut prefs.contact_sort_order,
                    );
                });
            });

        if changed {
            self.dispatch(UiCommand::UpdatePreferences { preferences: prefs });
            ui.ctx().request_repaint();
        }
    }
}
