//! MODULE_CONTRACT: `Settings -> Audio` device pickers (`Microphone`, `Speakers`), live VU & 3s mic test, `Voice Clarity & Ringtone` 2-row custom/preset ringtone selector, and contextual `(?)` DSP help popovers.
//! INVARIANTS: `#![forbid(unsafe_code)]`; custom ringtone selection & decoding runs asynchronously off the UI thread (`spawn_custom_ringtone_picker_and_decode`); `Ringtone` uses a 2-row header + full-width `ComboBox` layout preventing horizontal overflow.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    find_ringtone_preset, is_system_default_alias, spawn_custom_ringtone_picker_and_decode,
    truncate_with_dots, AppStateSnapshot, AudioDeviceItem, MicTestPhase, UiCommand,
    CUSTOM_RINGTONE_ID, RINGTONE_PRESETS,
};
use egui::{
    Align, Align2, Context, CornerRadius, CursorIcon, FontId, Id, Layout, Pos2, Rect, RichText,
    ScrollArea, Sense, Stroke, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::{
    anchored_popover, card_frame, circle_icon_button, outline_button_sized, outline_icon_button,
    outline_icon_button_enabled, paint_close_x, paint_segmented_track, percentage_gain_slider,
    section_header, COMPACT_INPUT_HEIGHT,
};
use crate::theme::{ControlSize, GnomeYaruPalette, TOKENS};
use crate::ui::{ActivePopover, AudioHelpTopic, BmphoneApp};

impl BmphoneApp {
    pub(super) fn render_settings_audio(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        snap: &AppStateSnapshot,
    ) {
        let pal = self.palette;
        let mut prefs = (*snap.preferences).clone();
        let mut changed = false;
        let dsp_opts = [
            (bmphone_core::VoiceDspLevel::Off, "Off"),
            (bmphone_core::VoiceDspLevel::Low, "Low"),
            (bmphone_core::VoiceDspLevel::Medium, "Med"),
            (bmphone_core::VoiceDspLevel::High, "High"),
        ];

        ScrollArea::vertical()
            .id_salt("settings-audio-scroll")
            .show(ui, |ui| {
                card_frame(&pal).show(ui, |ui| {
                    let mut refresh_devices = false;
                    let mut start_mic_test = false;
                    let mic_btn_label = match snap.mic_test_phase {
                        MicTestPhase::Idle => format!("{} Test (3s)", ph::MICROPHONE),
                        MicTestPhase::Recording { remaining_ms } => {
                            format!(
                                "{} Rec {:.1}s…",
                                ph::MICROPHONE,
                                (remaining_ms as f32) / 1000.0
                            )
                        }
                        MicTestPhase::PlayingBack { remaining_ms } => {
                            format!("{} Play {:.1}s…", ph::PLAY, (remaining_ms as f32) / 1000.0)
                        }
                    };
                    let mic_testing = snap.mic_test_phase != MicTestPhase::Idle;

                    section_header(ui, &pal, "Microphone", TOKENS.font_body, 28.0, |ui| {
                        if outline_icon_button(ui, &pal, ph::ARROWS_CLOCKWISE, 28.0, false, false)
                            .on_hover_text("Refresh audio devices")
                            .clicked()
                        {
                            refresh_devices = true;
                        }
                        if outline_button_sized(
                            ui,
                            &pal,
                            &mic_btn_label,
                            mic_testing,
                            98.0,
                            ControlSize::Sm,
                        )
                        .on_hover_text("Record 3 seconds of microphone audio and play it back")
                        .clicked()
                        {
                            start_mic_test = true;
                        }
                    });
                    if refresh_devices {
                        self.dispatch(UiCommand::RefreshAudioDevices);
                    }
                    if start_mic_test {
                        self.dispatch(UiCommand::StartMicEchoTest);
                    }

                    ui.add_space(4.0);
                    let active_mic_id = prefs
                        .audio
                        .input_device
                        .as_deref()
                        .filter(|s| !is_system_default_alias(s))
                        .map(str::to_owned);
                    let selected_mic_label = resolve_selected_device_label(
                        active_mic_id.as_deref(),
                        &snap.audio_devices.inputs,
                    );
                    egui::ComboBox::from_id_salt("mic_device_combo")
                        .width(ui.available_width())
                        .selected_text(selected_mic_label)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(
                                    active_mic_id.is_none(),
                                    "System Default (PipeWire)",
                                )
                                .clicked()
                            {
                                prefs.audio.input_device = None;
                                changed = true;
                            }
                            for dev in &snap.audio_devices.inputs {
                                let is_sel = active_mic_id
                                    .as_deref()
                                    .is_some_and(|saved| saved == dev.id || saved == dev.label);
                                if ui
                                    .selectable_label(is_sel, short_device_label(&dev.label))
                                    .clicked()
                                {
                                    prefs.audio.input_device = Some(dev.id.clone());
                                    changed = true;
                                }
                            }
                        });

                    // Live 48 kHz microphone VU level bar
                    ui.add_space(3.0);
                    let vu_w = ui.available_width();
                    let (vu_rect, _) = ui.allocate_exact_size(Vec2::new(vu_w, 8.0), Sense::hover());
                    ui.painter().rect_filled(
                        vu_rect,
                        CornerRadius::same(TOKENS.radius_xs),
                        pal.bg_subtle,
                    );
                    let vu_level = snap.mic_vu_level.clamp(0.0, 1.0);
                    if vu_level > 0.01 {
                        let fill_rect = egui::Rect::from_min_size(
                            vu_rect.min,
                            Vec2::new(vu_rect.width() * vu_level, vu_rect.height()),
                        );
                        let vu_color = if vu_level > 0.88 {
                            pal.red_danger
                        } else if vu_level > 0.68 {
                            pal.amber_warn
                        } else {
                            pal.green_online
                        };
                        ui.painter().rect_filled(
                            fill_rect,
                            CornerRadius::same(TOKENS.radius_xs),
                            vu_color,
                        );
                    }

                    changed |= percentage_gain_slider(
                        ui,
                        &pal,
                        "mic_gain_pct_slider",
                        "Mic Gain",
                        &mut prefs.audio.mic_gain_db,
                        prefs.audio.mic_agc.is_active(),
                    );
                    let (agc_changed, agc_help_clicked) = inline_pill_selector_with_help(
                        ui,
                        &pal,
                        "mic_agc_level_selector",
                        "Auto Gain",
                        matches!(
                            self.active_popover,
                            Some(ActivePopover::AudioHelp(AudioHelpTopic::MicAutoGain, _))
                        ),
                        &dsp_opts,
                        &mut prefs.audio.mic_agc,
                    );
                    changed |= agc_changed;
                    if let Some(btn_rect) = agc_help_clicked {
                        toggle_help_topic(
                            &mut self.active_popover,
                            AudioHelpTopic::MicAutoGain,
                            btn_rect,
                        );
                    }
                });

                ui.add_space(TOKENS.section_gap);
                card_frame(&pal).show(ui, |ui| {
                    let mut play_spk_test = false;
                    section_header(ui, &pal, "Speakers", TOKENS.font_body, 28.0, |ui| {
                        if outline_button_sized(
                            ui,
                            &pal,
                            &format!("{} Test", ph::SPEAKER_HIGH),
                            false,
                            78.0,
                            ControlSize::Sm,
                        )
                        .on_hover_text("Play speaker test chime")
                        .clicked()
                        {
                            play_spk_test = true;
                        }
                    });
                    if play_spk_test {
                        self.dispatch(UiCommand::PlaySpeakerTest);
                    }

                    ui.add_space(4.0);
                    let active_spk_id = prefs
                        .audio
                        .output_device
                        .as_deref()
                        .filter(|s| !is_system_default_alias(s))
                        .map(str::to_owned);
                    let selected_spk_label = resolve_selected_device_label(
                        active_spk_id.as_deref(),
                        &snap.audio_devices.outputs,
                    );
                    egui::ComboBox::from_id_salt("spk_device_combo")
                        .width(ui.available_width())
                        .selected_text(selected_spk_label)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(
                                    active_spk_id.is_none(),
                                    "System Default (PipeWire)",
                                )
                                .clicked()
                            {
                                prefs.audio.output_device = None;
                                changed = true;
                            }
                            for dev in &snap.audio_devices.outputs {
                                let is_sel = active_spk_id
                                    .as_deref()
                                    .is_some_and(|saved| saved == dev.id || saved == dev.label);
                                if ui
                                    .selectable_label(is_sel, short_device_label(&dev.label))
                                    .clicked()
                                {
                                    prefs.audio.output_device = Some(dev.id.clone());
                                    changed = true;
                                }
                            }
                        });

                    changed |= percentage_gain_slider(
                        ui,
                        &pal,
                        "speaker_gain_pct_slider",
                        "Speaker Gain",
                        &mut prefs.audio.speaker_gain_db,
                        false,
                    );
                    let (spk_agc_changed, spk_help_clicked) = inline_pill_selector_with_help(
                        ui,
                        &pal,
                        "speaker_agc_level_selector",
                        "Auto Level",
                        matches!(
                            self.active_popover,
                            Some(ActivePopover::AudioHelp(
                                AudioHelpTopic::SpeakerAutoLevel,
                                _
                            ))
                        ),
                        &dsp_opts,
                        &mut prefs.audio.speaker_agc,
                    );
                    changed |= spk_agc_changed;
                    if let Some(btn_rect) = spk_help_clicked {
                        toggle_help_topic(
                            &mut self.active_popover,
                            AudioHelpTopic::SpeakerAutoLevel,
                            btn_rect,
                        );
                    }
                });

                ui.add_space(TOKENS.section_gap);
                card_frame(&pal).show(ui, |ui| {
                    section_header(
                        ui,
                        &pal,
                        "Voice Clarity & Ringtone",
                        TOKENS.font_body,
                        22.0,
                        |_ui| {},
                    );

                    let selected_aec_text = if !prefs.audio.aec3_enabled {
                        "Off (Clean Audio)"
                    } else {
                        prefs.audio.aec_backend.label()
                    };
                    let (_, aec_help_clicked) = labeled_control_row_with_help(
                        ui,
                        &pal,
                        "Echo Cancel",
                        matches!(
                            self.active_popover,
                            Some(ActivePopover::AudioHelp(AudioHelpTopic::EchoCancel, _))
                        ),
                        true,
                        |ui, ctrl_w| {
                            egui::ComboBox::from_id_salt("aec_backend_dropdown")
                                .width(ctrl_w)
                                .selected_text(truncate_with_dots(selected_aec_text, 28))
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(
                                            !prefs.audio.aec3_enabled,
                                            "Off (Clean Audio)",
                                        )
                                        .clicked()
                                    {
                                        prefs.audio.aec3_enabled = false;
                                        changed = true;
                                    }
                                    for backend in bmphone_core::EchoCancellerBackend::ALL {
                                        let is_sel = prefs.audio.aec3_enabled
                                            && prefs.audio.aec_backend == backend;
                                        if ui.selectable_label(is_sel, backend.label()).clicked() {
                                            prefs.audio.aec3_enabled = true;
                                            prefs.audio.aec_backend = backend;
                                            changed = true;
                                        }
                                    }
                                });
                        },
                    );
                    if let Some(btn_rect) = aec_help_clicked {
                        toggle_help_topic(
                            &mut self.active_popover,
                            AudioHelpTopic::EchoCancel,
                            btn_rect,
                        );
                    }

                    let (ns_changed, ns_help_clicked) = inline_pill_selector_with_help(
                        ui,
                        &pal,
                        "mic_ns_level_selector",
                        "Noise Filter",
                        matches!(
                            self.active_popover,
                            Some(ActivePopover::AudioHelp(AudioHelpTopic::NoiseSuppress, _))
                        ),
                        &dsp_opts,
                        &mut prefs.audio.mic_noise_suppression,
                    );
                    changed |= ns_changed;
                    if let Some(btn_rect) = ns_help_clicked {
                        toggle_help_topic(
                            &mut self.active_popover,
                            AudioHelpTopic::NoiseSuppress,
                            btn_rect,
                        );
                    }

                    ui.add_space(4.0);
                    let div_y = ui.cursor().top();
                    let avail_r = ui.available_rect_before_wrap();
                    ui.painter().line_segment(
                        [
                            Pos2::new(avail_r.left() + 2.0, div_y),
                            Pos2::new(avail_r.right() - 2.0, div_y),
                        ],
                        Stroke::new(1.0_f32, pal.border_subtle()),
                    );
                    ui.add_space(5.0);

                    let custom_name = prefs.audio.custom_ringtone_name.clone();
                    let has_custom = custom_name.is_some();
                    let is_custom_active =
                        prefs.audio.ringtone_id == CUSTOM_RINGTONE_ID && has_custom;
                    let selected_ringtone_label = if is_custom_active {
                        format!("Custom · {}", custom_name.as_deref().unwrap_or("Audio"))
                    } else {
                        find_ringtone_preset(&prefs.audio.ringtone_id)
                            .label
                            .to_string()
                    };

                    let mut preview_clicked = false;
                    let mut browse_clicked = false;
                    let mut remove_custom_clicked = false;
                    let mut newly_selected_ringtone: Option<String> = None;
                    let picker_open = self.pending_ringtone_picker.is_some();
                    let preview_btn_label = if snap.tone_playing {
                        format!("{} Stop", ph::STOP)
                    } else {
                        format!("{} Preview", ph::PLAY)
                    };

                    section_header(ui, &pal, "Ringtone", TOKENS.font_body, 28.0, |ui| {
                        let tip = if snap.tone_playing {
                            "Stop preview"
                        } else {
                            "Preview ringtone (up to 20s)"
                        };
                        if outline_button_sized(
                            ui,
                            &pal,
                            &preview_btn_label,
                            snap.tone_playing,
                            86.0,
                            ControlSize::Sm,
                        )
                        .on_hover_text(tip)
                        .clicked()
                        {
                            preview_clicked = true;
                        }

                        if outline_icon_button_enabled(
                            ui,
                            &pal,
                            ph::FOLDER_OPEN,
                            28.0,
                            picker_open,
                            false,
                            !picker_open,
                        )
                        .on_hover_text("Load custom ringtone file (MP3, WAV, OGG, Opus, FLAC, M4A)")
                        .clicked()
                            && !picker_open
                        {
                            browse_clicked = true;
                        }

                        if has_custom
                            && outline_icon_button(ui, &pal, ph::TRASH, 28.0, false, true)
                                .on_hover_text("Remove imported custom ringtone")
                                .clicked()
                        {
                            remove_custom_clicked = true;
                        }
                    });

                    ui.add_space(4.0);
                    egui::ComboBox::from_id_salt("ringtone_preset_combo")
                        .width(ui.available_width())
                        .selected_text(truncate_with_dots(&selected_ringtone_label, 38))
                        .show_ui(ui, |ui| {
                            if let Some(ref cname) = custom_name {
                                let custom_item =
                                    format!("Custom · {}", truncate_with_dots(cname, 34));
                                if ui
                                    .selectable_label(
                                        prefs.audio.ringtone_id == CUSTOM_RINGTONE_ID,
                                        custom_item,
                                    )
                                    .clicked()
                                {
                                    prefs.audio.ringtone_id = CUSTOM_RINGTONE_ID.to_string();
                                    newly_selected_ringtone = Some(CUSTOM_RINGTONE_ID.to_string());
                                    changed = true;
                                }
                            }
                            for preset in RINGTONE_PRESETS {
                                if ui
                                    .selectable_label(
                                        prefs.audio.ringtone_id == preset.id,
                                        preset.label,
                                    )
                                    .clicked()
                                {
                                    prefs.audio.ringtone_id = preset.id.to_string();
                                    newly_selected_ringtone = Some(preset.id.to_string());
                                    changed = true;
                                }
                            }
                        });

                    let status_text = if let Some(ref cname) = custom_name {
                        format!("Custom file: {}", truncate_with_dots(cname, 38))
                    } else {
                        "Supports: MP3, WAV, OGG, Opus, FLAC, M4A".to_string()
                    };
                    ui.add(
                        egui::Label::new(
                            RichText::new(status_text)
                                .size(TOKENS.font_tiny)
                                .color(pal.fg_muted),
                        )
                        .truncate(),
                    );

                    if browse_clicked {
                        self.pending_ringtone_picker =
                            Some(spawn_custom_ringtone_picker_and_decode(&self.file_dialogs));
                    } else if remove_custom_clicked {
                        self.dispatch(UiCommand::ClearCustomRingtone);
                    } else if preview_clicked {
                        if snap.tone_playing {
                            self.dispatch(UiCommand::StopAudioPreview);
                        } else {
                            self.dispatch(UiCommand::PreviewRingtone {
                                ringtone_id: prefs.audio.ringtone_id.clone(),
                            });
                        }
                    } else if let Some(new_id) = newly_selected_ringtone {
                        if snap.tone_playing {
                            self.dispatch(UiCommand::PreviewRingtone {
                                ringtone_id: new_id,
                            });
                        }
                    }
                });
            });

        if changed {
            self.dispatch(UiCommand::UpdatePreferences { preferences: prefs });
        }

        if let Some(ActivePopover::AudioHelp(topic, anchor_rect)) = self.active_popover {
            self.render_audio_help_popover(ctx, topic, anchor_rect);
        }
    }

    fn render_audio_help_popover(
        &mut self,
        ctx: &Context,
        topic: AudioHelpTopic,
        anchor_rect: Rect,
    ) {
        let pal = self.palette;
        let screen = ctx.screen_rect();
        let pop_w = 296.0_f32.min((screen.width() - 24.0).max(220.0));
        let est_h = 192.0_f32;
        let x = anchor_rect
            .left()
            .clamp(12.0, (screen.right() - pop_w - 12.0).max(12.0));
        let y = if anchor_rect.bottom() + est_h + 10.0 <= screen.bottom() {
            anchor_rect.bottom() + 6.0
        } else {
            (anchor_rect.top() - est_h - 6.0).max(40.0)
        };

        let (title, summary, bullets): (&str, &str, [&str; 3]) = match topic {
            AudioHelpTopic::MicAutoGain => (
                "Microphone Auto Gain (AGC)",
                "Automatically levels your voice and prevents loud peaks from clipping without boosting background silence. While active, manual Mic Gain is set to Auto.",
                [
                    "Low — Gentle lift (+10 dB max). Best for speakerphone.",
                    "Med — Balanced leveling (+16 dB max) for headsets and USB mics.",
                    "High — Strong boost (+24 dB max) for very quiet laptop mics.",
                ],
            ),
            AudioHelpTopic::SpeakerAutoLevel => (
                "Speaker Auto Level (ALC)",
                "Balances quiet and loud callers to a steady listening level and softens sudden loud clicks. The Speaker Gain slider still controls your headphone volume.",
                [
                    "Low — Peak limiter + gentle lift (+10 dB) with zero hiss boost.",
                    "Med — Balanced everyday caller normalization (+16 dB max).",
                    "High — Maximum boost (+22 dB max) for whisper-quiet callers.",
                ],
            ),
            AudioHelpTopic::EchoCancel => (
                "Acoustic Echo Cancellation (AEC)",
                "Removes your speakers' sound from your microphone so the caller doesn't hear an echo. Keep Off when wearing headphones for purest audio.",
                [
                    "Built-in — Dual-filter P-MDF tuned for wide desktop/USB delays.",
                    "Sonora — Pure-Rust port of WebRTC APM (AEC3 + HPF).",
                    "AEC3 — Pure-Rust WebRTC linear AEC3 graph pipeline.",
                ],
            ),
            AudioHelpTopic::NoiseSuppress => (
                "Microphone Noise Filter (DNR)",
                "Reduces steady background microphone noise such as fans, air conditioning, and high-frequency USB interference.",
                [
                    "Low (~6 dB) — Light hiss cleanup keeping natural voice warmth.",
                    "Med (~12 dB) — Office background, fan, and USB whine cleanup.",
                    "High (~21 dB) — Strong suppression for noisy environments.",
                ],
            ),
        };

        let (close_clicked, should_close) = anchored_popover(
            ctx,
            &pal,
            Id::new(("audio-help-popover", topic as u8)),
            Pos2::new(x, y),
            pop_w,
            12,
            anchor_rect,
            4.0,
            |ui| {
                let mut close_clicked = false;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(
                        RichText::new(ph::QUESTION)
                            .size(TOKENS.font_body)
                            .color(pal.accent_yaru),
                    );
                    ui.label(
                        RichText::new(title)
                            .size(TOKENS.font_label)
                            .color(pal.fg_primary)
                            .strong(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if circle_icon_button(ui, &pal, 20.0, false, |p, c, col| {
                            paint_close_x(p, c, 8.5, col);
                        })
                        .clicked()
                        {
                            close_clicked = true;
                        }
                    });
                });
                ui.add_space(5.0);
                ui.label(
                    RichText::new(summary)
                        .size(TOKENS.font_sub)
                        .color(pal.fg_muted),
                );
                ui.add_space(6.0);
                for bullet in bullets {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        ui.label(
                            RichText::new("•")
                                .size(TOKENS.font_tiny)
                                .color(pal.accent_yaru)
                                .strong(),
                        );
                        ui.label(
                            RichText::new(bullet)
                                .size(TOKENS.font_tiny)
                                .color(pal.fg_primary),
                        );
                    });
                }
                close_clicked
            },
        );

        if close_clicked || should_close {
            self.active_popover = None;
        }
    }
}

