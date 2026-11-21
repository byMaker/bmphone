//! MODULE_CONTRACT: Custom `egui::Painter` renderer for all 4 selectable pure-dot bidirectional voice visualizers (`DotMatrixWave`, `SilkParticleFlow`, `CloudTransfer`, `MirrorHorizon`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; renders strictly using soft anti-aliased circles (`painter.circle_filled`) with zero harsh connecting lines; respects user sensitivity (`0.25..=2.5`) and Dark/Light theme contrast.
//! SAFETY_AND_RT: Immediate-mode UI painter operating on lock-free `VoiceVisSnapshot` copies; zero allocations per dot.

use bmphone_core::{VisualizerConfig, VisualizerStyle, VoiceVisSnapshot};
use egui::{Color32, Pos2, Rect, Sense, Ui};

use crate::theme::GnomeYaruPalette;

/// Renders the active pure-dot voice visualizer inside a rounded card; returns `true` if clicked (to cycle styles).
pub fn draw_voice_visualizer(
    ui: &mut Ui,
    time_secs: f64,
    vis: &VoiceVisSnapshot,
    cfg: &VisualizerConfig,
    pal: &GnomeYaruPalette,
) -> bool {
    let desired = egui::vec2(ui.available_width(), 112.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    let painter = ui.painter_at(rect);

    painter.rect(
        rect,
        12.0,
        pal.bg_card,
        egui::Stroke::new(1.0_f32, pal.border),
        egui::StrokeKind::Inside,
    );

    if !cfg.enabled {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Voice visualizer disabled",
            egui::FontId::proportional(12.0),
            pal.fg_muted,
        );
        return response.clicked();
    }

    let sens = cfg.sensitivity.clamp(0.25, 2.5);
    let t = time_secs as f32;
    // Gentle organic idle breathing when RMS is near zero, scaling smoothly with real TX/RX voice energy.
    let tx = (vis.tx_rms * sens)
        .clamp(0.0, 1.0)
        .max(0.06 + 0.03 * (t * 1.4).sin().abs());
    let rx = (vis.rx_rms * sens)
        .clamp(0.0, 1.0)
        .max(0.06 + 0.03 * (t * 1.2 + 1.1).cos().abs());

    let inner = rect.shrink2(egui::vec2(12.0, 14.0));
    match cfg.style {
        VisualizerStyle::DotMatrixWave => draw_dot_matrix(&painter, inner, t, tx, rx, pal),
        VisualizerStyle::SilkParticleFlow => draw_silk_flow(&painter, inner, t, tx, rx, pal),
        VisualizerStyle::CloudTransfer => draw_cloud_transfer(&painter, inner, t, tx, rx, pal),
        VisualizerStyle::MirrorHorizon => draw_mirror_horizon(&painter, inner, t, tx, rx, pal),
    }

    // Subtle TX / RX corner labels
    painter.text(
        Pos2::new(rect.left() + 12.0, rect.bottom() - 11.0),
        egui::Align2::LEFT_CENTER,
        "You ->",
        egui::FontId::proportional(12.5),
        pal.accent_yaru.gamma_multiply(0.8),
    );
    painter.text(
        Pos2::new(rect.center().x, rect.bottom() - 11.0),
        egui::Align2::CENTER_CENTER,
        cfg.style.label(),
        egui::FontId::proportional(12.5),
        pal.fg_muted,
    );
    painter.text(
        Pos2::new(rect.right() - 12.0, rect.bottom() - 11.0),
        egui::Align2::RIGHT_CENTER,
        "<- Peer",
        egui::FontId::proportional(12.5),
        pal.blue_peer.gamma_multiply(0.85),
    );

    response
        .on_hover_text("Click to switch visualizer style")
        .clicked()
}

fn blend_tx_rx(pal: &GnomeYaruPalette, mix: f32, alpha: f32) -> Color32 {
    let m = mix.clamp(0.0, 1.0);
    let a = pal.accent_yaru;
    let b = pal.blue_peer;
    let r = (a.r() as f32 + (b.r() as f32 - a.r() as f32) * m).round() as u8;
    let g = (a.g() as f32 + (b.g() as f32 - a.g() as f32) * m).round() as u8;
    let bl = (a.b() as f32 + (b.b() as f32 - a.b() as f32) * m).round() as u8;
    Color32::from_rgba_unmultiplied(r, g, bl, (alpha.clamp(0.0, 1.0) * 255.0) as u8)
}

fn draw_dot_matrix(
    painter: &egui::Painter,
    area: Rect,
    t: f32,
    tx: f32,
    rx: f32,
    pal: &GnomeYaruPalette,
) {
    let cols = 23usize;
    let rows = 7usize;
    let step_x = area.width() / (cols.saturating_sub(1) as f32).max(1.0);
    let step_y = (area.height() - 10.0) / (rows.saturating_sub(1) as f32).max(1.0);

    for ix in 0..cols {
        let u = ix as f32 / (cols - 1) as f32;
        for iy in 0..rows {
            let v = iy as f32 / (rows - 1) as f32 - 0.5;
            let px = area.left() + ix as f32 * step_x;
            let py = area.top() + iy as f32 * step_y;

            let tx_wave =
                tx * (-u * 1.9).exp() * (0.55 + 0.45 * (u * 9.0 - t * 3.8 + v * 3.0).sin());
            let rx_wave = rx
                * (-(1.0 - u) * 1.9).exp()
                * (0.55 + 0.45 * ((1.0 - u) * 9.0 - t * 3.8 + v * 3.0).sin());
            let focus = (-v * v * 4.8).exp();
            let amp = (tx_wave + rx_wave) * focus;

            let radius = 1.3 + amp * 2.9;
            let dy = (t * 2.2 + ix as f32 * 0.4).sin() * amp * 3.5;
            let color = if amp > 0.08 {
                let mix = if (tx_wave + rx_wave) > 0.01 {
                    rx_wave / (tx_wave + rx_wave)
                } else {
                    u
                };
                blend_tx_rx(pal, mix, (0.28 + amp * 0.9).min(0.95))
            } else {
                pal.fg_muted.gamma_multiply(0.28)
            };
            painter.circle_filled(Pos2::new(px, py + dy), radius, color);
        }
    }
}

