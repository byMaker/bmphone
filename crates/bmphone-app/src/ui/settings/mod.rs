//! MODULE_CONTRACT: Settings sub-tab router (`Accounts | Audio | General | Logs | About`), section cross-fade transitions, and shared editor group headers.
//! INVARIANTS: `#![forbid(unsafe_code)]`; stops active ringtone preview when navigating away from `Settings -> Audio` and clears transient audio help popovers on section switches.
//! SAFETY_AND_RT: Pure immediate-mode UI routing; dispatches typed `UiCommand` intents.

mod about;
mod accounts;
mod audio;
mod general;
mod logs;

use std::time::Instant;

use bmphone_core::{AppStateSnapshot, UiCommand};
use egui::{Context, RichText, Ui};

use crate::components::segmented_tabs;
use crate::theme::{GnomeYaruPalette, TOKENS};
use crate::ui::{compute_section_fade, ActivePopover, BmphoneApp, SettingsSection};

impl BmphoneApp {
    pub(super) fn render_settings_tab(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        snap: &AppStateSnapshot,
    ) {
        segmented_tabs(
            ui,
            &self.palette,
            "settings_sections",
            &[
                (SettingsSection::Accounts, "Accounts"),
                (SettingsSection::Audio, "Audio"),
                (SettingsSection::General, "General"),
                (SettingsSection::Logs, "Logs"),
                (SettingsSection::About, "About"),
            ],
            &mut self.settings_section,
        );
        ui.add_space(TOKENS.section_gap);

        if self.settings_section != self.last_settings_section {
            if self.last_settings_section == SettingsSection::Audio && snap.tone_playing {
                self.dispatch(UiCommand::StopAudioPreview);
            }
            if matches!(self.active_popover, Some(ActivePopover::AudioHelp(..))) {
                self.active_popover = None;
            }
            self.last_settings_section = self.settings_section;
            self.settings_fade_start = Some(Instant::now());
        }
        let sec_alpha = compute_section_fade(ctx, &mut self.settings_fade_start);
        ui.scope(|ui| {
            ui.set_opacity(sec_alpha);
            match self.settings_section {
                SettingsSection::Accounts => self.render_settings_accounts(ui, snap),
                SettingsSection::Audio => self.render_settings_audio(ui, ctx, snap),
                SettingsSection::General => self.render_settings_general(ui, snap),
                SettingsSection::Logs => self.render_settings_logs(ui, ctx, snap),
                SettingsSection::About => self.render_settings_about(ui, ctx),
            }
        });
    }
}

pub(super) fn render_editor_group_header(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    title: &str,
    first: bool,
) {
    if !first {
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(2.0);
    }
    ui.label(
        RichText::new(title)
            .size(TOKENS.font_tiny)
            .color(pal.fg_muted)
            .strong(),
    );
}
