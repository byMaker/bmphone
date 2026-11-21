//! MODULE_CONTRACT: Custom `egui::Painter` renderer for all 4 selectable 60-FPS pure-dot voice visualizers (`DotMatrixWave`, `SilkParticleFlow`, `CloudTransfer`, `MirrorHorizon`) driven by 3-band spectral energy and bidirectional RTP packet-pulse wavefronts.
//! INVARIANTS: `#![forbid(unsafe_code)]`; renders strictly using soft anti-aliased circles (`painter.circle_filled`) with zero connecting lines; respects user sensitivity (`0.25..=2.5`) and Dark/Light theme contrast.
//! SAFETY_AND_RT: Immediate-mode UI painter operating on smoothed `VisualizerMotionState` + lock-free `VoiceVisSnapshot`; zero heap allocations per rendered frame or dot.

use bmphone_core::{VisualizerConfig, VisualizerStyle, VoiceVisSnapshot};
use egui::{Color32, Pos2, Rect, Sense, Ui};

use crate::theme::GnomeYaruPalette;

const DOT_MATRIX_COLS: usize = 25;
const DOT_MATRIX_ROWS: usize = 7;
const HORIZON_COLS: usize = 27;
const MAX_PULSES: usize = 6;

/// Persistent 60-FPS animation state tracking smoothed 3-band envelopes, decaying peaks, and active TX/RX packet pulses.
#[derive(Debug, Clone)]
pub struct VisualizerMotionState {
    last_time: Option<f64>,
    pub tx_env: f32,
    pub rx_env: f32,
    pub tx_bands: [f32; 3],
    pub rx_bands: [f32; 3],
    last_tx_seq: u64,
    last_rx_seq: u64,
    tx_pulses: [(f32, f32); MAX_PULSES],
    tx_cursor: usize,
    tx_since_spawn: f32,
    rx_pulses: [(f32, f32); MAX_PULSES],
    rx_cursor: usize,
    rx_since_spawn: f32,
    horizon_peaks: [f32; HORIZON_COLS],
}

impl Default for VisualizerMotionState {
    fn default() -> Self {
        Self {
            last_time: None,
            tx_env: 0.0,
            rx_env: 0.0,
            tx_bands: [0.0; 3],
            rx_bands: [0.0; 3],
            last_tx_seq: 0,
            last_rx_seq: 0,
            tx_pulses: [(2.0, 0.0); MAX_PULSES],
            tx_cursor: 0,
            tx_since_spawn: 0.25,
            rx_pulses: [(2.0, 0.0); MAX_PULSES],
            rx_cursor: 0,
            rx_since_spawn: 0.25,
            horizon_peaks: [0.0; HORIZON_COLS],
        }
    }
}