fn draw_silk_flow(
    painter: &egui::Painter,
    area: Rect,
    t: f32,
    tx: f32,
    rx: f32,
    pal: &GnomeYaruPalette,
) {
    let count = 96usize;
    let w = area.width().max(1.0);
    let cy = area.center().y - 4.0;
    let energy = tx.max(rx);
    let flow_speed = (tx - rx) * 42.0;

    for i in 0..count {
        let seed = (i as f32) * 2.317_f32;
        let base_u = (seed * 0.37).fract();
        let drift = ((base_u * w + t * flow_speed + (t + seed).sin() * 6.0).rem_euclid(w)) / w;
        let px = area.left() + drift * w;
        let spread = ((seed * 2.71).sin()) * (area.height() * 0.36) * (0.35 + energy * 0.65);
        let wave_y = (drift * 6.2 - t * 2.4 + seed * 0.4).sin() * (4.0 + energy * 12.0);
        let py = cy + spread + wave_y * 0.45;

        let mix = (drift * 0.65 + (rx / (tx + rx + 0.01)) * 0.35).clamp(0.0, 1.0);
        let radius = 1.4 + ((seed * 3.1).cos().abs()) * 1.2 + energy * 0.9;
        painter.circle_filled(
            Pos2::new(px, py),
            radius,
            blend_tx_rx(pal, mix, 0.35 + energy * 0.55),
        );
    }
}

fn draw_cloud_transfer(
    painter: &egui::Painter,
    area: Rect,
    t: f32,
    tx: f32,
    rx: f32,
    pal: &GnomeYaruPalette,
) {
    let left_x = area.left() + area.width() * 0.22;
    let right_x = area.right() - area.width() * 0.22;
    let cy = area.center().y - 4.0;
    let count = 84usize;

    for i in 0..count {
        let seed = i as f32 * 2.399_963;
        let is_bridge = i % 4 == 0 && (tx > 0.14 || rx > 0.14);
        if is_bridge {
            let dir = if tx >= rx { 1.0 } else { -1.0 };
            let speed = 0.28 + tx.max(rx) * 0.55;
            let u = ((seed * 0.19) + t * speed * dir).rem_euclid(1.0);
            let px = left_x + (right_x - left_x) * u;
            let arc = (u * std::f32::consts::PI).sin() * (t * 2.1 + seed).sin() * 14.0;
            let py = cy + arc + (t * 1.5 + seed).cos() * 3.5;
            let alpha = 0.35 + (u * std::f32::consts::PI).sin() * 0.55;
            painter.circle_filled(Pos2::new(px, py), 2.1, blend_tx_rx(pal, u, alpha));
        } else {
            let owner_left = i < count / 2;
            let e = if owner_left { tx } else { rx };
            let cx = if owner_left { left_x } else { right_x };
            let orbit = (6.0 + (seed * 7.3).fract() * 24.0) * (0.55 + e * 0.6);
            let ang = seed + t * 0.9;
            let px = cx + ang.cos() * orbit;
            let py = cy + (ang * 1.25).sin() * (orbit * 0.68);
            let mix = if owner_left { 0.08 } else { 0.92 };
            painter.circle_filled(
                Pos2::new(px, py),
                1.6 + (seed.sin().abs()) * 1.1,
                blend_tx_rx(pal, mix, 0.35 + e * 0.55),
            );
        }
    }
}

fn draw_mirror_horizon(
    painter: &egui::Painter,
    area: Rect,
    t: f32,
    tx: f32,
    rx: f32,
    pal: &GnomeYaruPalette,
) {
    let cols = 25usize;
    let step_x = area.width() / (cols - 1) as f32;
    let cy = area.center().y - 4.0;

    for i in 0..cols {
        let u = i as f32 / (cols - 1) as f32;
        let px = area.left() + i as f32 * step_x;
        let tx_env = tx * (-u * 2.1).exp() * (0.5 + 0.5 * (t * 3.5 - i as f32 * 0.45).sin().abs());
        let rx_env =
            rx * (-(1.0 - u) * 2.1).exp() * (0.5 + 0.5 * (t * 3.2 + i as f32 * 0.45).cos().abs());
        let total = (tx_env + rx_env).min(1.0);
        let half_dots = 1 + (total * 4.5).round() as i32;
        let mix = if (tx_env + rx_env) > 0.01 {
            rx_env / (tx_env + rx_env)
        } else {
            u
        };

        for k in -half_dots..=half_dots {
            let py = cy + (k as f32) * 5.6;
            let fade = 1.0 - (k.abs() as f32) / (half_dots as f32 + 1.0);
            let color = if total > 0.09 {
                blend_tx_rx(pal, mix, 0.25 + fade * 0.7)
            } else {
                pal.fg_muted.gamma_multiply(0.28)
            };
            painter.circle_filled(Pos2::new(px, py), 1.4 + fade * 0.9, color);
        }
    }
}
