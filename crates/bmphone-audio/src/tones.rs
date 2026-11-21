//! MODULE_CONTRACT: Procedural `48 000 Hz` ringtone catalog (`RINGTONE_PRESETS`), ETSI `425 Hz` ringback generator, and speaker test chime synthesizer (`TonePlayer`).
//! INVARIANTS: `#![forbid(unsafe_code)]`; zero heap allocations or file I/O during real-time `10 ms` (`480`-sample) frame synthesis; amplitudes strictly bounded within `[-32767, 32767]` with smooth fade envelopes to prevent speaker clicks.
//! SAFETY_AND_RT: Pure oscillator/envelope math executing on fixed `480`-sample slices inside the audio worker loop.

use std::f32::consts::TAU;

use crate::{AEC3_SUBBLOCK_SAMPLES_10MS, CANONICAL_SAMPLE_RATE_HZ};

/// Metadata for a built-in procedural ringtone preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RingtonePreset {
    pub id: &'static str,
    pub label: &'static str,
}

/// Built-in ringtone catalog selectable in `Settings -> Audio`.
pub const RINGTONE_PRESETS: [RingtonePreset; 4] = [
    RingtonePreset {
        id: "yaru_soft_pulse",
        label: "Yaru Soft Pulse",
    },
    RingtonePreset {
        id: "nordic_marimba",
        label: "Nordic Marimba",
    },
    RingtonePreset {
        id: "classic_desk",
        label: "Classic Studio Bell",
    },
    RingtonePreset {
        id: "minimal_droplet",
        label: "Minimal Droplet",
    },
];

