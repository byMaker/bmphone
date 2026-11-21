//! MODULE_CONTRACT: Lock-free atomic voice telemetry (`SharedVoiceTelemetry`, `VoiceVisSnapshot`) feeding the 4 60-FPS dot-array visualizers (`DotMatrixWave`, `SilkParticleFlow`, `CloudTransfer`, `MirrorHorizon`).
//! INVARIANTS: Fixed-point `u16` atomic storage (`0..=10_000` mapped to `0.0..=1.0`) avoids mutexes and heap allocations in audio threads.
//! SAFETY_AND_RT: Wait-free `Ordering::Relaxed` atomic loads/stores; safe to update from `20 ms` audio frames and read at `60 Hz` from UI render frames.

use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};

/// Normalized `0.0..=1.0` bidirectional voice metrics sampled by the UI visualizer.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VoiceVisSnapshot {
    /// Outbound microphone RMS energy (`0.0..=1.0`).
    pub tx_rms: f32,
    /// Outbound 3-band energy (`[low, mid, high]`, `0.0..=1.0`).
    pub tx_bands: [f32; 3],
    /// Monotonic counter incremented on active TX voice frames (`rms > 0.0`) for outbound pulse visuals.
    pub tx_frame_seq: u64,
    /// Inbound far-end RTP playout RMS energy (`0.0..=1.0`).
    pub rx_rms: f32,
    /// Inbound 3-band energy (`[low, mid, high]`, `0.0..=1.0`).
    pub rx_bands: [f32; 3],
    /// Monotonic counter incremented on every active RX frame for packet-pulse visuals.
    pub rx_frame_seq: u64,
}

/// Lock-free atomic cell sharing [`VoiceVisSnapshot`] between `bmphone-audio` and `bmphone-app`.
#[derive(Debug, Default)]
pub struct SharedVoiceTelemetry {
    tx_rms: AtomicU16,
    tx_b0: AtomicU16,
    tx_b1: AtomicU16,
    tx_b2: AtomicU16,
    tx_seq: AtomicU64,
    rx_rms: AtomicU16,
    rx_b0: AtomicU16,
    rx_b1: AtomicU16,
    rx_b2: AtomicU16,
    rx_seq: AtomicU64,
}

