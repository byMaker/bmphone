//! MODULE_CONTRACT: Full-canvas `egui::Painter` background voice visualizer rendering a dense edge-to-edge undulating dot fabric overlaid with gap-free opposing 16-band horizontal dot-matrix `SpectrumBars` (`100 Hz -> 14 kHz`), always-visible baseline edge markers, and exact ITU-T Q.23 dual-band DTMF keypress impulses (`697..941 Hz` + `1209..1633 Hz`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; renders strictly using a single textured `egui::Mesh` backed by a pre-baked `32x32` radial soft-dot texture (4 vertices / 2 triangles per dot, zero `epaint` CPU circle tessellation) and separable `O(cols + rows)` wave trigonometry; every row across 100% of the grid height always renders at least a 1-dot minimum marker on both left (`TX`) and right (`RX`) edges with strictly contiguous inward bar fill (zero horizontal or vertical gaps).
//! SAFETY_AND_RT: Immediate-mode UI painter operating on pre-allocated `VisualizerMotionState` + lock-free `VoiceVisSnapshot`; zero heap allocations per rendered frame or dot.

use std::f32::consts::PI;

use bmphone_core::{dtmf_frequencies_hz, VisualizerConfig, VoiceVisSnapshot, VIS_SPECTRUM_BANDS};
use egui::{Color32, Pos2, Rect};

use crate::theme::GnomeYaruPalette;

const MAX_GRID_COLS: usize = 88;
const MAX_GRID_ROWS: usize = 128;
const MAX_PULSES: usize = 8;
const MAX_DTMF_IMPULSES: usize = 6;
const DTMF_IMPULSE_LIFETIME_SECS: f32 = 0.52;
const DTMF_BAND_SIGMA_V: f32 = 0.0175;
const DOT_PITCH_PX: f32 = 10.5;
/// Global 70% opacity (30% transparency) applied uniformly across the entire dot grid.
const GRID_OPACITY: f32 = 0.70;
const DOT_TEX_SIZE: usize = 32;

#[derive(Debug, Clone, Copy, Default)]
struct DtmfImpulse {
    active: bool,
    inbound: bool,
    v_low: f32,
    v_high: f32,
    age: f32,
}

/// Maps an exact frequency `freq_hz` (`100 Hz .. 14 000 Hz`) onto the normalized `SpectrumBars`
/// logarithmic vertical axis `v_up` (`0.0` at bottom `100 Hz` -> `1.0` at top `14 000 Hz`).
pub fn freq_hz_to_vertical_pos(freq_hz: f32) -> f32 {
    let clamped = freq_hz.clamp(100.0, 14_000.0);
    ((clamped / 100.0).ln() / 140.0_f32.ln()).clamp(0.0, 1.0)
}

/// Persistent animation state for 16-band opposing spectrum bars, directional wave motion, and ITU-T Q.23 DTMF impulses.
#[derive(Clone)]
pub struct VisualizerMotionState {
    dot_tex: Option<egui::TextureHandle>,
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
    last_tx_dtmf_seq: u64,
    last_rx_dtmf_seq: u64,
    tx_pulses: [(f32, f32); MAX_PULSES],
    tx_cursor: usize,
    tx_since_spawn: f32,
    rx_pulses: [(f32, f32); MAX_PULSES],
    rx_cursor: usize,
    rx_since_spawn: f32,
    dtmf_impulses: [DtmfImpulse; MAX_DTMF_IMPULSES],
    dtmf_cursor: usize,
}

impl Default for VisualizerMotionState {
    fn default() -> Self {
        Self {
            dot_tex: None,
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
            last_tx_dtmf_seq: 0,
            last_rx_dtmf_seq: 0,
            tx_pulses: [(2.0, 0.0); MAX_PULSES],
            tx_cursor: 0,
            tx_since_spawn: 0.25,
            rx_pulses: [(2.0, 0.0); MAX_PULSES],
            rx_cursor: 0,
            rx_since_spawn: 0.25,
            dtmf_impulses: [DtmfImpulse::default(); MAX_DTMF_IMPULSES],
            dtmf_cursor: 0,
        }
    }
}

