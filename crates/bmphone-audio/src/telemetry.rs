//! MODULE_CONTRACT: Lock-free atomic voice telemetry (`SharedVoiceTelemetry`, `VoiceVisSnapshot`) feeding the 4 60-FPS dot-array visualizers (`DotMatrixWave`, `SilkParticleFlow`, `CloudTransfer`, `MirrorHorizon`).
//! INVARIANTS: Fixed-point `u16` atomic storage (`0..=10_000` mapped to `0.0..=1.0`) avoids mutexes and heap allocations in audio threads.
//! SAFETY_AND_RT: Wait-free `Ordering::Relaxed` atomic loads/stores; safe to update from `20 ms` audio frames and read at `60 Hz` from UI render frames.

use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};

/// Normalized `0.0..=1.0` bidirectional voice metrics sampled by the UI visualizer.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VoiceVisSnapshot {
    /// Outbound microphone RMS energy (`0.0..=1.0`).
    pub tx_rms: f32,
    /// Outbound 3-band energy proxy (`[low, mid, high]`, `0.0..=1.0`).
    pub tx_bands: [f32; 3],
    /// Inbound far-end RTP playout RMS energy (`0.0..=1.0`).
    pub rx_rms: f32,
    /// Inbound 3-band energy proxy (`[low, mid, high]`, `0.0..=1.0`).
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

/// Allocation-free time-domain RMS and 3-band energy estimator over a 16-bit PCM frame.
pub fn compute_frame_vis_metrics(samples: &[i16]) -> (f32, [f32; 3]) {
    if samples.is_empty() {
        return (0.0, [0.0; 3]);
    }
    let mut sum_sq = 0.0_f64;
    let mut low_acc = 0.0_f64;
    let mut diff1_acc = 0.0_f64;
    let mut diff2_acc = 0.0_f64;
    let mut lp_state = 0.0_f64;
    let mut prev = 0.0_f64;
    let mut prev_diff = 0.0_f64;

    for &s in samples {
        let x = (s as f64) / 32768.0;
        sum_sq += x * x;
        lp_state = 0.88 * lp_state + 0.12 * x;
        let d1 = x - prev;
        let d2 = d1 - prev_diff;
        low_acc += lp_state.abs();
        diff1_acc += d1.abs();
        diff2_acc += d2.abs();
        prev = x;
        prev_diff = d1;
    }

    let inv_n = 1.0 / (samples.len() as f64);
    let rms = (sum_sq * inv_n).sqrt() as f32;
    let norm_rms = (rms * 3.2).clamp(0.0, 1.0);
    let b0 = ((low_acc * inv_n) as f32 * 4.0).clamp(0.0, 1.0);
    let b1 = ((diff1_acc * inv_n) as f32 * 3.0).clamp(0.0, 1.0);
    let b2 = ((diff2_acc * inv_n) as f32 * 2.2).clamp(0.0, 1.0);
    (norm_rms, [b0, b1, b2])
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
        shared.update_tx(rms, bands);
        let snap = shared.snapshot();
        assert!((snap.tx_rms - rms).abs() < 0.001);
    }
}