impl SharedVoiceTelemetry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update_tx(&self, rms: f32, bands: [f32; 3]) {
        self.tx_rms.store(to_q10000(rms), Ordering::Relaxed);
        self.tx_b0.store(to_q10000(bands[0]), Ordering::Relaxed);
        self.tx_b1.store(to_q10000(bands[1]), Ordering::Relaxed);
        self.tx_b2.store(to_q10000(bands[2]), Ordering::Relaxed);
        if rms > 0.05 {
            self.tx_seq.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn update_rx(&self, rms: f32, bands: [f32; 3]) {
        self.rx_rms.store(to_q10000(rms), Ordering::Relaxed);
        self.rx_b0.store(to_q10000(bands[0]), Ordering::Relaxed);
        self.rx_b1.store(to_q10000(bands[1]), Ordering::Relaxed);
        self.rx_b2.store(to_q10000(bands[2]), Ordering::Relaxed);
        self.rx_seq.fetch_add(1, Ordering::Relaxed);
    }

    pub fn reset(&self) {
        self.update_tx(0.0, [0.0; 3]);
        self.rx_rms.store(0, Ordering::Relaxed);
        self.rx_b0.store(0, Ordering::Relaxed);
        self.rx_b1.store(0, Ordering::Relaxed);
        self.rx_b2.store(0, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> VoiceVisSnapshot {
        VoiceVisSnapshot {
            tx_rms: from_q10000(self.tx_rms.load(Ordering::Relaxed)),
            tx_bands: [
                from_q10000(self.tx_b0.load(Ordering::Relaxed)),
                from_q10000(self.tx_b1.load(Ordering::Relaxed)),
                from_q10000(self.tx_b2.load(Ordering::Relaxed)),
            ],
            tx_frame_seq: self.tx_seq.load(Ordering::Relaxed),
            rx_rms: from_q10000(self.rx_rms.load(Ordering::Relaxed)),
            rx_bands: [
                from_q10000(self.rx_b0.load(Ordering::Relaxed)),
                from_q10000(self.rx_b1.load(Ordering::Relaxed)),
                from_q10000(self.rx_b2.load(Ordering::Relaxed)),
            ],
            rx_frame_seq: self.rx_seq.load(Ordering::Relaxed),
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

/// Allocation-free 48 kHz 2-pole cascade speech filterbank computing RMS and `[low < 450 Hz, mid 450..2800 Hz, high > 2800 Hz]` bands.
pub fn compute_frame_vis_metrics(samples: &[i16]) -> (f32, [f32; 3]) {
    if samples.is_empty() {
        return (0.0, [0.0; 3]);
    }
    const A_LOW: f64 = 0.057;
    const A_MID: f64 = 0.310;

    let mut sum_sq = 0.0_f64;
    let mut low_sq = 0.0_f64;
    let mut mid_sq = 0.0_f64;
    let mut high_sq = 0.0_f64;

    let mut lp_low1 = 0.0_f64;
    let mut lp_low2 = 0.0_f64;
    let mut lp_mid1 = 0.0_f64;
    let mut lp_mid2 = 0.0_f64;

    for &s in samples {
        let x = (s as f64) / 32768.0;
        lp_low1 += A_LOW * (x - lp_low1);
        lp_low2 += A_LOW * (lp_low1 - lp_low2);
        lp_mid1 += A_MID * (x - lp_mid1);
        lp_mid2 += A_MID * (lp_mid1 - lp_mid2);

        let low = lp_low2;
        let mid = lp_mid2 - lp_low2;
        let high = x - lp_mid2;

        sum_sq += x * x;
        low_sq += low * low;
        mid_sq += mid * mid;
        high_sq += high * high;
    }

    let inv_n = 1.0 / (samples.len() as f64);
    let rms = (sum_sq * inv_n).sqrt() as f32;
    let rms_low = (low_sq * inv_n).sqrt() as f32;
    let rms_mid = (mid_sq * inv_n).sqrt() as f32;
    let rms_high = (high_sq * inv_n).sqrt() as f32;

    let norm_rms = rms_to_perceptual(rms, -51.0, -8.0);
    let b0 = rms_to_perceptual(rms_low, -53.0, -10.0);
    let b1 = rms_to_perceptual(rms_mid, -53.0, -10.0);
    let b2 = rms_to_perceptual(rms_high, -55.0, -12.0);
    (norm_rms, [b0, b1, b2])
}

/// Maps linear `0.0..=1.0` RMS amplitude onto perceptual logarithmic `dBFS` motion with a soft noise-floor knee.
fn rms_to_perceptual(rms: f32, floor_db: f32, ceil_db: f32) -> f32 {
    if !rms.is_finite() || rms <= 1e-6 {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    let u = ((db - floor_db) / (ceil_db - floor_db)).clamp(0.0, 1.0);
    if u < 0.15 {
        u * (u / 0.15)
    } else {
        u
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
        assert!(rms > 0.2);
        assert!(bands[0] > 0.05);

        let shared = SharedVoiceTelemetry::new();
        shared.update_tx(0.0, [0.0; 3]);
        assert_eq!(shared.snapshot().tx_frame_seq, 0);

        shared.update_tx(rms, bands);
        let snap = shared.snapshot();
        assert!((snap.tx_rms - rms).abs() < 0.001);
        assert_eq!(snap.tx_frame_seq, 1);
    }

    #[test]
    fn three_band_filterbank_separates_low_mid_and_high_voice_frequencies() {
        let synth = |freq_hz: f32| -> (f32, [f32; 3]) {
            let mut frame = [0i16; 960];
            for (i, sample) in frame.iter_mut().enumerate() {
                let phase = (i as f32) * 2.0 * std::f32::consts::PI * freq_hz / 48_000.0;
                *sample = (phase.sin() * 8_000.0) as i16;
            }
            compute_frame_vis_metrics(&frame)
        };

        let (_, low_bands) = synth(220.0);
        assert!(
            low_bands[0] > low_bands[1] && low_bands[0] > low_bands[2],
            "expected 220 Hz to dominate low band: {low_bands:?}"
        );

        let (_, mid_bands) = synth(1_200.0);
        assert!(
            mid_bands[1] > mid_bands[0] && mid_bands[1] > mid_bands[2],
            "expected 1200 Hz to dominate mid band: {mid_bands:?}"
        );

        let (_, high_bands) = synth(6_000.0);
        assert!(
            high_bands[2] > high_bands[0] && high_bands[2] > high_bands[1],
            "expected 6000 Hz to dominate high band: {high_bands:?}"
        );
    }

    #[test]
    fn normal_headset_speech_level_maps_to_clear_visible_motion() {
        // Real unboosted PipeWire headset capture often sits around -32 dBFS (~820 peak i16).
        let mut quiet_voice = [0i16; 960];
        for (i, sample) in quiet_voice.iter_mut().enumerate() {
            let phase = (i as f32) * 2.0 * std::f32::consts::PI * 340.0 / 48_000.0;
            *sample = (phase.sin() * 820.0) as i16;
        }
        let (rms, bands) = compute_frame_vis_metrics(&quiet_voice);
        assert!(
            rms > 0.35 && rms < 0.70,
            "expected -35 dBFS headset speech to produce clear visible motion, got {rms}"
        );
        assert!(bands[0] > 0.25);

        let silence = [0i16; 960];
        let (silent_rms, silent_bands) = compute_frame_vis_metrics(&silence);
        assert_eq!(silent_rms, 0.0);
        assert_eq!(silent_bands, [0.0; 3]);
    }
}