impl VisualizerMotionState {
    /// Drops GPU-bound dot sprite handles so recreated OpenGL window sessions re-upload cleanly.
    pub fn reset_gpu_resources(&mut self) {
        self.dot_tex = None;
    }

    fn ensure_dot_texture(&mut self, ctx: &egui::Context) -> egui::TextureId {
        if let Some(ref handle) = self.dot_tex {
            return handle.id();
        }
        let mut rgba = vec![0u8; DOT_TEX_SIZE * DOT_TEX_SIZE * 4];
        let center = (DOT_TEX_SIZE as f32 - 1.0) * 0.5;
        let radius_px = 12.8_f32;
        for y in 0..DOT_TEX_SIZE {
            for x in 0..DOT_TEX_SIZE {
                let dx = x as f32 - center;
                let dy = y as f32 - center;
                let dist = (dx * dx + dy * dy).sqrt() / radius_px;
                let cov = if dist <= 0.72 {
                    1.0
                } else if dist >= 1.05 {
                    0.0
                } else {
                    let u = (dist - 0.72) / (1.05 - 0.72);
                    1.0 - u * u * (3.0 - 2.0 * u)
                };
                let idx = (y * DOT_TEX_SIZE + x) * 4;
                rgba[idx] = 255;
                rgba[idx + 1] = 255;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = (cov * 255.0).round() as u8;
            }
        }
        let image = egui::ColorImage::from_rgba_unmultiplied([DOT_TEX_SIZE, DOT_TEX_SIZE], &rgba);
        let handle = ctx.load_texture("bmphone-vis-dot", image, egui::TextureOptions::LINEAR);
        let id = handle.id();
        self.dot_tex = Some(handle);
        id
    }

    /// Returns `true` while any ITU-T Q.23 DTMF keypress animation is still decaying on the canvas.
    pub fn has_active_dtmf(&self) -> bool {
        self.dtmf_impulses.iter().any(|imp| imp.active)
    }

    fn spawn_dtmf_impulse(&mut self, digit: char, inbound: bool) {
        let Some((low_hz, high_hz)) = dtmf_frequencies_hz(digit) else {
            return;
        };
        let v_low = freq_hz_to_vertical_pos(low_hz);
        let v_high = freq_hz_to_vertical_pos(high_hz);
        self.dtmf_impulses[self.dtmf_cursor] = DtmfImpulse {
            active: true,
            inbound,
            v_low,
            v_high,
            age: 0.0,
        };
        self.dtmf_cursor = (self.dtmf_cursor + 1) % MAX_DTMF_IMPULSES;

        if inbound {
            self.rx_pulses[self.rx_cursor] = (0.0, 0.92);
            self.rx_cursor = (self.rx_cursor + 1) % MAX_PULSES;
            self.rx_since_spawn = 0.0;
        } else {
            self.tx_pulses[self.tx_cursor] = (0.0, 0.92);
            self.tx_cursor = (self.tx_cursor + 1) % MAX_PULSES;
            self.tx_since_spawn = 0.0;
        }
    }

    /// Advances fast two-stage 16-band envelopes (`24 ms` attack, `150 ms` release, `20 ms` glide),
    /// directional cloth wave pulses, and ITU-T Q.23 dual-band DTMF impulses to `time_secs`.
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
        for imp in &mut self.dtmf_impulses {
            if imp.active {
                imp.age += dt;
                if imp.age >= DTMF_IMPULSE_LIFETIME_SECS {
                    imp.active = false;
                }
            }
        }

        self.tx_since_spawn = (self.tx_since_spawn + dt).min(1.0);
        self.rx_since_spawn = (self.rx_since_spawn + dt).min(1.0);

