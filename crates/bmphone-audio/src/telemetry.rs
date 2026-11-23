//! MODULE_CONTRACT: Lock-free 16-band logarithmic spectral voice telemetry (`SharedVoiceTelemetry`, `VoiceVisSnapshot`, `VIS_SPECTRUM_BANDS`) feeding the full-canvas opposing dot-matrix spectrum visualizers.
//! INVARIANTS: `#![forbid(unsafe_code)]`; fixed-point `u16` atomic storage (`0..=10_000` mapped to `0.0..=1.0`) avoids mutexes and heap allocations in audio threads; 16 constant-0dB-peak biquad resonators tile `100 Hz .. 14 000 Hz` logarithmically.
//! SAFETY_AND_RT: Wait-free `Ordering::Relaxed` atomic loads/stores; stack-only arithmetic (`~6 us` per `20 ms` frame).

use std::sync::atomic::{AtomicU16, AtomicU64, AtomicU8, Ordering};

/// Number of logarithmically spaced frequency bands (`100 Hz .. 14 000 Hz`) tracked per direction.
pub const VIS_SPECTRUM_BANDS: usize = 16;

/// Precomputed `48 000 Hz` RBJ constant-0dB-peak bandpass biquad coefficients `(b0, a1, a2)`
/// for `Q = 2.5` across 16 logarithmically spaced center frequencies (`f_k = 100 * 140^(k/15)` Hz):
/// `[100, 139, 193, 269, 374, 519, 722, 1004, 1395, 1939, 2696, 3748, 5211, 7244, 10071, 14000]` Hz.
#[cfg(test)]
const BIQUAD_Q: f64 = 2.5;
const BIQUAD_COEFFS_48K: [(f64, f64, f64); VIS_SPECTRUM_BANDS] = [
    (0.002_611_083_509, -1.994_606_935_526, 0.994_777_832_982), //   100.0 Hz
    (0.003_626_120_174, -1.992_417_817_338, 0.992_747_759_652), //   139.0 Hz
    (0.005_033_627_905, -1.989_296_002_462, 0.989_932_744_190), //   193.3 Hz
    (0.006_983_308_850, -1.984_805_263_839, 0.986_033_382_300), //   268.7 Hz
    (0.009_679_924_703, -1.978_273_315_778, 0.980_640_150_594), //   373.5 Hz
    (0.013_401_415_675, -1.968_640_970_864, 0.973_197_168_651), //   519.2 Hz
    (0.018_520_579_781, -1.954_202_195_708, 0.962_958_840_438), //   721.9 Hz
    (0.025_527_879_465, -1.932_153_304_425, 0.948_944_241_070), //  1003.5 Hz
    (0.035_047_700_880, -1.897_813_906_738, 0.929_904_598_240), //  1395.1 Hz
    (0.047_828_360_490, -1.843_303_588_028, 0.904_343_279_021), //  1939.4 Hz
    (0.064_660_099_476, -1.755_377_472_688, 0.870_679_801_048), //  2696.2 Hz
    (0.086_122_596_527, -1.612_134_445_714, 0.827_754_806_946), //  3748.2 Hz
    (0.111_966_152_258, -1.378_685_799_523, 0.776_067_695_485), //  5210.8 Hz
    (0.139_768_359_466, -1.003_232_012_408, 0.720_463_281_068), //  7244.0 Hz
    (0.162_236_927_349, -0.418_695_359_465, 0.675_526_145_303), // 10070.5 Hz
    (0.161_907_112_896, 0.433_828_801_495, 0.676_185_774_207),  // 14000.0 Hz
];

/// Normalized `0.0..=1.0` bidirectional 16-band voice metrics sampled at `60 FPS` by the UI visualizer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceVisSnapshot {
    /// Outbound microphone RMS energy (`0.0..=1.0`).
    pub tx_rms: f32,
    /// Outbound 16-band logarithmic spectrum (`100 Hz .. 14 kHz`, `0.0..=1.0`).
    pub tx_bands: [f32; VIS_SPECTRUM_BANDS],
    /// Monotonic counter incremented on active TX voice frames for outbound wave crests.
    pub tx_frame_seq: u64,
    /// Inbound far-end RTP playout RMS energy (`0.0..=1.0`).
    pub rx_rms: f32,
    /// Inbound 16-band logarithmic spectrum (`100 Hz .. 14 kHz`, `0.0..=1.0`).
    pub rx_bands: [f32; VIS_SPECTRUM_BANDS],
    /// Monotonic counter incremented on active RX frames for inbound wave crests.
    pub rx_frame_seq: u64,
    /// Monotonic sequence counter incremented whenever an outbound (`TX`) DTMF digit is sent.
    pub tx_dtmf_seq: u64,
    /// Most recent outbound (`TX`) DTMF digit ASCII byte (`b'0'..=b'9'`, `b'*'`, `b'#'`, `b'A'..=b'D'`, or `0`).
    pub tx_dtmf_digit: u8,
    /// Monotonic sequence counter incremented whenever an inbound (`RX`) DTMF digit is received.
    pub rx_dtmf_seq: u64,
    /// Most recent inbound (`RX`) DTMF digit ASCII byte (`0` if none).
    pub rx_dtmf_digit: u8,
}

