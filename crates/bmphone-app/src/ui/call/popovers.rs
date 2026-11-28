//! MODULE_CONTRACT: In-call floating `[AEC ▾]` and `[🎚 AGC · DNR · ALC ▾]` mixer popovers, codec/security status chips, and SRTP/signaling downgrade warning banners.
//! INVARIANTS: `#![forbid(unsafe_code)]`; uses `anchored_popover` for uniform screen-edge clamping, `Escape` handling, and outside-click dismissal.
//! SAFETY_AND_RT: Pure immediate-mode UI rendering; dispatches typed `UiCommand` intents.

use bmphone_core::{
    ActiveCallLine, AppStateSnapshot, CallLinePhase, EchoCancellerBackend, SipTransportKind,
    SrtpPolicy, UiCommand,
};
use egui::{
    Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Id, Margin, Pos2, Rect, RichText,
    Sense, Stroke, StrokeKind, Ui, Vec2,
};
use egui_phosphor::regular as ph;

use crate::components::{
    anchored_popover, paint_segmented_track, paint_tinted_badge, percentage_gain_slider,
    tint_surface,
};
use crate::theme::{GnomeYaruPalette, TOKENS};
use crate::ui::BmphoneApp;

impl BmphoneApp {
    pub(super) fn render_incall_aec_dropdown(
        &mut self,
        ctx: &Context,
        snap: &AppStateSnapshot,
        pill_rect: Rect,
    ) {
        let pal = self.palette;
        let screen = ctx.screen_rect();
        let menu_w = 248.0_f32.min((screen.width() - 24.0).max(200.0));
        let anchor = Pos2::new(
            pill_rect
                .left()
                .clamp(12.0, (screen.right() - menu_w - 12.0).max(12.0)),
            pill_rect.bottom() + 5.0,
        );

        let aec_on = snap.preferences.audio.aec3_enabled;
        let cur_backend = snap.preferences.audio.aec_backend;
        let (chosen_aec_action, should_close) = anchored_popover(
            ctx,
            &pal,
            Id::new("incall-aec-switcher-dropdown"),
            anchor,
            menu_w,
            8,
            pill_rect,
            0.0,
            |ui| {
                let mut chosen: Option<UiCommand> = None;
                ui.spacing_mut().item_spacing.y = 3.0;
                ui.label(
                    RichText::new("Echo Cancellation (AEC)")
                        .size(TOKENS.font_tiny)
                        .color(pal.fg_muted)
                        .strong(),
                );
                if render_aec_menu_item(ui, &pal, "Off (Clean Audio)", !aec_on) {
                    chosen = Some(UiCommand::SetAecEnabled { enabled: false });
                }
                for backend in EchoCancellerBackend::ALL {
                    let is_sel = aec_on && cur_backend == backend;
                    if render_aec_menu_item(ui, &pal, backend.label(), is_sel) {
                        chosen = Some(UiCommand::SetAecBackend { backend });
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
                        .size(TOKENS.font_micro)
                        .color(pal.fg_muted),
                    );
                }
                chosen
            },
        );

        if let Some(cmd) = chosen_aec_action {
            self.dispatch(cmd);
            self.active_popover = None;
        } else if should_close {
            self.active_popover = None;
        }
    }

    pub(super) fn render_incall_voice_popover(
        &mut self,
        ctx: &Context,
        snap: &AppStateSnapshot,
        pill_rect: Rect,
    ) {
        let pal = self.palette;
        let screen = ctx.screen_rect();
        let menu_w = 296.0_f32.min((screen.width() - 24.0).max(240.0));
        let anchor = Pos2::new(
            pill_rect
                .left()
                .clamp(12.0, (screen.right() - menu_w - 12.0).max(12.0)),
            pill_rect.bottom() + 5.0,
        );

        let mut prefs = (*snap.preferences).clone();
        let mut prefs_changed = false;
        let mut dsp_cmd: Option<UiCommand> = None;

        let ((), should_close) = anchored_popover(
            ctx,
            &pal,
            Id::new("incall-voice-mixer-popover"),
            anchor,
            menu_w,
            10,
            pill_rect,
            0.0,
            |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.label(
                    RichText::new("Microphone")
                        .size(TOKENS.font_tiny)
                        .color(pal.fg_muted)
                        .strong(),
                );
                prefs_changed |= percentage_gain_slider(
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
                    Stroke::new(1.0_f32, pal.border_subtle()),
                );
                ui.add_space(4.0);

                ui.label(
                    RichText::new("Speakers")
                        .size(TOKENS.font_tiny)
                        .color(pal.fg_muted)
                        .strong(),
                );
                prefs_changed |= percentage_gain_slider(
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
            },
        );

        if prefs_changed {
            self.dispatch(UiCommand::UpdatePreferences { preferences: prefs });
            return;
        }
        if let Some(cmd) = dsp_cmd {
            self.dispatch(cmd);
            return;
        }
        if should_close {
            self.active_popover = None;
        }
    }
}

pub(super) fn resolve_call_security_badges<'a>(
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

/// Shared tinted warning strip for SRTP downgrade or cleartext SIP key-exchange alerts.
pub(super) fn render_call_warning_banner(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    accent: Color32,
    text: &str,
    tooltip: &str,
) {
    ui.add_space(2.0);
    let (warn_bg, warn_border) = pal.tinted_pair(accent);
    Frame::new()
        .fill(warn_bg)
        .stroke(Stroke::new(1.0_f32, warn_border))
        .corner_radius(CornerRadius::same(TOKENS.radius_md))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(
                egui::Label::new(RichText::new(text).size(TOKENS.font_tiny).color(accent))
                    .truncate(),
            )
            .on_hover_text(tooltip);
        });
}