impl VisualizerMotionState {
    /// Advances smoothed envelopes and TX/RX packet wavefronts to `time_secs`.
    pub fn step(&mut self, time_secs: f64, vis: &VoiceVisSnapshot, sensitivity: f32) {
        let first_step = self.last_time.is_none();
        let dt = self
            .last_time
            .map(|prev| (time_secs - prev).clamp(0.001, 0.08) as f32)
            .unwrap_or(0.016);
        self.last_time = Some(time_secs);

        let sens = sensitivity.clamp(0.25, 2.5);
        let attack = 1.0 - (-dt / 0.028).exp();
        let release = 1.0 - (-dt / 0.145).exp();

        let target_tx = (vis.tx_rms * sens).clamp(0.0, 1.0);
        let target_rx = (vis.rx_rms * sens).clamp(0.0, 1.0);
        self.tx_env = smooth_ar(self.tx_env, target_tx, attack, release);
        self.rx_env = smooth_ar(self.rx_env, target_rx, attack, release);

        for i in 0..3 {
            let t_b = (vis.tx_bands[i] * sens).clamp(0.0, 1.0);
            let r_b = (vis.rx_bands[i] * sens).clamp(0.0, 1.0);
            self.tx_bands[i] = smooth_ar(self.tx_bands[i], t_b, attack, release);
            self.rx_bands[i] = smooth_ar(self.rx_bands[i], r_b, attack, release);
        }

        for pulse in &mut self.tx_pulses {
            if pulse.0 < 1.25 {
                pulse.0 += dt * 1.65;
            }
        }
        for pulse in &mut self.rx_pulses {
            if pulse.0 < 1.25 {
                pulse.0 += dt * 1.65;
            }
        }

        self.tx_since_spawn = (self.tx_since_spawn + dt).min(1.0);
        self.rx_since_spawn = (self.rx_since_spawn + dt).min(1.0);

        if first_step {
            self.last_tx_seq = vis.tx_frame_seq;
            self.last_rx_seq = vis.rx_frame_seq;
        } else {
            if vis.tx_frame_seq != self.last_tx_seq {
                self.last_tx_seq = vis.tx_frame_seq;
                if target_tx > 0.05 && self.tx_since_spawn >= 0.10 {
                    self.tx_pulses[self.tx_cursor] = (0.0, target_tx.clamp(0.25, 1.0));
                    self.tx_cursor = (self.tx_cursor + 1) % MAX_PULSES;
                    self.tx_since_spawn = 0.0;
                }
            }
            if vis.rx_frame_seq != self.last_rx_seq {
                self.last_rx_seq = vis.rx_frame_seq;
                if target_rx > 0.05 && self.rx_since_spawn >= 0.10 {
                    self.rx_pulses[self.rx_cursor] = (0.0, target_rx.clamp(0.25, 1.0));
                    self.rx_cursor = (self.rx_cursor + 1) % MAX_PULSES;
                    self.rx_since_spawn = 0.0;
                }
            }
        }
    }

    fn pulse_field_left_to_right(&self, u: f32) -> f32 {
        let mut acc = 0.0_f32;
        for &(age, strength) in &self.tx_pulses {
            if age < 1.15 && strength > 0.0 {
                let d = (u - age) * 7.2;
                let fade = (1.0 - age / 1.15).max(0.0);
                acc += (-d * d).exp() * strength * fade;
            }
        }
        acc.min(1.0)
    }

    fn pulse_field_right_to_left(&self, u: f32) -> f32 {
        let mut acc = 0.0_f32;
        let from_right = 1.0 - u;
        for &(age, strength) in &self.rx_pulses {
            if age < 1.15 && strength > 0.0 {
                let d = (from_right - age) * 7.2;
                let fade = (1.0 - age / 1.15).max(0.0);
                acc += (-d * d).exp() * strength * fade;
            }
        }
        acc.min(1.0)
    }
}

fn smooth_ar(cur: f32, target: f32, attack: f32, release: f32) -> f32 {
    let alpha = if target >= cur { attack } else { release };
    cur + (target - cur) * alpha
}