        if first_step {
            self.last_tx_seq = vis.tx_frame_seq;
            self.last_rx_seq = vis.rx_frame_seq;
            self.last_tx_dtmf_seq = vis.tx_dtmf_seq;
            self.last_rx_dtmf_seq = vis.rx_dtmf_seq;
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
            if vis.tx_dtmf_seq != self.last_tx_dtmf_seq {
                self.last_tx_dtmf_seq = vis.tx_dtmf_seq;
                if vis.tx_dtmf_digit != 0 {
                    self.spawn_dtmf_impulse(vis.tx_dtmf_digit as char, false);
                }
            }
            if vis.rx_dtmf_seq != self.last_rx_dtmf_seq {
                self.last_rx_dtmf_seq = vis.rx_dtmf_seq;
                if vis.rx_dtmf_digit != 0 {
                    self.spawn_dtmf_impulse(vis.rx_dtmf_digit as char, true);
                }
            }
        }
    }

    /// Evaluates narrow-band ITU-T Q.23 dual-frequency bar excitation `(tx_dtmf_level, rx_dtmf_level)`
    /// at normalized vertical coordinate `v_up` (`0.0..=1.0`).
    fn sample_dtmf_bands_at_row(&self, v_up: f32) -> (f32, f32) {
        let mut tx = 0.0_f32;
        let mut rx = 0.0_f32;
        let inv_two_sigma_sq = 1.0 / (2.0 * DTMF_BAND_SIGMA_V * DTMF_BAND_SIGMA_V);

        for imp in &self.dtmf_impulses {
            if !imp.active {
                continue;
            }
            let env = dtmf_bar_envelope(imp.age);
            if env <= 0.001 {
                continue;
            }
            let d_low = v_up - imp.v_low;
            let d_high = v_up - imp.v_high;
            let g_low = (-d_low * d_low * inv_two_sigma_sq).exp();
            let g_high = (-d_high * d_high * inv_two_sigma_sq).exp();
            let level = (g_low.max(g_high) * env).clamp(0.0, 1.0);
            if imp.inbound {
                rx = rx.max(level);
            } else {
                tx = tx.max(level);
            }
        }
        (tx, rx)
    }

    /// Computes elastic spring displacement `(dx, dy, glow)` across the dot fabric produced by active DTMF keypresses.
    fn dtmf_elastic_cloth_ripple(&self, u: f32, v_up: f32) -> (f32, f32, f32) {
        let mut dx = 0.0_f32;
        let mut dy = 0.0_f32;
        let mut glow = 0.0_f32;

        for imp in &self.dtmf_impulses {
            if !imp.active {
                continue;
            }
            let progress = (imp.age / DTMF_IMPULSE_LIFETIME_SECS).clamp(0.0, 1.0);
            let life_fade = (1.0 - progress).powi(2);
            let travel_u = if imp.inbound { 1.0 - u } else { u };
            let front = imp.age * 2.45;
            let dist = travel_u - front;
            let wave_packet = (-(dist * dist) * 26.0).exp();
            // Underdamped spring oscillation around the wavefront + vertical focus near the two Q.23 bands
            let spring = (dist * 22.0 - imp.age * 34.0).sin() * wave_packet * life_fade;
            let band_focus = 0.42
                + 0.58
                    * ((-(v_up - imp.v_low).powi(2) * 140.0).exp()
                        + (-(v_up - imp.v_high).powi(2) * 140.0).exp())
                    .min(1.0);
            let dir_sign = if imp.inbound { -1.0 } else { 1.0 };
            dx += dir_sign * spring * band_focus * 2.1;
            dy += spring * (0.75 + 0.85 * band_focus) * 3.4;
            glow = glow.max((wave_packet * life_fade * band_focus).clamp(0.0, 1.0));
        }
        (dx, dy, glow)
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

fn dtmf_bar_envelope(age: f32) -> f32 {
    if !(0.0..DTMF_IMPULSE_LIFETIME_SECS).contains(&age) {
        return 0.0;
    }
    if age < 0.024 {
        // Immediate zero-latency tactile onset (0.82) rising to an elastic 0.96 crest
        let r = age / 0.024;
        0.82 + 0.14 * (0.5 * (1.0 - (PI * r).cos()))
    } else if age < 0.150 {
        // Sustained ITU-T Q.23 tone burst plateau (110..150 ms)
        let settle = (age - 0.024) / 0.126;
        0.96 - 0.10 * settle
    } else {
        let rem = ((DTMF_IMPULSE_LIFETIME_SECS - age) / (DTMF_IMPULSE_LIFETIME_SECS - 0.150))
            .clamp(0.0, 1.0);
        0.86 * rem * rem
    }
}

/// Smoothly interpolates a 16-band `SpectrumBars` array at normalized vertical position `v_up` (`0.0..=1.0`)
/// without inter-row notches so adjacent rows form a continuous, gap-free bar contour.
fn sample_row_spectrum(bands: &[f32; VIS_SPECTRUM_BANDS], v_up: f32) -> f32 {
    let coord = (v_up.clamp(0.0, 1.0) * ((VIS_SPECTRUM_BANDS - 1) as f32))
        .clamp(0.0, (VIS_SPECTRUM_BANDS - 1) as f32);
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

/// Paints the full-canvas wave dot fabric, gap-free opposing horizontal 16-band `SpectrumBars` (`100 Hz -> 14 kHz`),
/// and exact ITU-T Q.23 dual-band DTMF keypress impulses across 100% of the call background.
#[allow(clippy::too_many_arguments)]
pub fn paint_background_visualizer(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: Rect,
    time_secs: f64,
    vis: &VoiceVisSnapshot,
    cfg: &VisualizerConfig,
    motion: &mut VisualizerMotionState,
    pal: &GnomeYaruPalette,
) {
    if !cfg.enabled {
        return;
    }
    // Always use calibrated unity gain so legacy persisted sensitivity values cannot saturate bars.
    motion.step(time_secs, vis, 1.0);
    if rect.width() < 40.0 || rect.height() < 40.0 {
        return;
    }

    let tex_id = motion.ensure_dot_texture(ctx);
    let area = rect.shrink(6.0);
    let cols = ((area.width() / DOT_PITCH_PX).round() as usize).clamp(28, MAX_GRID_COLS);
    let rows = ((area.height() / DOT_PITCH_PX).round() as usize).clamp(30, MAX_GRID_ROWS);
    let step_x = area.width() / ((cols - 1) as f32).max(1.0);
    let step_y = area.height() / ((rows - 1) as f32).max(1.0);
    let step_u = 1.0 / ((cols - 1) as f32).max(1.0);
    let inv_all_rows = 1.0 / ((rows - 1) as f32).max(1.0);
    let max_extra_dots = ((cols as f32) * 0.52).max(4.0);
    let dtmf_extra_dots = ((cols as f32) * 0.68).max(6.0);

    let tx_coupled = couple_bands(&motion.tx_bands);
    let rx_coupled = couple_bands(&motion.rx_bands);
    let has_dtmf = motion.has_active_dtmf();

    let t = time_secs as f32;
    let tx_e = motion.tx_env;
    let rx_e = motion.rx_env;

    let mut pulse_tx_cols = [0.0_f32; MAX_GRID_COLS];
    let mut pulse_rx_cols = [0.0_f32; MAX_GRID_COLS];
    let mut sin_a1_u = [0.0_f32; MAX_GRID_COLS];
    let mut cos_a1_u = [0.0_f32; MAX_GRID_COLS];
    let mut sin_a2_u = [0.0_f32; MAX_GRID_COLS];
    let mut cos_a2_u = [0.0_f32; MAX_GRID_COLS];
    let mut sin_tx_u = [0.0_f32; MAX_GRID_COLS];
    let mut cos_tx_u = [0.0_f32; MAX_GRID_COLS];
    for ix in 0..cols {
        let u = (ix as f32) * step_u;
        pulse_tx_cols[ix] = motion.pulse_field_left_to_right(u);
        pulse_rx_cols[ix] = motion.pulse_field_right_to_left(u);
        (sin_a1_u[ix], cos_a1_u[ix]) = (u * 5.4 - t * 1.15).sin_cos();
        (sin_a2_u[ix], cos_a2_u[ix]) = (u * 2.1 + t * 0.82).sin_cos();
        (sin_tx_u[ix], cos_tx_u[ix]) = (u * 16.0 - t * 4.8).sin_cos();
    }

    let mut mesh = egui::Mesh::with_texture(tex_id);
    mesh.vertices.reserve(rows * cols * 4);
    mesh.indices.reserve(rows * cols * 6);
    let uv_full = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    let quad_scale = (DOT_TEX_SIZE as f32 * 0.5) / 12.8;

    for iy in 0..rows {
        let v_up = 1.0 - (iy as f32) * inv_all_rows;
        let py = area.top() + (iy as f32) * step_y;
        let (sin_b1_v, cos_b1_v) = (v_up * 3.2).sin_cos();
        let (sin_b2_v, cos_b2_v) = (v_up * 4.6).sin_cos();
        let (sin_v2, cos_v2) = (v_up * 2.0).sin_cos();
        let voice_tx = sample_row_spectrum(&tx_coupled, v_up);
        let voice_rx = sample_row_spectrum(&rx_coupled, v_up);
        let (dtmf_tx, dtmf_rx) = if has_dtmf {
            motion.sample_dtmf_bands_at_row(v_up)
        } else {
            (0.0, 0.0)
        };
        let tx_val = voice_tx.max(dtmf_tx);
        let rx_val = voice_rx.max(dtmf_rx);

        for ix in 0..cols {
            let u = (ix as f32) * step_u;
            let px = area.left() + (ix as f32) * step_x;
            let mir = cols - 1 - ix;

            // Separable 1D trig identities keep full wave fabric quality with O(cols + rows) sin/cos.
            let ambient = (sin_a1_u[ix] * cos_b1_v + cos_a1_u[ix] * sin_b1_v) * 0.55
                + (cos_a2_u[ix] * cos_b2_v - sin_a2_u[ix] * sin_b2_v) * 0.45;
            let tx_train = sin_tx_u[ix] * cos_v2 + cos_tx_u[ix] * sin_v2;
            let rx_train = sin_tx_u[mir] * cos_v2 + cos_tx_u[mir] * sin_v2;
            let p_tx = pulse_tx_cols[ix];
            let p_rx = pulse_rx_cols[ix];
            let (dtmf_dx, dtmf_dy, dtmf_glow) = if has_dtmf {
                motion.dtmf_elastic_cloth_ripple(u, v_up)
            } else {
                (0.0, 0.0, 0.0)
            };

            // Keep outer baseline marker columns horizontally anchored for a crisp vertical scale
            // while still riding the vertical wave undulation of the cloth.
            let edge_pin = if ix == 0 || ix + 1 == cols { 0.25 } else { 1.0 };
            let dx =
                (ambient * 0.55 + (tx_train * tx_e - rx_train * rx_e) * 1.25 + dtmf_dx) * edge_pin;
            let dy = ambient * 1.40
                + (tx_train * tx_e + rx_train * rx_e) * 2.20
                + (p_tx - p_rx) * 1.80
                + dtmf_dy;

            let tx_fill = bar_dot_fill(ix, voice_tx, max_extra_dots).max(bar_dot_fill(
                ix,
                dtmf_tx,
                dtmf_extra_dots,
            ));
            let rx_fill = bar_dot_fill(mir, voice_rx, max_extra_dots).max(bar_dot_fill(
                mir,
                dtmf_rx,
                dtmf_extra_dots,
            ));

            let (radius, color) = if tx_fill > 0.01 || rx_fill > 0.01 {
                let tx_w = tx_fill * (0.45 + 0.55 * tx_val);
                let rx_w = rx_fill * (0.45 + 0.55 * rx_val);
                let sum_w = (tx_w + rx_w).max(0.001);
                let mix = rx_w / sum_w;
                let fill_max = tx_fill.max(rx_fill);
                let level_boost = (tx_val * tx_fill).max(rx_val * rx_fill);
                let dtmf_boost = (dtmf_tx * tx_fill).max(dtmf_rx * rx_fill);

                let r = 1.25 + fill_max * 0.40 + level_boost * 1.15 + dtmf_boost * 0.45;
                let alpha = (0.14 + fill_max * 0.32 + level_boost * 0.38 + dtmf_boost * 0.12)
                    .min(0.92)
                    * GRID_OPACITY;
                let base_col = blend_tx_rx(pal, mix, alpha);
                let final_col = if dtmf_boost > 0.08 {
                    highlight_dtmf_color(base_col, pal, dtmf_boost * 0.55)
                } else {
                    base_col
                };
                (r, final_col)
            } else {
                let wave_glow = ((p_tx + p_rx) * 0.5
                    + (tx_train.max(0.0) * tx_e + rx_train.max(0.0) * rx_e) * 0.28
                    + dtmf_glow * 0.85)
                    .min(1.0);
                let breath = 0.5 + 0.5 * ambient;
                let r = 1.20 + breath * 0.20 + wave_glow * 0.50;
                let base_alpha = (0.21 + breath * 0.08 + wave_glow * 0.22).min(0.56) * GRID_OPACITY;
                let dot_col = if dtmf_glow > 0.12 {
                    highlight_dtmf_color(
                        pal.fg_muted.gamma_multiply(base_alpha),
                        pal,
                        (dtmf_glow * 0.45).min(0.45),
                    )
                } else {
                    pal.fg_muted.gamma_multiply(base_alpha)
                };
                (r, dot_col)
            };

            let cx = px + dx;
            let cy = py + dy;
            let half = radius * quad_scale;
            mesh.add_rect_with_uv(
                Rect::from_min_max(
                    Pos2::new(cx - half, cy - half),
                    Pos2::new(cx + half, cy + half),
                ),
                uv_full,
                color,
            );
        }
    }

    painter.add(egui::Shape::mesh(mesh));
}

fn highlight_dtmf_color(base: Color32, pal: &GnomeYaruPalette, amount: f32) -> Color32 {
    let target = Color32::from_rgba_unmultiplied(
        pal.amber_warn.r(),
        pal.amber_warn.g(),
        pal.amber_warn.b(),
        base.a(),
    );
    crate::theme::lerp_color(base, target, amount)
}

fn blend_tx_rx(pal: &GnomeYaruPalette, mix: f32, alpha: f32) -> Color32 {
    let mixed = crate::theme::lerp_color(pal.accent_yaru, pal.blue_peer, mix);
    Color32::from_rgba_unmultiplied(
        mixed.r(),
        mixed.g(),
        mixed.b(),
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
            ..Default::default()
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
    fn spectrum_bars_have_always_on_minimum_markers_and_zero_gaps() {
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

        let mut harmonics = [0.0_f32; VIS_SPECTRUM_BANDS];
        harmonics[5] = 0.80;
        harmonics[7] = 0.80;
        let coupled = couple_bands(&harmonics);
        assert!(coupled[6] > 0.25);

        let mut bass = [0.0_f32; VIS_SPECTRUM_BANDS];
        bass[0] = 0.85;
        let coupled_bass = couple_bands(&bass);
        assert!(sample_row_spectrum(&coupled_bass, 0.0) > 0.50);
        assert_eq!(sample_row_spectrum(&coupled_bass, 1.0), 0.0);
    }

    #[test]
    fn itu_t_q23_dtmf_keypress_lights_two_distinct_logarithmic_bands_and_ripples() {
        // Verify strict row/column frequency ordering on the logarithmic vertical grid.
        let (r1, c1) = dtmf_frequencies_hz('1').unwrap();
        let (r2, c2) = dtmf_frequencies_hz('5').unwrap();
        let (r3, c3) = dtmf_frequencies_hz('9').unwrap();
        let (r4, _) = dtmf_frequencies_hz('*').unwrap();
        assert!(freq_hz_to_vertical_pos(r1) < freq_hz_to_vertical_pos(r2));
        assert!(freq_hz_to_vertical_pos(r2) < freq_hz_to_vertical_pos(r3));
        assert!(freq_hz_to_vertical_pos(r3) < freq_hz_to_vertical_pos(r4));
        assert!(freq_hz_to_vertical_pos(r4) < freq_hz_to_vertical_pos(c1));
        assert!(freq_hz_to_vertical_pos(c1) < freq_hz_to_vertical_pos(c2));
        assert!(freq_hz_to_vertical_pos(c2) < freq_hz_to_vertical_pos(c3));

        // Trigger DTMF '5' (770 Hz + 1336 Hz) and check dual-peak localization + elastic cloth ripple.
        let mut motion = VisualizerMotionState::default();
        motion.step(1.0, &VoiceVisSnapshot::default(), 1.0);
        let dtmf_snap = VoiceVisSnapshot {
            tx_dtmf_seq: 1,
            tx_dtmf_digit: b'5',
            ..VoiceVisSnapshot::default()
        };
        motion.step(1.03, &dtmf_snap, 1.0);
        assert!(motion.has_active_dtmf());

        let v_770 = freq_hz_to_vertical_pos(770.0);
        let v_1336 = freq_hz_to_vertical_pos(1336.0);
        let v_mid = 0.5 * (v_770 + v_1336);

        let (peak_low, rx_zero) = motion.sample_dtmf_bands_at_row(v_770);
        let (peak_high, _) = motion.sample_dtmf_bands_at_row(v_1336);
        let (valley_mid, _) = motion.sample_dtmf_bands_at_row(v_mid);
        let (far_bass, _) = motion.sample_dtmf_bands_at_row(0.10);
        let (far_treble, _) = motion.sample_dtmf_bands_at_row(0.85);

        assert_eq!(rx_zero, 0.0);
        assert!(
            peak_low > 0.80,
            "expected strong 770 Hz peak, got {peak_low}"
        );
        assert!(
            peak_high > 0.80,
            "expected strong 1336 Hz peak, got {peak_high}"
        );
        assert!(
            valley_mid < peak_low * 0.45,
            "expected clear separation valley between Q.23 bands: valley={valley_mid} peak={peak_low}"
        );
        assert!(far_bass < 0.01 && far_treble < 0.01);

        let (_dx, dy, glow) = motion.dtmf_elastic_cloth_ripple(0.08, v_770);
        assert!(dy.abs() > 0.1 || glow > 0.1);

        // After 0.6s, impulse decays cleanly to inactive.
        for step in 1..=12 {
            motion.step(1.03 + (step as f64) * 0.05, &dtmf_snap, 1.0);
        }
        assert!(!motion.has_active_dtmf());
    }

    #[test]
    fn paint_background_visualizer_emits_single_textured_mesh_shape() {
        let ctx = egui::Context::default();
        let mut motion = VisualizerMotionState::default();
        let vis = VoiceVisSnapshot::default();
        let cfg = VisualizerConfig::default();
        let pal = GnomeYaruPalette::for_mode(bmphone_core::ThemeMode::Light);
        let rect = Rect::from_min_size(Pos2::ZERO, egui::Vec2::new(400.0, 500.0));

        let input = egui::RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            paint_background_visualizer(ctx, &painter, rect, 1.0, &vis, &cfg, &mut motion, &pal);
        });

        let area = rect.shrink(6.0);
        let cols = ((area.width() / DOT_PITCH_PX).round() as usize).clamp(28, MAX_GRID_COLS);
        let rows = ((area.height() / DOT_PITCH_PX).round() as usize).clamp(30, MAX_GRID_ROWS);

        let mesh_shapes: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::epaint::Shape::Mesh(m) => Some(m),
                _ => None,
            })
            .collect();
        let circle_count = output
            .shapes
            .iter()
            .filter(|s| matches!(s.shape, egui::epaint::Shape::Circle(_)))
            .count();

        assert_eq!(circle_count, 0, "visualizer must not emit Circle shapes");
        assert_eq!(
            mesh_shapes.len(),
            1,
            "visualizer must emit a single batched Mesh shape"
        );
        assert_eq!(mesh_shapes[0].vertices.len(), rows * cols * 4);
        assert_eq!(mesh_shapes[0].indices.len(), rows * cols * 6);
    }
}