impl Default for VoiceVisSnapshot {
    fn default() -> Self {
        Self {
            tx_rms: 0.0,
            tx_bands: [0.0; VIS_SPECTRUM_BANDS],
            tx_frame_seq: 0,
            rx_rms: 0.0,
            rx_bands: [0.0; VIS_SPECTRUM_BANDS],
            rx_frame_seq: 0,
            tx_dtmf_seq: 0,
            tx_dtmf_digit: 0,
            rx_dtmf_seq: 0,
            rx_dtmf_digit: 0,
        }
    }
}

/// Lock-free atomic cell sharing [`VoiceVisSnapshot`] between `bmphone-audio`, `bmphone-core`, and `bmphone-app`.
#[derive(Debug)]
pub struct SharedVoiceTelemetry {
    tx_rms: AtomicU16,
    tx_bands: [AtomicU16; VIS_SPECTRUM_BANDS],
    tx_seq: AtomicU64,
    rx_rms: AtomicU16,
    rx_bands: [AtomicU16; VIS_SPECTRUM_BANDS],
    rx_seq: AtomicU64,
    tx_dtmf_seq: AtomicU64,
    tx_dtmf_digit: AtomicU8,
    rx_dtmf_seq: AtomicU64,
    rx_dtmf_digit: AtomicU8,
}

impl Default for SharedVoiceTelemetry {
    fn default() -> Self {
        Self {
            tx_rms: AtomicU16::new(0),
            tx_bands: std::array::from_fn(|_| AtomicU16::new(0)),
            tx_seq: AtomicU64::new(0),
            rx_rms: AtomicU16::new(0),
            rx_bands: std::array::from_fn(|_| AtomicU16::new(0)),
            rx_seq: AtomicU64::new(0),
            tx_dtmf_seq: AtomicU64::new(0),
            tx_dtmf_digit: AtomicU8::new(0),
            rx_dtmf_seq: AtomicU64::new(0),
            rx_dtmf_digit: AtomicU8::new(0),
        }
    }
}

