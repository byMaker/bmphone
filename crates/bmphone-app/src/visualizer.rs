//! MODULE_CONTRACT: Full-canvas `egui::Painter` background voice visualizer rendering a dense edge-to-edge undulating dot fabric overlaid with gap-free opposing 16-band horizontal dot-matrix frequency bars (`SpectrumBars` and `CenterWings`) and always-visible baseline edge markers.
//! INVARIANTS: `#![forbid(unsafe_code)]`; renders strictly using crisp micro-dots (`painter.circle_filled`) without frame borders or text labels; every row across 100% of the grid height always renders at least a 1-dot minimum marker on both left (`TX`) and right (`RX`) edges with strictly contiguous inward bar fill (zero horizontal or vertical gaps).
//! SAFETY_AND_RT: Immediate-mode UI painter operating on pre-allocated `VisualizerMotionState` + lock-free `VoiceVisSnapshot`; zero heap allocations per rendered frame or dot.

use std::f32::consts::PI;

use bmphone_core::{VisualizerConfig, VisualizerStyle, VoiceVisSnapshot, VIS_SPECTRUM_BANDS};
use egui::{Color32, Pos2, Rect};

use crate::theme::GnomeYaruPalette;

const MAX_GRID_COLS: usize = 88;
const MAX_GRID_ROWS: usize = 128;
const MAX_PULSES: usize = 8;
const DOT_PITCH_PX: f32 = 10.5;
/// Global 70% opacity (30% transparency) applied uniformly across the entire dot grid.
const GRID_OPACITY: f32 = 0.70;

/// Persistent 60-FPS animation state for 16-band opposing spectrum bars and directional wave motion.
#[derive(Debug, Clone)]
pub struct VisualizerMotionState {
    last_time: Option<f64>,
    raw_tx_env: f32,
    raw_rx_env: f32,
    raw_tx_bands: [f32; VIS_SPECTRUM_BANDS],
    raw_rx_bands: [f32; VIS_SPECTRUM_BANDS],
    pub tx_env: f32,
    pub rx_env: f32,
    pub tx_bands: [f32; VIS_SPECTRUM_BANDS],
    pub rx_bands: [f32; VIS_SPECTRUM_BANDS],
    last_tx_seq: u64,
    last_rx_seq: u64,
    tx_pulses: [(f32, f32); MAX_PULSES],
    tx_cursor: usize,
    tx_since_spawn: f32,
    rx_pulses: [(f32, f32); MAX_PULSES],
    rx_cursor: usize,
    rx_since_spawn: f32,
}

impl Default for VisualizerMotionState {
    fn default() -> Self {
        Self {
            last_time: None,
            raw_tx_env: 0.0,
            raw_rx_env: 0.0,
            raw_tx_bands: [0.0; VIS_SPECTRUM_BANDS],
            raw_rx_bands: [0.0; VIS_SPECTRUM_BANDS],
            tx_env: 0.0,
            rx_env: 0.0,
            tx_bands: [0.0; VIS_SPECTRUM_BANDS],
            rx_bands: [0.0; VIS_SPECTRUM_BANDS],
            last_tx_seq: 0,
            last_rx_seq: 0,
            tx_pulses: [(2.0, 0.0); MAX_PULSES],
            tx_cursor: 0,
            tx_since_spawn: 0.25,
            rx_pulses: [(2.0, 0.0); MAX_PULSES],
            rx_cursor: 0,
            rx_since_spawn: 0.25,
        }
    }
}