/// Renders the active pure-dot voice visualizer inside a rounded card; returns `true` if clicked (to cycle styles).
pub fn draw_voice_visualizer(
    ui: &mut Ui,
    time_secs: f64,
    vis: &VoiceVisSnapshot,
    cfg: &VisualizerConfig,
    motion: &mut VisualizerMotionState,
    pal: &GnomeYaruPalette,
) -> bool {
    motion.step(time_secs, vis, cfg.sensitivity);

    let desired = egui::vec2(ui.available_width(), 116.0);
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
            egui::FontId::proportional(12.5),
            pal.fg_muted,
        );
        return response.clicked();
    }

    let t = time_secs as f32;
    let inner = rect.shrink2(egui::vec2(12.0, 14.0));
    match cfg.style {
        VisualizerStyle::DotMatrixWave => draw_dot_matrix(&painter, inner, t, motion, pal),
        VisualizerStyle::SilkParticleFlow => draw_silk_flow(&painter, inner, t, motion, pal),
        VisualizerStyle::CloudTransfer => draw_cloud_transfer(&painter, inner, t, motion, pal),
        VisualizerStyle::MirrorHorizon => draw_mirror_horizon(&painter, inner, t, motion, pal),
    }

    // Subtle TX / RX corner labels
    painter.text(
        Pos2::new(rect.left() + 12.0, rect.bottom() - 11.0),
        egui::Align2::LEFT_CENTER,
        "You ->",
        egui::FontId::proportional(12.5),
        pal.accent_yaru.gamma_multiply(0.85),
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

fn blend_tx_rx(pal: &GnomeYaruPalette, mix: f32, overlap: f32, alpha: f32) -> Color32 {
    let m = mix.clamp(0.0, 1.0);
    let a = pal.accent_yaru;
    let b = pal.blue_peer;
    let mut r = a.r() as f32 + (b.r() as f32 - a.r() as f32) * m;
    let mut g = a.g() as f32 + (b.g() as f32 - a.g() as f32) * m;
    let mut bl = a.b() as f32 + (b.b() as f32 - a.b() as f32) * m;

    // Luminous violet collision tint when local & remote speech overlap simultaneously.
    let ov = overlap.clamp(0.0, 1.0);
    if ov > 0.05 {
        r = r + (168.0 - r) * (ov * 0.55);
        g = g + (116.0 - g) * (ov * 0.55);
        bl = bl + (242.0 - bl) * (ov * 0.55);
    }

    Color32::from_rgba_unmultiplied(
        r.round() as u8,
        g.round() as u8,
        bl.round() as u8,
        (alpha.clamp(0.0, 1.0) * 255.0) as u8,
    )
}

fn spectral_band_mix(bands: [f32; 3], env: f32, abs_v: f32) -> f32 {
    // Center rows (`abs_v ~ 0`) follow low+mid speech formants; outer rows (`abs_v ~ 1`) highlight crisp highs.
    let low_mid = bands[0] * 0.55 + bands[1] * 0.45;
    let high_air = bands[2] * 0.72 + bands[1] * 0.28;
    let blend = low_mid + (high_air - low_mid) * abs_v;
    blend.max(env * 0.62)
}

fn draw_dot_matrix(
    painter: &egui::Painter,
    area: Rect,
    t: f32,
    motion: &VisualizerMotionState,
    pal: &GnomeYaruPalette,
) {
    let cols = DOT_MATRIX_COLS;
    let rows = DOT_MATRIX_ROWS;
    let step_x = area.width() / ((cols - 1) as f32).max(1.0);
    let step_y = (area.height() - 12.0) / ((rows - 1) as f32).max(1.0);

    let idle_tx = 0.05 + 0.025 * (t * 1.4).sin().abs();
    let idle_rx = 0.05 + 0.025 * (t * 1.2 + 1.1).cos().abs();
    let tx_e = motion.tx_env.max(idle_tx);
    let rx_e = motion.rx_env.max(idle_rx);

    for ix in 0..cols {
        let u = (ix as f32) / ((cols - 1) as f32);
        let p_tx = motion.pulse_field_left_to_right(u);
        let p_rx = motion.pulse_field_right_to_left(u);

        for iy in 0..rows {
            let v = (iy as f32) / ((rows - 1) as f32) - 0.5;
            let abs_v = (v.abs() * 2.0).clamp(0.0, 1.0);
            let px = area.left() + (ix as f32) * step_x;
            let py = area.top() + (iy as f32) * step_y;

            let tx_spec = spectral_band_mix(motion.tx_bands, tx_e, abs_v);
            let rx_spec = spectral_band_mix(motion.rx_bands, rx_e, abs_v);

            let tx_wave =
                (tx_spec * (-u * 1.75).exp() * (0.58 + 0.42 * (u * 8.5 - t * 3.8 + v * 3.0).sin())
                    + p_tx * 0.48)
                    .clamp(0.0, 1.15);
            let rx_wave = (rx_spec
                * (-(1.0 - u) * 1.75).exp()
                * (0.58 + 0.42 * ((1.0 - u) * 8.5 - t * 3.8 + v * 3.0).sin())
                + p_rx * 0.48)
                .clamp(0.0, 1.15);

            let focus = (-v * v * 4.2).exp();
            let amp = ((tx_wave + rx_wave) * focus).min(1.1);
            let overlap = (tx_wave * rx_wave * 4.2).min(1.0);

            let radius = 1.25 + amp * 3.15;
            let dy = (t * 2.4 + (ix as f32) * 0.38).sin() * amp * 4.2;
            let color = if amp > 0.03 {
                let sum = tx_wave + rx_wave;
                let mix = if sum > 0.005 { rx_wave / sum } else { u };
                blend_tx_rx(pal, mix, overlap, (0.28 + amp * 0.72).min(0.96))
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
    motion: &VisualizerMotionState,
    pal: &GnomeYaruPalette,
) {
    let count = 112usize;
    let w = area.width().max(1.0);
    let cy = area.center().y - 5.0;
    let tx_e = motion.tx_env.max(0.06 + 0.025 * (t * 1.4).sin().abs());
    let rx_e = motion
        .rx_env
        .max(0.06 + 0.025 * (t * 1.2 + 1.0).cos().abs());
    let energy = tx_e.max(rx_e);

    for i in 0..count {
        let seed = (i as f32) * 2.317_f32;
        let band_idx = i % 3;
        let dom_bands = if tx_e >= rx_e {
            motion.tx_bands
        } else {
            motion.rx_bands
        };
        let band_energy = dom_bands[band_idx].max(energy * 0.55);

        let speed_scale = 1.0 + (band_idx as f32) * 0.45;
        let pulse_boost = if tx_e >= rx_e {
            motion.pulse_field_left_to_right(((seed * 0.19) + t * 0.25).fract())
        } else {
            motion.pulse_field_right_to_left(((seed * 0.19) + t * 0.25).fract())
        };
        let flow_speed = (tx_e - rx_e) * 48.0 * speed_scale;
        let base_u = (seed * 0.37).fract();
        let u = ((base_u * w + t * flow_speed + (t + seed).sin() * 5.0).rem_euclid(w)) / w;
        let px = area.left() + u * w;

        let band_span = match band_idx {
            0 => 0.18,
            1 => 0.30,
            _ => 0.42,
        };
        let spread =
            (seed * 2.71).sin() * (area.height() * band_span) * (0.35 + band_energy * 0.65);
        let wave_y =
            (u * 6.4 - t * 2.5 * speed_scale + seed * 0.35).sin() * (3.5 + band_energy * 11.0);
        let py = cy + spread + wave_y * 0.45;

        let ratio_rx = rx_e / (tx_e + rx_e + 0.01);
        let mix = (u * 0.55 + ratio_rx * 0.45).clamp(0.0, 1.0);
        let overlap = (tx_e * rx_e * 3.5).min(1.0);
        let radius =
            1.25 + ((seed * 3.1).cos().abs()) * 1.15 + band_energy * 0.95 + pulse_boost * 0.8;

        painter.circle_filled(
            Pos2::new(px, py),
            radius,
            blend_tx_rx(
                pal,
                mix,
                overlap,
                (0.32 + band_energy * 0.58 + pulse_boost * 0.18).min(0.95),
            ),
        );
    }
}

fn draw_cloud_transfer(
    painter: &egui::Painter,
    area: Rect,
    t: f32,
    motion: &VisualizerMotionState,
    pal: &GnomeYaruPalette,
) {
    let left_x = area.left() + area.width() * 0.22;
    let right_x = area.right() - area.width() * 0.22;
    let cy = area.center().y - 5.0;
    let tx_e = motion.tx_env.max(0.06 + 0.025 * (t * 1.3).sin().abs());
    let rx_e = motion
        .rx_env
        .max(0.06 + 0.025 * (t * 1.1 + 0.8).cos().abs());
    let cloud_count = 72usize;

    // 1. Left ("You") and Right ("Peer") spectral breathing clouds.
    for i in 0..cloud_count {
        let seed = (i as f32) * 2.399_963;
        let owner_left = i < cloud_count / 2;
        let (e, bands, cx, mix) = if owner_left {
            (tx_e, motion.tx_bands, left_x, 0.08)
        } else {
            (rx_e, motion.rx_bands, right_x, 0.92)
        };

        let low_core = bands[0].max(e * 0.6);
        let mid_swirl = bands[1].max(e * 0.5);
        let high_halo = bands[2].max(e * 0.4);

        let is_outer = (i % 3) == 2;
        let orbit_base = if is_outer {
            (14.0 + (seed * 5.7).fract() * 19.0) * (0.65 + high_halo * 0.65)
        } else {
            (5.0 + (seed * 7.3).fract() * 18.0) * (0.55 + low_core * 0.65)
        };
        let ang = seed + t * (0.75 + mid_swirl * 1.35 + if is_outer { 0.4 } else { 0.0 });
        let px = cx + ang.cos() * orbit_base;
        let py = cy + (ang * 1.25).sin() * (orbit_base * 0.68);
        let radius = if is_outer {
            1.2 + high_halo * 1.35
        } else {
            1.55 + (seed.sin().abs()) * 0.9 + low_core * 1.1
        };

        painter.circle_filled(
            Pos2::new(px, py),
            radius,
            blend_tx_rx(pal, mix, 0.0, (0.32 + e * 0.58).min(0.95)),
        );
    }

    // 2. Packet-pulse droplets launched directly from active TX/RX frames.
    for &(age, strength) in &motion.tx_pulses {
        if age < 1.05 && strength > 0.0 {
            for trail in 0..3usize {
                let u = (age - (trail as f32) * 0.045).clamp(0.0, 1.0);
                let px = left_x + (right_x - left_x) * u;
                let arc = -(u * std::f32::consts::PI).sin() * (14.0 + strength * 12.0);
                let py = cy + arc;
                let alpha = (1.0 - age / 1.05).max(0.0) * (0.9 - (trail as f32) * 0.22);
                let radius = (2.6 - (trail as f32) * 0.55) * (0.7 + strength * 0.4);
                painter.circle_filled(
                    Pos2::new(px, py),
                    radius,
                    blend_tx_rx(pal, u * 0.5, 0.0, alpha),
                );
            }
        }
    }

    for &(age, strength) in &motion.rx_pulses {
        if age < 1.05 && strength > 0.0 {
            for trail in 0..3usize {
                let u = 1.0 - (age - (trail as f32) * 0.045).clamp(0.0, 1.0);
                let px = left_x + (right_x - left_x) * u;
                let arc = (u * std::f32::consts::PI).sin() * (14.0 + strength * 12.0);
                let py = cy + arc;
                let alpha = (1.0 - age / 1.05).max(0.0) * (0.9 - (trail as f32) * 0.22);
                let radius = (2.6 - (trail as f32) * 0.55) * (0.7 + strength * 0.4);
                painter.circle_filled(
                    Pos2::new(px, py),
                    radius,
                    blend_tx_rx(pal, 0.5 + u * 0.5, 0.0, alpha),
                );
            }
        }
    }
}

fn draw_mirror_horizon(
    painter: &egui::Painter,
    area: Rect,
    t: f32,
    motion: &mut VisualizerMotionState,
    pal: &GnomeYaruPalette,
) {
    let cols = HORIZON_COLS;
    let step_x = area.width() / ((cols - 1) as f32);
    let cy = area.center().y - 5.0;

    let idle_tx = 0.05 + 0.02 * (t * 1.5).sin().abs();
    let idle_rx = 0.05 + 0.02 * (t * 1.2 + 0.9).cos().abs();
    let tx_e = motion.tx_env.max(idle_tx);
    let rx_e = motion.rx_env.max(idle_rx);

    for i in 0..cols {
        let u = (i as f32) / ((cols - 1) as f32);
        let px = area.left() + (i as f32) * step_x;
        let tx_band = band_for_distance(motion.tx_bands, tx_e, u);
        let rx_band = band_for_distance(motion.rx_bands, rx_e, 1.0 - u);

        let tx_col = (tx_band * (-u * 1.7).exp() + motion.pulse_field_left_to_right(u) * 0.4)
            .clamp(0.0, 1.0);
        let rx_col = (rx_band * (-(1.0 - u) * 1.7).exp()
            + motion.pulse_field_right_to_left(u) * 0.4)
            .clamp(0.0, 1.0);
        let total = (tx_col + rx_col).min(1.0);

        if total >= motion.horizon_peaks[i] {
            motion.horizon_peaks[i] = total;
        } else {
            motion.horizon_peaks[i] = (motion.horizon_peaks[i] * 0.94 - 0.004).max(total);
        }

        let half_dots = 1 + (total * 4.5).round() as i32;
        let peak_dot = 1 + (motion.horizon_peaks[i] * 4.5).round() as i32;
        let overlap = (tx_col * rx_col * 4.0).min(1.0);
        let mix = if (tx_col + rx_col) > 0.01 {
            rx_col / (tx_col + rx_col)
        } else {
            u
        };

        for k in -half_dots..=half_dots {
            let py = cy + (k as f32) * 5.6;
            let fade = 1.0 - (k.abs() as f32) / (half_dots as f32 + 1.0);
            let color = if total > 0.03 {
                blend_tx_rx(pal, mix, overlap, 0.25 + fade * 0.72)
            } else {
                pal.fg_muted.gamma_multiply(0.28)
            };
            painter.circle_filled(Pos2::new(px, py), 1.35 + fade * 0.95, color);
        }

        // Peak-hold cap dots floating above & below active speech columns.
        if motion.horizon_peaks[i] > 0.10 && peak_dot > half_dots {
            let cap_color = blend_tx_rx(pal, mix, overlap, 0.78);
            for sign in [-1_i32, 1_i32] {
                let cap_y = cy + ((sign * peak_dot) as f32) * 5.6;
                painter.circle_filled(Pos2::new(px, cap_y), 1.5, cap_color);
            }
        }
    }
}

fn band_for_distance(bands: [f32; 3], fallback_env: f32, dist: f32) -> f32 {
    let base = if dist < 0.34 {
        bands[0] * 0.75 + bands[1] * 0.25
    } else if dist < 0.67 {
        bands[1] * 0.75 + bands[0] * 0.25
    } else {
        bands[2] * 0.75 + bands[1] * 0.25
    };
    base.max(fallback_env * 0.55)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_state_smooths_envelopes_and_spawns_packet_pulses() {
        let mut motion = VisualizerMotionState::default();
        let initial = VoiceVisSnapshot::default();
        motion.step(1.0, &initial, 1.0);

        let speech = VoiceVisSnapshot {
            tx_rms: 0.65,
            tx_bands: [0.70, 0.48, 0.22],
            tx_frame_seq: 1,
            rx_rms: 0.42,
            rx_bands: [0.35, 0.55, 0.18],
            rx_frame_seq: 1,
        };
        motion.step(1.16, &speech, 1.0);

        assert!(motion.tx_env > 0.3);
        assert!(motion.rx_env > 0.2);
        assert!(motion.tx_bands[0] > motion.tx_bands[2]);
        assert!(motion.pulse_field_left_to_right(0.05) > 0.1);
        assert!(motion.pulse_field_right_to_left(0.95) > 0.1);
    }
}