fn resolve_selected_device_label(active_id: Option<&str>, available: &[AudioDeviceItem]) -> String {
    let Some(saved) = active_id else {
        return "System Default (PipeWire)".to_string();
    };
    if let Some(found) = available.iter().find(|d| d.id == saved || d.label == saved) {
        return short_device_label(&found.label);
    }
    short_device_label(saved)
}

fn toggle_help_topic(slot: &mut Option<ActivePopover>, topic: AudioHelpTopic, btn_rect: Rect) {
    if matches!(slot, Some(ActivePopover::AudioHelp(cur, _)) if *cur == topic) {
        *slot = None;
    } else {
        *slot = Some(ActivePopover::AudioHelp(topic, btn_rect));
    }
}

fn render_inline_help_button(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    active: bool,
    id_salt: &str,
) -> Option<Rect> {
    ui.push_id(("help_btn", id_salt), |ui| {
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::CLICK);
        let resp = resp
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Click for explanation & preset guide");
        let hovered = resp.hovered();
        if active || hovered {
            let fill = if active {
                pal.tinted_bg(pal.accent_yaru)
            } else {
                pal.bg_subtle
            };
            ui.painter().circle_filled(rect.center(), 8.5, fill);
        }
        let col = if active || hovered {
            pal.accent_yaru
        } else {
            pal.fg_muted
        };
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            ph::QUESTION,
            FontId::proportional(TOKENS.font_label),
            col,
        );
        resp.clicked().then_some(rect)
    })
    .inner
}