/// Shared background + border chrome for in-call dropdown pills (`[ AEC: … ▾ ]` and `[ 🎚 AGC · DNR · ALC ▾ ]`).
fn paint_dropdown_chip_frame(
    ui: &Ui,
    pal: &GnomeYaruPalette,
    rect: egui::Rect,
    active: bool,
    hovered: bool,
) {
    let base_fill = if active {
        pal.tinted_bg(pal.accent_yaru)
    } else {
        pal.bg_card
    };
    let fill = if hovered {
        tint_surface(base_fill, pal.accent_yaru, 0.12)
    } else {
        base_fill
    };
    let border_col = if active {
        pal.accent_yaru
    } else if hovered {
        pal.tinted_border(pal.accent_yaru)
    } else {
        pal.border
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(TOKENS.radius_md),
        fill,
        Stroke::new(1.0_f32, border_col),
        StrokeKind::Inside,
    );
}

/// Unified dropdown pill button for Echo Cancellation (`[ AEC: <Engine> ▾ ]` / `[ AEC: Off ▾ ]`).
pub(super) fn render_aec_dropdown_pill(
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
    let lbl_galley =
        ui.fonts(|f| f.layout_no_wrap(label, FontId::proportional(TOKENS.font_tiny), fg_col));
    let chev_galley = ui.fonts(|f| {
        f.layout_no_wrap(
            chevron.to_string(),
            FontId::proportional(TOKENS.font_micro),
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

    paint_dropdown_chip_frame(ui, pal, rect, active, resp.hovered());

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

pub(super) fn paint_codec_chip(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    codec_label: &str,
    accent: Color32,
    tooltip: &str,
) {
    use egui::emath::GuiRounding as _;

    let galley = ui.fonts(|f| {
        f.layout_no_wrap(
            codec_label.to_string(),
            FontId::monospace(TOKENS.font_micro),
            accent,
        )
    });
    let chip_w = (galley.size().x + 14.0).max(42.0);
    let chip_h = 21.0;
    let (raw_rect, resp) = ui.allocate_exact_size(Vec2::new(chip_w, chip_h), Sense::hover());
    let ppp = ui.painter().pixels_per_point();
    let rect = raw_rect.round_to_pixels(ppp);
    paint_tinted_badge(ui.painter(), pal, rect, galley, accent);
    let _ = resp.on_hover_text(tooltip);
}

fn render_aec_menu_item(ui: &mut Ui, pal: &GnomeYaruPalette, label: &str, selected: bool) -> bool {
    let w = ui.available_width();
    let h = 30.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::CLICK);
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let hovered = resp.hovered();

    if selected {
        let (fill, border) = pal.tinted_pair(pal.accent_yaru);
        ui.painter().rect(
            rect,
            CornerRadius::same(TOKENS.radius_sm),
            fill,
            Stroke::new(1.0_f32, border),
            StrokeKind::Inside,
        );
    } else if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(TOKENS.radius_sm), pal.bg_subtle);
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
        FontId::proportional(TOKENS.font_sub),
        text_col,
    );
    if selected {
        ui.painter().text(
            Pos2::new(rect.right() - 9.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            ph::CHECK,
            FontId::proportional(TOKENS.font_sub),
            pal.accent_yaru,
        );
    }

    resp.clicked()
}

/// Dedicated dropdown pill `[ 🎚 AGC · DNR · ALC ▾ ]` highlighting active DSP modules individually.
pub(super) fn render_voice_enhancers_pill(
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
    let muted_off = pal.fg_subtle();
    let dot_col = pal.fg_disabled();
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

    let font_badge = FontId::proportional(TOKENS.font_tiny);
    let font_sep = FontId::proportional(TOKENS.font_tiny);
    let icon_g = ui.fonts(|f| {
        f.layout_no_wrap(
            ph::FADERS_HORIZONTAL.to_string(),
            FontId::proportional(TOKENS.font_tiny),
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
            FontId::proportional(TOKENS.font_micro),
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

    paint_dropdown_chip_frame(ui, pal, rect, active, resp.hovered());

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
        FontId::proportional(TOKENS.font_tiny),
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
    paint_segmented_track(
        ui,
        pal,
        id_salt,
        track_rect,
        TOKENS.radius_sm,
        TOKENS.radius_xs,
        TOKENS.font_tiny,
        &opts,
        current,
    )
}

pub(super) fn security_chip_width(ui: &Ui, icon: &str, label: &str) -> f32 {
    let text = format!("{icon} {label}");
    let galley = ui
        .fonts(|f| f.layout_no_wrap(text, FontId::proportional(TOKENS.font_tiny), Color32::WHITE));
    (galley.size().x + 12.0).max(46.0)
}

pub(super) fn paint_security_chip(
    ui: &mut Ui,
    pal: &GnomeYaruPalette,
    icon: &str,
    label: &str,
    accent: Color32,
    tooltip: &str,
) {
    use egui::emath::GuiRounding as _;

    let text = format!("{icon} {label}");
    let galley =
        ui.fonts(|f| f.layout_no_wrap(text, FontId::proportional(TOKENS.font_tiny), accent));
    let chip_w = (galley.size().x + 12.0).max(46.0);
    let chip_h = 21.0;
    let (raw_rect, resp) = ui.allocate_exact_size(Vec2::new(chip_w, chip_h), Sense::hover());
    let ppp = ui.painter().pixels_per_point();
    let rect = raw_rect.round_to_pixels(ppp);
    paint_tinted_badge(ui.painter(), pal, rect, galley, accent);
    let _ = resp.on_hover_text(tooltip);
}