impl VisualizerMotionState {
    /// Advances fast two-stage 16-band envelopes (`24 ms` attack, `150 ms` release, `20 ms` glide)
    /// and directional cloth wave pulses to `time_secs`.
    pub fn step(&mut self, time_secs: f64, vis: &VoiceVisSnapshot, gain: f32) {
        let first_step = self.last_time.is_none();
        let dt = self
            .last_time
            .map(|prev| (time_secs - prev).clamp(0.001, 0.08) as f32)
            .unwrap_or(0.016);
        self.last_time = Some(time_secs);

        let scale = gain.clamp(0.25, 2.0);
        let attack = 1.0 - (-dt / 0.024).exp();
        let release = 1.0 - (-dt / 0.150).exp();
        let glide = 1.0 - (-dt / 0.020).exp();

        let target_tx = (vis.tx_rms * scale).clamp(0.0, 1.0);
        let target_rx = (vis.rx_rms * scale).clamp(0.0, 1.0);
        self.raw_tx_env = smooth_ar(self.raw_tx_env, target_tx, attack, release);
        self.raw_rx_env = smooth_ar(self.raw_rx_env, target_rx, attack, release);
        self.tx_env += (self.raw_tx_env - self.tx_env) * glide;
        self.rx_env += (self.raw_rx_env - self.rx_env) * glide;

        for i in 0..VIS_SPECTRUM_BANDS {
            let t_b = (vis.tx_bands[i] * scale).clamp(0.0, 1.0);
            let r_b = (vis.rx_bands[i] * scale).clamp(0.0, 1.0);
            self.raw_tx_bands[i] = smooth_ar(self.raw_tx_bands[i], t_b, attack, release);
            self.raw_rx_bands[i] = smooth_ar(self.raw_rx_bands[i], r_b, attack, release);
            self.tx_bands[i] += (self.raw_tx_bands[i] - self.tx_bands[i]) * glide;
            self.rx_bands[i] += (self.raw_rx_bands[i] - self.rx_bands[i]) * glide;
        }

        for pulse in &mut self.tx_pulses {
            if pulse.0 < 1.35 {
                pulse.0 += dt * 1.20;
            }
        }
        for pulse in &mut self.rx_pulses {
            if pulse.0 < 1.35 {
                pulse.0 += dt * 1.20;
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
                if target_tx > 0.10 && self.tx_since_spawn >= 0.13 {
                    self.tx_pulses[self.tx_cursor] = (0.0, target_tx.clamp(0.22, 1.0));
                    self.tx_cursor = (self.tx_cursor + 1) % MAX_PULSES;
                    self.tx_since_spawn = 0.0;
                }
            }
            if vis.rx_frame_seq != self.last_rx_seq {
                self.last_rx_seq = vis.rx_frame_seq;
                if target_rx > 0.10 && self.rx_since_spawn >= 0.13 {
                    self.rx_pulses[self.rx_cursor] = (0.0, target_rx.clamp(0.22, 1.0));
                    self.rx_cursor = (self.rx_cursor + 1) % MAX_PULSES;
                    self.rx_since_spawn = 0.0;
                }
            }
        }
    }

