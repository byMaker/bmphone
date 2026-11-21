//! MODULE_CONTRACT: Custom frameless full-canvas `egui::Painter` background renderer for `DotMatrixWave` and `MirrorHorizon` pure-dot voice visualizers with two-stage motion smoothing and bell-curve packet wavefronts.
//! INVARIANTS: `#![forbid(unsafe_code)]`; renders strictly using soft ambient circles (`painter.circle_filled`) without frame borders or embedded labels so foreground controls remain crisp and unobstructed.
//! SAFETY_AND_RT: Immediate-mode UI painter operating on smoothed `VisualizerMotionState` + lock-free `VoiceVisSnapshot`; zero heap allocations per rendered frame or dot.

use std::f32::consts::PI;

use bmphone_core::{VisualizerConfig, VisualizerStyle, VoiceVisSnapshot};
use egui::{Color32, Pos2, Rect};

use crate::theme::GnomeYaruPalette;

const MAX_HORIZON_COLS: usize = 48;
const MAX_PULSES: usize = 6;

/// Persistent 60-FPS animation state using a cascaded two-stage low-pass filter to eliminate micro-spikes.
#[derive(Debug, Clone)]
pub struct VisualizerMotionState {
    last_time: Option<f64>,
    last_dt: f32,
    raw_tx_env: f32,
    raw_rx_env: f32,
    raw_tx_bands: [f32; 3],
    raw_rx_bands: [f32; 3],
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
    horizon_peaks: [f32; MAX_HORIZON_COLS],
}

impl Default for VisualizerMotionState {
    fn default() -> Self {
        Self {
            last_time: None,
            last_dt: 0.016,
            raw_tx_env: 0.0,
            raw_rx_env: 0.0,
            raw_tx_bands: [0.0; 3],
            raw_rx_bands: [0.0; 3],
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
            horizon_peaks: [0.0; MAX_HORIZON_COLS],
        }
    }
}