/// Looks up a [`RingtonePreset`] by ID, defaulting cleanly to `Yaru Soft Pulse`.
pub fn find_ringtone_preset(id: &str) -> RingtonePreset {
    RINGTONE_PRESETS
        .iter()
        .copied()
        .find(|p| p.id == id)
        .unwrap_or(RINGTONE_PRESETS[0])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveToneKind {
    None,
    IncomingRingtone,
    RingtonePreview,
    OutboundRingback,
    SpeakerTestChime,
    DtmfSidetone,
}

/// Stateful allocation-free `48 kHz` procedural tone generator producing `10 ms` (`480`-sample) blocks.
#[derive(Debug)]
pub struct TonePlayer {
    kind: ActiveToneKind,
    preset_id: &'static str,
    sample_cursor: u64,
    phase_a: f32,
    phase_b: f32,
    dtmf_low_hz: f32,
    dtmf_high_hz: f32,
}

impl Default for TonePlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl TonePlayer {
    pub fn new() -> Self {
        Self {
            kind: ActiveToneKind::None,
            preset_id: RINGTONE_PRESETS[0].id,
            sample_cursor: 0,
            phase_a: 0.0,
            phase_b: 0.0,
            dtmf_low_hz: 0.0,
            dtmf_high_hz: 0.0,
        }
    }

    pub fn is_active(&self) -> bool {
        self.kind != ActiveToneKind::None
    }

    pub fn active_kind(&self) -> ActiveToneKind {
        self.kind
    }

    pub fn start_incoming_ringtone(&mut self, preset_id: &str) {
        let preset = find_ringtone_preset(preset_id);
        if self.kind == ActiveToneKind::IncomingRingtone && self.preset_id == preset.id {
            return;
        }
        self.kind = ActiveToneKind::IncomingRingtone;
        self.preset_id = preset.id;
        self.reset_osc();
    }

    pub fn start_ringtone_preview(&mut self, preset_id: &str) {
        let preset = find_ringtone_preset(preset_id);
        self.kind = ActiveToneKind::RingtonePreview;
        self.preset_id = preset.id;
        self.reset_osc();
    }

    pub fn start_outbound_ringback(&mut self) {
        if self.kind == ActiveToneKind::OutboundRingback {
            return;
        }
        self.kind = ActiveToneKind::OutboundRingback;
        self.reset_osc();
    }

    pub fn start_speaker_test(&mut self) {
        self.kind = ActiveToneKind::SpeakerTestChime;
        self.reset_osc();
    }

    /// Triggers a `110 ms` ITU-T Q.23 dual-tone local sidetone for keypad feedback.
    pub fn start_dtmf_tone(&mut self, digit: char) {
        if let Some((low_hz, high_hz)) = dtmf_frequencies_hz(digit) {
            self.kind = ActiveToneKind::DtmfSidetone;
            self.dtmf_low_hz = low_hz;
            self.dtmf_high_hz = high_hz;
            self.reset_osc();
        }
    }

    pub fn stop(&mut self) {
        if self.kind != ActiveToneKind::None {
            self.kind = ActiveToneKind::None;
            self.reset_osc();
        }
    }

    fn reset_osc(&mut self) {
        self.sample_cursor = 0;
        self.phase_a = 0.0;
        self.phase_b = 0.0;
    }

    /// Generates the next `10 ms` (`480`-sample) `48 kHz` alert block; returns `true` if audio samples were emitted.
    pub fn next_block_10ms(&mut self, out: &mut [i16; AEC3_SUBBLOCK_SAMPLES_10MS]) -> bool {
        match self.kind {
            ActiveToneKind::None => {
                out.fill(0);
                false
            }
            ActiveToneKind::OutboundRingback => {
                // ETSI 425 Hz ringback: 1.0s ON / 4.0s OFF repeating
                let sr = CANONICAL_SAMPLE_RATE_HZ as f32;
                let cycle_len = (CANONICAL_SAMPLE_RATE_HZ as u64) * 5;
                let on_len = CANONICAL_SAMPLE_RATE_HZ as u64;
                for s in out.iter_mut() {
                    let pos = self.sample_cursor % cycle_len;
                    if pos < on_len {
                        let env = edge_envelope(pos, on_len, 480);
                        let val = self.phase_a.sin() * 0.16 * env;
                        self.phase_a = (self.phase_a + TAU * 425.0 / sr) % TAU;
                        *s = (val * 32767.0) as i16;
                    } else {
                        *s = 0;
                    }
                    self.sample_cursor += 1;
                }
                true
            }
            ActiveToneKind::SpeakerTestChime => {
                // Clean 0.9s two-note chime: C5 (523.25 Hz) -> E5 (659.25 Hz) -> G5 (783.99 Hz)
                let total_samples = (CANONICAL_SAMPLE_RATE_HZ as u64 * 9) / 10;
                if self.sample_cursor >= total_samples {
                    self.stop();
                    out.fill(0);
                    return false;
                }
                let sr = CANONICAL_SAMPLE_RATE_HZ as f32;
                for s in out.iter_mut() {
                    let pos = self.sample_cursor;
                    if pos < total_samples {
                        let (freq, local_pos, seg_len) = if pos < 12_000 {
                            (523.25, pos, 12_000)
                        } else if pos < 24_000 {
                            (659.25, pos - 12_000, 12_000)
                        } else {
                            (783.99, pos - 24_000, total_samples - 24_000)
                        };
                        let env = smooth_note_env(local_pos, seg_len);
                        let val =
                            (self.phase_a.sin() * 0.75 + self.phase_b.sin() * 0.25) * 0.24 * env;
                        self.phase_a = (self.phase_a + TAU * freq / sr) % TAU;
                        self.phase_b = (self.phase_b + TAU * (freq * 2.0) / sr) % TAU;
                        *s = (val * 32767.0) as i16;
                    } else {
                        *s = 0;
                    }
                    self.sample_cursor += 1;
                }
                true
            }
            ActiveToneKind::DtmfSidetone => {
                // ITU-T Q.23 dual-tone local sidetone (110 ms = 5_280 samples @ 48 kHz).
                let total_samples = 5_280u64;
                if self.sample_cursor >= total_samples {
                    self.stop();
                    out.fill(0);
                    return false;
                }
                let sr = CANONICAL_SAMPLE_RATE_HZ as f32;
                let low_hz = self.dtmf_low_hz;
                let high_hz = self.dtmf_high_hz;
                for s in out.iter_mut() {
                    let pos = self.sample_cursor;
                    if pos < total_samples {
                        let env = edge_envelope(pos, total_samples, 240);
                        let val = (self.phase_a.sin() + self.phase_b.sin()) * 0.14 * env;
                        self.phase_a = (self.phase_a + TAU * low_hz / sr) % TAU;
                        self.phase_b = (self.phase_b + TAU * high_hz / sr) % TAU;
                        *s = (val.clamp(-0.95, 0.95) * 32767.0) as i16;
                    } else {
                        *s = 0;
                    }
                    self.sample_cursor += 1;
                }
                true
            }
            ActiveToneKind::IncomingRingtone | ActiveToneKind::RingtonePreview => {
                let one_shot = self.kind == ActiveToneKind::RingtonePreview;
                let cycle_samples = (CANONICAL_SAMPLE_RATE_HZ as u64) * 3; // 3.0 s motif
                if one_shot && self.sample_cursor >= cycle_samples {
                    self.stop();
                    out.fill(0);
                    return false;
                }
                let sr = CANONICAL_SAMPLE_RATE_HZ as f32;
                let preset = self.preset_id;
                for s in out.iter_mut() {
                    let pos = self.sample_cursor % cycle_samples;
                    let sample_f = synthesize_preset_sample(
                        preset,
                        pos,
                        sr,
                        &mut self.phase_a,
                        &mut self.phase_b,
                    );
                    *s = (sample_f.clamp(-0.95, 0.95) * 32767.0) as i16;
                    self.sample_cursor += 1;
                }
                true
            }
        }
    }
}

fn synthesize_preset_sample(
    preset: &str,
    pos: u64,
    sr: f32,
    phase_a: &mut f32,
    phase_b: &mut f32,
) -> f32 {
    match preset {
        "nordic_marimba" => {
            // Warm marimba arpeggio (0.0..1.4s active, 1.4..3.0s rest)
            let notes = [440.0_f32, 554.37, 659.25, 880.0];
            let step_len = 14_400u64; // 300 ms
            let idx = (pos / step_len) as usize;
            if idx < notes.len() {
                let local = pos % step_len;
                let freq = notes[idx];
                let env = exp_pluck_env(local, step_len, 420.0);
                *phase_a = (*phase_a + TAU * freq / sr) % TAU;
                *phase_b = (*phase_b + TAU * (freq * 2.0) / sr) % TAU;
                (phase_a.sin() * 0.8 + phase_b.sin() * 0.2) * 0.25 * env
            } else {
                0.0
            }
        }
        "classic_desk" => {
            // Dual-tone 440 + 480 Hz classic studio bell Cadence (0.0..0.4s, 0.6..1.0s)
            let active_a = pos < 19_200;
            let active_b = (28_800..48_000).contains(&pos);
            if active_a || active_b {
                let (local, len) = if active_a {
                    (pos, 19_200)
                } else {
                    (pos - 28_800, 19_200)
                };
                let env = edge_envelope(local, len, 360);
                let mod_lfo = 0.7 + 0.3 * ((pos as f32) * TAU * 18.0 / sr).sin();
                *phase_a = (*phase_a + TAU * 440.0 / sr) % TAU;
                *phase_b = (*phase_b + TAU * 480.0 / sr) % TAU;
                (phase_a.sin() + phase_b.sin()) * 0.14 * env * mod_lfo
            } else {
                0.0
            }
        }
        "minimal_droplet" => {
            // Two soft pure water-drop chimes at 0.0s and 0.45s
            let active_a = pos < 18_000;
            let active_b = (21_600..42_000).contains(&pos);
            if active_a || active_b {
                let (freq, local, len) = if active_a {
                    (783.99, pos, 18_000)
                } else {
                    (1046.50, pos - 21_600, 20_400)
                };
                let env = exp_pluck_env(local, len, 300.0);
                *phase_a = (*phase_a + TAU * freq / sr) % TAU;
                phase_a.sin() * 0.26 * env
            } else {
                0.0
            }
        }
        _ => {
            // "yaru_soft_pulse": two soft warm harmonic pulses (E4+B4 -> G#4+E5)
            let active_a = pos < 26_000;
            let active_b = (31_000..66_000).contains(&pos);
            if active_a || active_b {
                let (f1, f2, local, len) = if active_a {
                    (329.63, 493.88, pos, 26_000)
                } else {
                    (415.30, 659.25, pos - 31_000, 35_000)
                };
                let env = smooth_note_env(local, len);
                *phase_a = (*phase_a + TAU * f1 / sr) % TAU;
                *phase_b = (*phase_b + TAU * f2 / sr) % TAU;
                (phase_a.sin() * 0.65 + phase_b.sin() * 0.35) * 0.24 * env
            } else {
                0.0
            }
        }
    }
}

/// Standard ITU-T Q.23 DTMF dual-tone frequencies `(row_low_hz, col_high_hz)`.
pub fn dtmf_frequencies_hz(digit: char) -> Option<(f32, f32)> {
    match digit {
        '1' => Some((697.0, 1209.0)),
        '2' => Some((697.0, 1336.0)),
        '3' => Some((697.0, 1477.0)),
        '4' => Some((770.0, 1209.0)),
        '5' => Some((770.0, 1336.0)),
        '6' => Some((770.0, 1477.0)),
        '7' => Some((852.0, 1209.0)),
        '8' => Some((852.0, 1336.0)),
        '9' => Some((852.0, 1477.0)),
        '*' => Some((941.0, 1209.0)),
        '0' => Some((941.0, 1336.0)),
        '#' => Some((941.0, 1477.0)),
        'A' | 'a' => Some((697.0, 1633.0)),
        'B' | 'b' => Some((770.0, 1633.0)),
        'C' | 'c' => Some((852.0, 1633.0)),
        'D' | 'd' => Some((941.0, 1633.0)),
        _ => None,
    }
}

fn edge_envelope(pos: u64, len: u64, ramp_samples: u64) -> f32 {
    if pos < ramp_samples {
        (pos as f32) / (ramp_samples as f32)
    } else if pos + ramp_samples > len {
        ((len - pos) as f32) / (ramp_samples as f32)
    } else {
        1.0
    }
}

fn smooth_note_env(pos: u64, len: u64) -> f32 {
    let attack = 640u64.min(len / 4).max(1);
    if pos < attack {
        (pos as f32) / (attack as f32)
    } else {
        let decay = ((len - pos) as f32) / ((len - attack).max(1) as f32);
        decay.powf(1.3)
    }
}

fn exp_pluck_env(pos: u64, len: u64, tau_ms: f32) -> f32 {
    let attack = 240u64.min(len / 4).max(1);
    let att = if pos < attack {
        (pos as f32) / (attack as f32)
    } else {
        1.0
    };
    let tail_fade = if pos + 480 > len {
        ((len - pos) as f32) / 480.0
    } else {
        1.0
    };
    let t_ms = (pos as f32) / 48.0;
    att * tail_fade * (-t_ms / tau_ms).exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_ringtones_and_test_chimes_emit_bounded_audio() {
        let mut buf = [0i16; 480];
        for preset in RINGTONE_PRESETS {
            let mut player = TonePlayer::new();
            player.start_ringtone_preview(preset.id);
            let mut max_abs = 0i32;
            for _ in 0..310 {
                if player.next_block_10ms(&mut buf) {
                    for &s in &buf {
                        max_abs = max_abs.max((s as i32).abs());
                    }
                }
            }
            assert!(max_abs > 1_000 && max_abs < 32_767);
            assert!(!player.is_active());
        }

        let mut player = TonePlayer::new();
        player.start_speaker_test();
        let mut active_blocks = 0usize;
        for _ in 0..120 {
            if player.next_block_10ms(&mut buf) {
                active_blocks += 1;
            }
        }
        assert!(active_blocks >= 80);
        assert!(!player.is_active());
    }

    #[test]
    fn dtmf_sidetone_synthesizes_110ms_dual_tone_and_stops() {
        let mut buf = [0i16; 480];
        for digit in ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '*', '#'] {
            let mut player = TonePlayer::new();
            player.start_dtmf_tone(digit);
            assert!(player.is_active());

            let mut active_blocks = 0usize;
            let mut max_abs = 0i32;
            for _ in 0..20 {
                if player.next_block_10ms(&mut buf) {
                    active_blocks += 1;
                    for &s in &buf {
                        max_abs = max_abs.max((s as i32).abs());
                    }
                }
            }
            assert_eq!(
                active_blocks, 11,
                "digit {digit} should emit 11 x 10ms blocks"
            );
            assert!(max_abs > 1_000 && max_abs < 32_767);
            assert!(!player.is_active());
        }
    }
}