    fn pulse_field_left_to_right(&self, u: f32) -> f32 {
        let mut acc = 0.0_f32;
        for &(age, strength) in &self.tx_pulses {
            if age < 1.28 && strength > 0.0 {
                let d = (u - age) * 6.5;
                let life = (age / 1.28).clamp(0.0, 1.0);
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
            if age < 1.28 && strength > 0.0 {
                let d = (from_right - age) * 6.5;
                let life = (age / 1.28).clamp(0.0, 1.0);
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

/// Applies gentle positive 3-tap coupling across neighboring bands so speech harmonics never
/// punch empty vertical gaps between adjacent frequency rows while keeping pure tones localized.
fn couple_bands(bands: &[f32; VIS_SPECTRUM_BANDS]) -> [f32; VIS_SPECTRUM_BANDS] {
    let mut out = [0.0_f32; VIS_SPECTRUM_BANDS];
    for k in 0..VIS_SPECTRUM_BANDS {
        let prev = if k > 0 { bands[k - 1] } else { bands[k] };
        let next = if k + 1 < VIS_SPECTRUM_BANDS {
            bands[k + 1]
        } else {
            bands[k]
        };
        out[k] = (bands[k] * 0.68 + (prev + next) * 0.18).clamp(0.0, 1.0);
    }
    out
}

/// Maps normalized vertical stage height `v_up` (`0.0` at stage bottom -> `1.0` at stage top)
/// onto a continuous band coordinate in `0.0..=15.0` according to `style`.
fn band_coord_for_vertical(style: VisualizerStyle, v_up: f32) -> f32 {
    let v = v_up.clamp(0.0, 1.0);
    match style {
        VisualizerStyle::SpectrumBars => v * ((VIS_SPECTRUM_BANDS - 1) as f32),
        VisualizerStyle::CenterWings => {
            // Stage equator (`v_up = 0.5`) anchors vocal core (`~850 Hz`, band 6.5);
            // upper wing fans smoothly to `14 kHz` (`15.0`), lower wing fans to `100 Hz` (`0.0`).
            if v >= 0.5 {
                6.5 + (v - 0.5) * 2.0 * 8.5
            } else {
                6.5 - (0.5 - v) * 2.0 * 6.5
            }
        }
    }
}

/// Smoothly interpolates a 16-band spectrum at normalized vertical position `v_up` (`0.0..=1.0`)
/// without inter-row notches so adjacent rows form a continuous, gap-free bar contour.
fn sample_row_spectrum(
    bands: &[f32; VIS_SPECTRUM_BANDS],
    style: VisualizerStyle,
    v_up: f32,
) -> f32 {
    let coord = band_coord_for_vertical(style, v_up).clamp(0.0, (VIS_SPECTRUM_BANDS - 1) as f32);
    let idx = (coord.floor() as usize).min(VIS_SPECTRUM_BANDS - 1);
    let next = (idx + 1).min(VIS_SPECTRUM_BANDS - 1);
    let t = coord - (idx as f32);
    let smooth_t = t * t * (3.0 - 2.0 * t);
    (bands[idx] + (bands[next] - bands[idx]) * smooth_t).clamp(0.0, 1.0)
}

/// Computes contiguous inward bar dot fill (`0.0..=1.0`) at integer column distance `dist_cols`
/// from the edge (`0` = outermost baseline marker column).
///
/// Guarantees `bar_dot_fill(0, ..) == 1.0` for all `val >= 0.0` (always-visible minimum marker)
/// and monotonically non-increasing values with `dist_cols` (zero horizontal gaps).
fn bar_dot_fill(dist_cols: usize, val: f32, max_extra_dots: f32) -> f32 {
    let len_dots = 1.0 + val.clamp(0.0, 1.0) * max_extra_dots;
    (len_dots - (dist_cols as f32)).clamp(0.0, 1.0)
}

/// Paints the full-canvas wave dot fabric and gap-free opposing horizontal 16-band dot-matrix spectrum
/// across 100% of the call background height and width.
pub fn paint_background_visualizer(
    painter: &egui::Painter,
    rect: Rect,
    time_secs: f64,
    vis: &VoiceVisSnapshot,
    cfg: &VisualizerConfig,
    motion: &mut VisualizerMotionState,
    pal: &GnomeYaruPalette,
) {
    // Always use calibrated unity gain so legacy persisted sensitivity values cannot saturate bars.
    motion.step(time_secs, vis, 1.0);
    if rect.width() < 40.0 || rect.height() < 40.0 {
        return;
    }

    let area = rect.shrink(6.0);
    let cols = ((area.width() / DOT_PITCH_PX).round() as usize).clamp(28, MAX_GRID_COLS);
    let rows = ((area.height() / DOT_PITCH_PX).round() as usize).clamp(30, MAX_GRID_ROWS);
    let step_x = area.width() / ((cols - 1) as f32).max(1.0);
    let step_y = area.height() / ((rows - 1) as f32).max(1.0);
    let step_u = 1.0 / ((cols - 1) as f32).max(1.0);
    let inv_all_rows = 1.0 / ((rows - 1) as f32).max(1.0);
    let max_extra_dots = ((cols as f32) * 0.52).max(4.0);

    let tx_coupled = couple_bands(&motion.tx_bands);
    let rx_coupled = couple_bands(&motion.rx_bands);

    let t = time_secs as f32;
    let tx_e = motion.tx_env;
    let rx_e = motion.rx_env;

    let mut pulse_tx_cols = [0.0_f32; MAX_GRID_COLS];
    let mut pulse_rx_cols = [0.0_f32; MAX_GRID_COLS];
    for ix in 0..cols {
        let u = (ix as f32) * step_u;
        pulse_tx_cols[ix] = motion.pulse_field_left_to_right(u);
        pulse_rx_cols[ix] = motion.pulse_field_right_to_left(u);
    }

    for iy in 0..rows {
        let v_up = 1.0 - (iy as f32) * inv_all_rows;
        let py = area.top() + (iy as f32) * step_y;
        let tx_val = sample_row_spectrum(&tx_coupled, cfg.style, v_up);
        let rx_val = sample_row_spectrum(&rx_coupled, cfg.style, v_up);

        for ix in 0..cols {
            let u = (ix as f32) * step_u;
            let from_right = 1.0 - u;
            let px = area.left() + (ix as f32) * step_x;

            // Continuous living wave cloth across 100% of the panel + directional voice ripples.
            let ambient = (u * 5.4 - t * 1.15 + v_up * 3.2).sin() * 0.55
                + (v_up * 4.6 + t * 0.82 + u * 2.1).cos() * 0.45;
            let tx_train = (u * 16.0 - t * 4.8 + v_up * 2.0).sin();
            let rx_train = (from_right * 16.0 - t * 4.8 + v_up * 2.0).sin();
            let p_tx = pulse_tx_cols[ix];
            let p_rx = pulse_rx_cols[ix];

            // Keep outer baseline marker columns horizontally anchored for a crisp vertical scale
            // while still riding the vertical wave undulation of the cloth.
            let edge_pin = if ix == 0 || ix + 1 == cols { 0.25 } else { 1.0 };
            let dx = (ambient * 0.55 + (tx_train * tx_e - rx_train * rx_e) * 1.25) * edge_pin;
            let dy =
                ambient * 1.40 + (tx_train * tx_e + rx_train * rx_e) * 2.20 + (p_tx - p_rx) * 1.80;

            let tx_fill = bar_dot_fill(ix, tx_val, max_extra_dots);
            let rx_fill = bar_dot_fill(cols - 1 - ix, rx_val, max_extra_dots);

            let (radius, color) = if tx_fill > 0.01 || rx_fill > 0.01 {
                let tx_w = tx_fill * (0.45 + 0.55 * tx_val);
                let rx_w = rx_fill * (0.45 + 0.55 * rx_val);
                let sum_w = (tx_w + rx_w).max(0.001);
                let mix = rx_w / sum_w;
                let fill_max = tx_fill.max(rx_fill);
                let level_boost = (tx_val * tx_fill).max(rx_val * rx_fill);

                let r = 1.25 + fill_max * 0.40 + level_boost * 1.15;
                let alpha = (0.14 + fill_max * 0.32 + level_boost * 0.38).min(0.84) * GRID_OPACITY;
                (r, blend_tx_rx(pal, mix, alpha))
            } else {
                let wave_glow = ((p_tx + p_rx) * 0.5
                    + (tx_train.max(0.0) * tx_e + rx_train.max(0.0) * rx_e) * 0.28)
                    .min(1.0);
                let breath = 0.5 + 0.5 * ambient;
                let r = 1.20 + breath * 0.20 + wave_glow * 0.45;
                let base_alpha = (0.21 + breath * 0.08 + wave_glow * 0.16).min(0.46) * GRID_OPACITY;
                (r, pal.fg_muted.gamma_multiply(base_alpha))
            };

            painter.circle_filled(Pos2::new(px + dx, py + dy), radius, color);
        }
    }
}

fn blend_tx_rx(pal: &GnomeYaruPalette, mix: f32, alpha: f32) -> Color32 {
    let m = mix.clamp(0.0, 1.0);
    let a = pal.accent_yaru;
    let b = pal.blue_peer;
    let r = a.r() as f32 + (b.r() as f32 - a.r() as f32) * m;
    let g = a.g() as f32 + (b.g() as f32 - a.g() as f32) * m;
    let bl = a.b() as f32 + (b.b() as f32 - a.b() as f32) * m;

    Color32::from_rgba_unmultiplied(
        r.round() as u8,
        g.round() as u8,
        bl.round() as u8,
        (alpha.clamp(0.0, 1.0) * 255.0) as u8,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motion_state_smooths_sixteen_bands_and_spawns_wave_crests() {
        let mut motion = VisualizerMotionState::default();
        let initial = VoiceVisSnapshot::default();
        motion.step(1.0, &initial, 1.0);

        let mut tx_bands = [0.05_f32; VIS_SPECTRUM_BANDS];
        tx_bands[1] = 0.82;
        let mut rx_bands = [0.04_f32; VIS_SPECTRUM_BANDS];
        rx_bands[14] = 0.76;

        let speech = VoiceVisSnapshot {
            tx_rms: 0.65,
            tx_bands,
            tx_frame_seq: 1,
            rx_rms: 0.52,
            rx_bands,
            rx_frame_seq: 1,
        };

        for i in 1..=6 {
            let t = 1.0 + (i as f64) * 0.03;
            let s = VoiceVisSnapshot {
                tx_frame_seq: if i == 1 { 1 } else { 2 },
                rx_frame_seq: if i == 1 { 1 } else { 2 },
                ..speech
            };
            motion.step(t, &s, 1.0);
        }

        assert!(motion.tx_env > 0.40);
        assert!(motion.rx_env > 0.30);
        assert!(motion.tx_bands[1] > motion.tx_bands[12]);
        assert!(motion.rx_bands[14] > motion.rx_bands[2]);
        assert!(motion.pulse_field_left_to_right(0.22) > 0.05);
        assert!(motion.pulse_field_right_to_left(0.78) > 0.05);
    }

    #[test]
    fn spectrum_bars_and_center_wings_have_always_on_minimum_markers_and_zero_gaps() {
        // Minimum baseline marker (`dist_cols == 0`) is always 1.0 even in complete silence (`val == 0.0`),
        // and bar fill is monotonically non-increasing across columns (zero horizontal holes).
        assert_eq!(bar_dot_fill(0, 0.0, 18.0), 1.0);
        assert_eq!(bar_dot_fill(1, 0.0, 18.0), 0.0);
        for step in 0..=10 {
            let val = (step as f32) * 0.1;
            let mut prev = 1.0_f32;
            for col in 0..36 {
                let cur = bar_dot_fill(col, val, 18.0);
                assert!(
                    cur <= prev + 1e-6,
                    "horizontal gap detected at col {col} for val={val}: {cur} > {prev}"
                );
                prev = cur;
            }
        }

        // Comb-like harmonic excitation (bands 5 and 7 active, band 6 weaker) remains strictly
        // positive between harmonics thanks to positive neighbor coupling (zero vertical holes).
        let mut harmonics = [0.0_f32; VIS_SPECTRUM_BANDS];
        harmonics[5] = 0.80;
        harmonics[7] = 0.80;
        let coupled = couple_bands(&harmonics);
        assert!(coupled[6] > 0.25);

        let center_val = sample_row_spectrum(&coupled, VisualizerStyle::CenterWings, 0.5);
        assert!(center_val > 0.40);

        let mut bass = [0.0_f32; VIS_SPECTRUM_BANDS];
        bass[0] = 0.85;
        let coupled_bass = couple_bands(&bass);
        assert!(sample_row_spectrum(&coupled_bass, VisualizerStyle::SpectrumBars, 0.0) > 0.50);
        assert_eq!(
            sample_row_spectrum(&coupled_bass, VisualizerStyle::SpectrumBars, 1.0),
            0.0
        );
    }
}