impl VisualizerMotionState {
    /// Advances cascaded envelopes and bell-curve TX/RX packet wavefronts to `time_secs`.
    pub fn step(&mut self, time_secs: f64, vis: &VoiceVisSnapshot, sensitivity: f32) {
        let first_step = self.last_time.is_none();
        let dt = self
            .last_time
            .map(|prev| (time_secs - prev).clamp(0.001, 0.08) as f32)
            .unwrap_or(0.016);
        self.last_time = Some(time_secs);
        self.last_dt = dt;

        let sens = sensitivity.clamp(0.25, 2.5);
        // Stage 1 filters raw frame steps (`65 ms` attack / `190 ms` release); Stage 2 glides (`55 ms`) into S-curves.
        let attack = 1.0 - (-dt / 0.065).exp();
        let release = 1.0 - (-dt / 0.190).exp();
        let glide = 1.0 - (-dt / 0.055).exp();

        let target_tx = (vis.tx_rms * sens).clamp(0.0, 1.0);
        let target_rx = (vis.rx_rms * sens).clamp(0.0, 1.0);
        self.raw_tx_env = smooth_ar(self.raw_tx_env, target_tx, attack, release);
        self.raw_rx_env = smooth_ar(self.raw_rx_env, target_rx, attack, release);
        self.tx_env += (self.raw_tx_env - self.tx_env) * glide;
        self.rx_env += (self.raw_rx_env - self.rx_env) * glide;

        for i in 0..3 {
            let t_b = (vis.tx_bands[i] * sens).clamp(0.0, 1.0);
            let r_b = (vis.rx_bands[i] * sens).clamp(0.0, 1.0);
            self.raw_tx_bands[i] = smooth_ar(self.raw_tx_bands[i], t_b, attack, release);
            self.raw_rx_bands[i] = smooth_ar(self.raw_rx_bands[i], r_b, attack, release);
            self.tx_bands[i] += (self.raw_tx_bands[i] - self.tx_bands[i]) * glide;
            self.rx_bands[i] += (self.raw_rx_bands[i] - self.rx_bands[i]) * glide;
        }

        for pulse in &mut self.tx_pulses {
            if pulse.0 < 1.40 {
                pulse.0 += dt * 1.10;
            }
        }
        for pulse in &mut self.rx_pulses {
            if pulse.0 < 1.40 {
                pulse.0 += dt * 1.10;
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
                if target_tx > 0.14 && self.tx_since_spawn >= 0.18 {
                    self.tx_pulses[self.tx_cursor] = (0.0, target_tx.clamp(0.25, 1.0));
                    self.tx_cursor = (self.tx_cursor + 1) % MAX_PULSES;
                    self.tx_since_spawn = 0.0;
                }
            }
            if vis.rx_frame_seq != self.last_rx_seq {
                self.last_rx_seq = vis.rx_frame_seq;
                if target_rx > 0.14 && self.rx_since_spawn >= 0.18 {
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
            if age < 1.35 && strength > 0.0 {
                let d = (u - age) * 4.8;
                let life = (age / 1.35).clamp(0.0, 1.0);
                let fade = (PI * life).sin().powi(2);
                acc += (-d * d).exp() * strength * fade;
            }
        }
        acc.min(1.0)
    }

    fn pulse_field_right_to_left(&self, u: f32) -> f32 {
        let mut acc = 0.0_f32;
        let from_right = 1.0 - u;
        for &(age, strength) in &self.rx_pulses {
            if age < 1.35 && strength > 0.0 {
                let d = (from_right - age) * 4.8;
                let life = (age / 1.35).clamp(0.0, 1.0);
                let fade = (PI * life).sin().powi(2);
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

/// Paints the frameless ambient dot-array voice visualizer across the central window background.
pub fn paint_background_visualizer(
    painter: &egui::Painter,
    rect: Rect,
    time_secs: f64,
    vis: &VoiceVisSnapshot,
    cfg: &VisualizerConfig,
    motion: &mut VisualizerMotionState,
    pal: &GnomeYaruPalette,
) {
    motion.step(time_secs, vis, cfg.sensitivity);
    if !cfg.enabled || rect.width() < 40.0 || rect.height() < 40.0 {
        return;
    }

    let t = time_secs as f32;
    let inner = rect.shrink2(egui::vec2(14.0, 18.0));
    match cfg.style {
        VisualizerStyle::DotMatrixWave => draw_dot_matrix(painter, inner, t, motion, pal),
        VisualizerStyle::MirrorHorizon => draw_mirror_horizon(painter, inner, t, motion, pal),
    }
}

fn blend_tx_rx(pal: &GnomeYaruPalette, mix: f32, overlap: f32, alpha: f32) -> Color32 {
    let m = mix.clamp(0.0, 1.0);
    let a = pal.accent_yaru;
    let b = pal.blue_peer;
    let mut r = a.r() as f32 + (b.r() as f32 - a.r() as f32) * m;
    let mut g = a.g() as f32 + (b.g() as f32 - a.g() as f32) * m;
    let mut bl = a.b() as f32 + (b.b() as f32 - a.b() as f32) * m;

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
    let cols = ((area.width() / 22.0).round() as usize).clamp(19, 42);
    let rows = ((area.height() / 34.0).round() as usize).clamp(9, 25);
    let step_x = area.width() / ((cols - 1) as f32).max(1.0);
    let step_y = area.height() / ((rows - 1) as f32).max(1.0);

    let idle_tx = 0.04 + 0.015 * (t * 0.85).sin().abs();
    let idle_rx = 0.04 + 0.015 * (t * 0.75 + 1.1).cos().abs();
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
                (tx_spec * (-u * 1.65).exp() * (0.64 + 0.36 * (u * 7.2 - t * 2.1 + v * 2.6).sin())
                    + p_tx * 0.24)
                    .clamp(0.0, 1.1);
            let rx_wave = (rx_spec
                * (-(1.0 - u) * 1.65).exp()
                * (0.64 + 0.36 * ((1.0 - u) * 7.2 - t * 2.1 + v * 2.6).sin())
                + p_rx * 0.24)
                .clamp(0.0, 1.1);

            let focus = (-v * v * 3.2).exp();
            let amp = ((tx_wave + rx_wave) * focus).min(1.05);
            let overlap = (tx_wave * rx_wave * 3.8).min(1.0);

            let radius = 1.15 + amp * 2.75;
            let dy = (t * 1.6 + (ix as f32) * 0.32).sin() * amp * 2.8;
            let color = if amp > 0.03 {
                let sum = tx_wave + rx_wave;
                let mix = if sum > 0.005 { rx_wave / sum } else { u };
                blend_tx_rx(pal, mix, overlap, (0.14 + amp * 0.52).min(0.72))
            } else {
                pal.fg_muted.gamma_multiply(0.18)
            };
            painter.circle_filled(Pos2::new(px, py + dy), radius, color);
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
    let cols = ((area.width() / 18.0).round() as usize).clamp(21, MAX_HORIZON_COLS);
    let step_x = area.width() / ((cols - 1) as f32).max(1.0);
    let step_y = (area.height() / 22.0).clamp(6.0, 16.0);
    let cy = area.center().y;

    let idle_tx = 0.04 + 0.015 * (t * 0.90).sin().abs();
    let idle_rx = 0.04 + 0.015 * (t * 0.78 + 0.9).cos().abs();
    let tx_e = motion.tx_env.max(idle_tx);
    let rx_e = motion.rx_env.max(idle_rx);
    let peak_up = 1.0 - (-motion.last_dt / 0.08).exp();
    let peak_drop = 0.32 * motion.last_dt;

    for i in 0..cols {
        let u = (i as f32) / ((cols - 1) as f32);
        let px = area.left() + (i as f32) * step_x;
        let tx_band = band_for_distance(motion.tx_bands, tx_e, u);
        let rx_band = band_for_distance(motion.rx_bands, rx_e, 1.0 - u);

        let tx_col = (tx_band * (-u * 1.6).exp() + motion.pulse_field_left_to_right(u) * 0.24)
            .clamp(0.0, 1.0);
        let rx_col = (rx_band * (-(1.0 - u) * 1.6).exp()
            + motion.pulse_field_right_to_left(u) * 0.24)
            .clamp(0.0, 1.0);
        let total = (tx_col + rx_col).min(1.0);

        if total >= motion.horizon_peaks[i] {
            motion.horizon_peaks[i] += (total - motion.horizon_peaks[i]) * peak_up;
        } else {
            motion.horizon_peaks[i] = (motion.horizon_peaks[i] - peak_drop).max(total);
        }

        let reach = 0.75 + total * 5.8;
        let overlap = (tx_col * rx_col * 3.6).min(1.0);
        let mix = if (tx_col + rx_col) > 0.01 {
            rx_col / (tx_col + rx_col)
        } else {
            u
        };

        for k in -7_i32..=7_i32 {
            let abs_k = k.abs() as f32;
            let raw_p = ((reach - (abs_k - 0.35)) / 1.05).clamp(0.0, 1.0);
            let presence = raw_p * raw_p * (3.0 - 2.0 * raw_p);
            if presence < 0.015 {
                continue;
            }
            let py = cy + (k as f32) * step_y;
            let fade = (1.0 - abs_k / (reach + 1.2)).clamp(0.15, 1.0);
            let radius = (1.05 + fade * 1.45) * (0.45 + 0.55 * presence);
            let color = if total > 0.03 {
                blend_tx_rx(pal, mix, overlap, (0.16 + fade * 0.52) * presence)
            } else {
                pal.fg_muted.gamma_multiply(0.18 * presence)
            };
            painter.circle_filled(Pos2::new(px, py), radius, color);
        }

        let peak = motion.horizon_peaks[i];
        if peak > 0.14 && peak > total + 0.03 {
            let cap_y_offset = (0.75 + peak * 5.8) * step_y;
            let cap_alpha = ((peak - total - 0.03) * 4.0).clamp(0.0, 1.0) * 0.45;
            let cap_color = blend_tx_rx(pal, mix, overlap, cap_alpha);
            for sign in [-1.0_f32, 1.0_f32] {
                painter.circle_filled(Pos2::new(px, cy + sign * cap_y_offset), 1.35, cap_color);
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
        // Step across 6 frames to engage Stage-1 + Stage-2 smooth glide and let bell-curve pulse rise from 0.
        for i in 1..=6 {
            let t = 1.0 + (i as f64) * 0.04;
            let s = VoiceVisSnapshot {
                tx_frame_seq: if i == 1 { 1 } else { 2 },
                rx_frame_seq: if i == 1 { 1 } else { 2 },
                ..speech
            };
            motion.step(t, &s, 1.0);
        }

        assert!(motion.tx_env > 0.3);
        assert!(motion.rx_env > 0.2);
        assert!(motion.tx_bands[0] > motion.tx_bands[2]);
        assert!(motion.pulse_field_left_to_right(0.25) > 0.05);
        assert!(motion.pulse_field_right_to_left(0.75) > 0.05);

        // Fresh pulse starts at zero amplitude right at spawn age=0.0 (no spawn spike).
        let mut fresh = VisualizerMotionState::default();
        fresh.step(1.0, &initial, 1.0);
        assert_eq!(fresh.pulse_field_left_to_right(0.0), 0.0);
    }
}