impl SharedVoiceTelemetry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update_tx(&self, rms: f32, bands: [f32; VIS_SPECTRUM_BANDS]) {
        self.tx_rms.store(to_q10000(rms), Ordering::Relaxed);
        for (slot, &val) in self.tx_bands.iter().zip(bands.iter()) {
            slot.store(to_q10000(val), Ordering::Relaxed);
        }
        if rms > 0.05 {
            self.tx_seq.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn update_rx(&self, rms: f32, bands: [f32; VIS_SPECTRUM_BANDS]) {
        self.rx_rms.store(to_q10000(rms), Ordering::Relaxed);
        for (slot, &val) in self.rx_bands.iter().zip(bands.iter()) {
            slot.store(to_q10000(val), Ordering::Relaxed);
        }
        if rms > 0.05 {
            self.rx_seq.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn record_tx_dtmf(&self, digit: char) {
        if digit.is_ascii() {
            self.tx_dtmf_digit.store(digit as u8, Ordering::Relaxed);
            self.tx_dtmf_seq.fetch_add(1, Ordering::Release);
        }
    }

    pub fn record_rx_dtmf(&self, digit: char) {
        if digit.is_ascii() {
            self.rx_dtmf_digit.store(digit as u8, Ordering::Relaxed);
            self.rx_dtmf_seq.fetch_add(1, Ordering::Release);
        }
    }

    pub fn reset(&self) {
        self.tx_rms.store(0, Ordering::Relaxed);
        for slot in &self.tx_bands {
            slot.store(0, Ordering::Relaxed);
        }
        self.rx_rms.store(0, Ordering::Relaxed);
        for slot in &self.rx_bands {
            slot.store(0, Ordering::Relaxed);
        }
    }

    pub fn snapshot(&self) -> VoiceVisSnapshot {
        let mut tx_b = [0.0_f32; VIS_SPECTRUM_BANDS];
        let mut rx_b = [0.0_f32; VIS_SPECTRUM_BANDS];
        for i in 0..VIS_SPECTRUM_BANDS {
            tx_b[i] = from_q10000(self.tx_bands[i].load(Ordering::Relaxed));
            rx_b[i] = from_q10000(self.rx_bands[i].load(Ordering::Relaxed));
        }
        let tx_dtmf_seq = self.tx_dtmf_seq.load(Ordering::Acquire);
        let tx_dtmf_digit = self.tx_dtmf_digit.load(Ordering::Relaxed);
        let rx_dtmf_seq = self.rx_dtmf_seq.load(Ordering::Acquire);
        let rx_dtmf_digit = self.rx_dtmf_digit.load(Ordering::Relaxed);
        VoiceVisSnapshot {
            tx_rms: from_q10000(self.tx_rms.load(Ordering::Relaxed)),
            tx_bands: tx_b,
            tx_frame_seq: self.tx_seq.load(Ordering::Relaxed),
            rx_rms: from_q10000(self.rx_rms.load(Ordering::Relaxed)),
            rx_bands: rx_b,
            rx_frame_seq: self.rx_seq.load(Ordering::Relaxed),
            tx_dtmf_seq,
            tx_dtmf_digit,
            rx_dtmf_seq,
            rx_dtmf_digit,
        }
    }
}

fn to_q10000(val: f32) -> u16 {
    if !val.is_finite() || val <= 0.0 {
        return 0;
    }
    (val.min(1.0) * 10_000.0) as u16
}

fn from_q10000(raw: u16) -> f32 {
    (raw.min(10_000) as f32) / 10_000.0
}

/// Allocation-free `48 kHz` 16-band logarithmic resonator filterbank (`100 Hz .. 14 000 Hz`).
pub fn compute_frame_vis_metrics(samples: &[i16]) -> (f32, [f32; VIS_SPECTRUM_BANDS]) {
    if samples.is_empty() {
        return (0.0, [0.0; VIS_SPECTRUM_BANDS]);
    }

    let mut sum_sq = 0.0_f64;
    let mut x1 = 0.0_f64;
    let mut x2 = 0.0_f64;
    let mut y1 = [0.0_f64; VIS_SPECTRUM_BANDS];
    let mut y2 = [0.0_f64; VIS_SPECTRUM_BANDS];
    let mut band_sq = [0.0_f64; VIS_SPECTRUM_BANDS];

    // Settle initial biquad state over first 32 samples, accumulate clean steady energy afterward.
    let skip = samples.len().min(32);
    for (idx, &s) in samples.iter().enumerate() {
        let x0 = (s as f64) * (1.0 / 32768.0);
        let dx = x0 - x2;
        x2 = x1;
        x1 = x0;
        sum_sq += x0 * x0;

        for k in 0..VIS_SPECTRUM_BANDS {
            let (b0, a1, a2) = BIQUAD_COEFFS_48K[k];
            let y0 = b0 * dx - a1 * y1[k] - a2 * y2[k];
            y2[k] = y1[k];
            y1[k] = y0;
            if idx >= skip {
                band_sq[k] += y0 * y0;
            }
        }
    }

    let inv_all = 1.0 / (samples.len() as f64);
    let inv_steady = 1.0 / ((samples.len() - skip).max(1) as f64);
    let rms = (sum_sq * inv_all).sqrt() as f32;
    let norm_rms = rms_to_perceptual(rms, -50.0, -9.0);

    let mut out_bands = [0.0_f32; VIS_SPECTRUM_BANDS];
    for k in 0..VIS_SPECTRUM_BANDS {
        let b_rms = (band_sq[k] * inv_steady).sqrt() as f32;
        // Compensate natural ~3-4 dB/oct speech spectral roll-off so consonants & upper harmonics
        // articulate with crisp visual balance alongside vowel fundamentals without saturating tones.
        let tilt_db = (k as f32) * 0.45;
        out_bands[k] = band_rms_to_perceptual(b_rms, -58.0 - tilt_db, -8.5 - tilt_db * 0.45);
    }
    (norm_rms, out_bands)
}

/// Maps broadband linear `0.0..=1.0` RMS amplitude onto perceptual `dBFS` motion with a soft noise-floor knee.
fn rms_to_perceptual(rms: f32, floor_db: f32, ceil_db: f32) -> f32 {
    if !rms.is_finite() || rms <= 1e-6 {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    let u = ((db - floor_db) / (ceil_db - floor_db)).clamp(0.0, 1.0);
    if u < 0.16 {
        u * (u / 0.16)
    } else {
        u
    }
}

/// Maps narrowband resonator RMS onto responsive visual bar excursion (`u^0.68` above noise gate)
/// so multi-band conversational speech drives clear multi-dot bars while silence stays at `0.0`.
fn band_rms_to_perceptual(rms: f32, floor_db: f32, ceil_db: f32) -> f32 {
    if !rms.is_finite() || rms <= 1e-6 {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    let u = ((db - floor_db) / (ceil_db - floor_db)).clamp(0.0, 1.0);
    if u < 0.06 {
        let gate = u * (u / 0.06);
        gate.powf(0.68)
    } else {
        u.powf(0.68)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_roundtrips_and_computes_non_zero_sine_energy() {
        let mut frame = [0i16; 960];
        for (i, sample) in frame.iter_mut().enumerate() {
            let phase = (i as f32) * 2.0 * std::f32::consts::PI * 440.0 / 48_000.0;
            *sample = (phase.sin() * 12_000.0) as i16;
        }
        let (rms, bands) = compute_frame_vis_metrics(&frame);
        assert!(rms > 0.25);
        assert!(bands[4] > 0.4 || bands[5] > 0.4);

        let shared = SharedVoiceTelemetry::new();
        shared.update_tx(0.0, [0.0; VIS_SPECTRUM_BANDS]);
        assert_eq!(shared.snapshot().tx_frame_seq, 0);

        shared.update_tx(rms, bands);
        let snap = shared.snapshot();
        assert!((snap.tx_rms - rms).abs() < 0.001);
        assert_eq!(snap.tx_frame_seq, 1);
    }

    #[test]
    fn sixteen_band_filterbank_localizes_bass_mid_and_fullband_treble() {
        for (k, &(b0, a1, a2)) in BIQUAD_COEFFS_48K.iter().enumerate() {
            let f = 100.0 * 140.0_f64.powf((k as f64) / 15.0);
            let w0 = 2.0 * std::f64::consts::PI * f / 48_000.0;
            let alpha = w0.sin() / (2.0 * BIQUAD_Q);
            let a0 = 1.0 + alpha;
            assert!((b0 - alpha / a0).abs() < 1e-9);
            assert!((a1 - (-2.0 * w0.cos()) / a0).abs() < 1e-9);
            assert!((a2 - (1.0 - alpha) / a0).abs() < 1e-9);
        }

        let peak_band_of = |freq_hz: f32| -> usize {
            let mut frame = [0i16; 960];
            for (i, sample) in frame.iter_mut().enumerate() {
                let phase = (i as f32) * 2.0 * std::f32::consts::PI * freq_hz / 48_000.0;
                *sample = (phase.sin() * 8_000.0) as i16;
            }
            let (_, bands) = compute_frame_vis_metrics(&frame);
            bands
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
                .map(|(idx, _)| idx)
                .unwrap()
        };

        let low_idx = peak_band_of(100.0);
        let mid_idx = peak_band_of(1_004.0);
        let high_idx = peak_band_of(10_000.0);
        let top_idx = peak_band_of(14_000.0);

        assert!(low_idx <= 1, "expected 100 Hz near band 0, got {low_idx}");
        assert!(
            (6..=8).contains(&mid_idx),
            "expected 1004 Hz near band 7, got {mid_idx}"
        );
        assert!(
            (13..=15).contains(&high_idx),
            "expected 10 kHz near band 14, got {high_idx}"
        );
        assert_eq!(top_idx, 15, "expected 14 kHz at top band 15, got {top_idx}");
    }

    #[test]
    fn normal_headset_speech_level_maps_to_clear_visible_motion() {
        let mut quiet_voice = [0i16; 960];
        for (i, sample) in quiet_voice.iter_mut().enumerate() {
            let phase = (i as f32) * 2.0 * std::f32::consts::PI * 374.0 / 48_000.0;
            *sample = (phase.sin() * 820.0) as i16;
        }
        let (rms, bands) = compute_frame_vis_metrics(&quiet_voice);
        assert!(
            rms > 0.30 && rms < 0.72,
            "expected -32 dBFS headset speech to produce clear visible motion, got {rms}"
        );
        assert!(bands[4] > 0.30);

        let silence = [0i16; 960];
        let (silent_rms, silent_bands) = compute_frame_vis_metrics(&silence);
        assert_eq!(silent_rms, 0.0);
        assert_eq!(silent_bands, [0.0; VIS_SPECTRUM_BANDS]);
    }
}