fn inline_pill_selector_with_help<T: Copy + PartialEq>(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    id_salt: &str,
    label: &str,
    help_active: bool,
    items: &[(T, &str)],
    current: &mut T,
) -> (bool, Option<Rect>) {
    let row_h = COMPACT_INPUT_HEIGHT;
    let total_w = ui.available_width();
    let (_, row_rect) = ui.allocate_space(Vec2::new(total_w, row_h));
    let label_w = 112.0_f32.min((total_w * 0.38).max(68.0));

    let label_rect = Rect::from_min_size(row_rect.min, Vec2::new(label_w, row_h));
    let mut lbl_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(label_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    lbl_ui.spacing_mut().item_spacing.x = 3.0;
    lbl_ui.add(
        egui::Label::new(
            RichText::new(label)
                .size(TOKENS.font_label)
                .color(pal.fg_muted),
        )
        .truncate(),
    );
    let help_clicked = render_inline_help_button(&mut lbl_ui, pal, help_active, id_salt);

    let ctrl_left = row_rect.left() + label_w + 8.0;
    let track_rect = Rect::from_min_max(Pos2::new(ctrl_left, row_rect.top()), row_rect.max);
    let changed = paint_segmented_track(
        ui,
        pal,
        id_salt,
        track_rect,
        TOKENS.radius_md,
        TOKENS.radius_sm,
        TOKENS.font_label,
        items,
        current,
    );
    (changed, help_clicked)
}

fn labeled_control_row_with_help<R>(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    label: &str,
    help_active: bool,
    enabled: bool,
    add_control: impl FnOnce(&mut Ui, f32) -> R,
) -> (R, Option<Rect>) {
    let row_h = COMPACT_INPUT_HEIGHT;
    let total_w = ui.available_width();
    let label_w = 112.0_f32.min((total_w * 0.38).max(68.0));
    let ctrl_w = (total_w - label_w - 8.0).max(68.0);
    let lbl_col = if enabled {
        pal.fg_muted
    } else {
        pal.fg_disabled()
    };

    let mut help_clicked = None;
    let out = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (lbl_rect, _) = ui.allocate_exact_size(Vec2::new(label_w, row_h), Sense::hover());
            let mut lbl_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(lbl_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            lbl_ui.spacing_mut().item_spacing.x = 3.0;
            lbl_ui.add(
                egui::Label::new(RichText::new(label).size(TOKENS.font_label).color(lbl_col))
                    .truncate(),
            );
            help_clicked = render_inline_help_button(&mut lbl_ui, pal, help_active, label);

            ui.spacing_mut().interact_size.y = row_h;
            ui.add_enabled_ui(enabled, |ui| add_control(ui, ctrl_w))
                .inner
        })
        .inner;
    (out, help_clicked)
}

fn short_device_label(raw: &str) -> String {
    let line = raw.lines().next().unwrap_or(raw).trim();
    truncate_with_dots(line, 44)
}
