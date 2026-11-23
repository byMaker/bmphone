//! MODULE_CONTRACT: Single-focus multi-account audio arbitration hub (`SingleFocusAudioHub`), lock-free `rtrb` SPSC hardware I/O endpoints (`RealtimeAudioEndpoints`), and `bmsip_engine::AudioPort` adapter (`EngineAudioBridge`).
//! INVARIANTS: At most one account owns the active audio slot (`focused_slot_id`); real-time `cpal` callbacks own `rtrb::Producer<i16>` / `rtrb::Consumer<i16>` directly with zero locks or allocations; unfocused accounts yield silence on capture and discard playout frames.
//! SAFETY_AND_RT: Focus switching and mute toggling use wait-free atomics (`AtomicU64`, `AtomicBool`); `RealtimeAudioEndpoints` methods are 100% wait-free, allocation-free, and panic-free for `cpal` callbacks.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use bmsip_engine::{AudioPort, PCM_FRAME_SAMPLES_48KHZ_20MS, PCM_FRAME_SAMPLES_8KHZ_20MS};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::telemetry::{
    compute_frame_vis_metrics, SharedVoiceTelemetry, VoiceVisSnapshot, VIS_SPECTRUM_BANDS,
};
use crate::CANONICAL_SAMPLE_RATE_HZ;

/// Capacity of the lock-free `48 kHz` SPSC ring buffers (`160 ms` = `8 x 20 ms` frames).
pub const SPSC_RING_CAPACITY_SAMPLES: usize = PCM_FRAME_SAMPLES_48KHZ_20MS * 8;

/// Identifies the single call currently owning microphone/speaker audio focus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFocusTarget {
    pub account_id: String,
    pub call_id: String,
}

/// Lock-free SPSC ring-buffer endpoints owned exclusively by the real-time audio / `AEC3` pipeline.
pub struct RealtimeAudioEndpoints {
    /// Pushes conditioned `48 kHz` mono PCM samples from microphone/`AEC3` toward the focused `SipEngine`.
    pub mic_tx: Producer<i16>,
    /// Pops decoded `48 kHz` far-end mono PCM samples from the focused `SipEngine` toward `AEC3`/speakers.
    pub speaker_rx: Consumer<i16>,
}

impl RealtimeAudioEndpoints {
    /// Wait-free push of captured PCM samples from the RT audio side; drops excess samples on overflow without blocking.
    pub fn push_captured_samples_rt(&mut self, samples: &[i16]) -> usize {
        let avail = self.mic_tx.slots().min(samples.len());
        if avail == 0 {
            return 0;
        }
        if let Ok(chunk) = self.mic_tx.write_chunk_uninit(avail) {
            chunk.fill_from_iter(samples[..avail].iter().copied());
            return avail;
        }
        0
    }

    /// Wait-free pop of far-end speaker PCM samples into `out` (zero-filling any underrun tail).
    pub fn pop_speaker_samples_rt(&mut self, out: &mut [i16]) -> usize {
        let avail = self.speaker_rx.slots().min(out.len());
        if avail > 0 {
            if let Ok(chunk) = self.speaker_rx.read_chunk(avail) {
                let (first, second) = chunk.as_slices();
                out[..first.len()].copy_from_slice(first);
                out[first.len()..avail].copy_from_slice(second);
                chunk.commit_all();
            }
        }
        if avail < out.len() {
            out[avail..].fill(0);
        }
        avail
    }
}

struct EngineSideQueues {
    mic_rx: Consumer<i16>,
    speaker_tx: Producer<i16>,
}

/// Shared single-focus audio hub arbitrating capture/playback across `0..N` concurrent `SipEngine`s.
pub struct SingleFocusAudioHub {
    next_slot_id: AtomicU64,
    focused_slot_id: AtomicU64,
    muted: AtomicBool,
    account_slots: Mutex<HashMap<String, u64>>,
    focus_target: Mutex<Option<AudioFocusTarget>>,
    engine_queues: Mutex<EngineSideQueues>,
    rt_endpoints: Mutex<Option<RealtimeAudioEndpoints>>,
    telemetry: SharedVoiceTelemetry,
}

impl std::fmt::Debug for SingleFocusAudioHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SingleFocusAudioHub")
            .field(
                "focused_slot_id",
                &self.focused_slot_id.load(Ordering::Relaxed),
            )
            .field("muted", &self.muted.load(Ordering::Relaxed))
            .finish()
    }
}

impl Default for SingleFocusAudioHub {
    fn default() -> Self {
        Self::new()
    }
}

impl SingleFocusAudioHub {
    pub fn new() -> Self {
        let (mic_tx, mic_rx) = RingBuffer::new(SPSC_RING_CAPACITY_SAMPLES);
        let (speaker_tx, speaker_rx) = RingBuffer::new(SPSC_RING_CAPACITY_SAMPLES);
        Self {
            next_slot_id: AtomicU64::new(1),
            focused_slot_id: AtomicU64::new(0),
            muted: AtomicBool::new(false),
            account_slots: Mutex::new(HashMap::new()),
            focus_target: Mutex::new(None),
            engine_queues: Mutex::new(EngineSideQueues { mic_rx, speaker_tx }),
            rt_endpoints: Mutex::new(Some(RealtimeAudioEndpoints { mic_tx, speaker_rx })),
            telemetry: SharedVoiceTelemetry::new(),
        }
    }

    /// Takes ownership of the lock-free [`RealtimeAudioEndpoints`] for the `cpal` + `AEC3` worker.
    pub fn take_realtime_endpoints(&self) -> Option<RealtimeAudioEndpoints> {
        self.rt_endpoints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Allocates or reuses a numeric slot for `account_id` and returns a `Box<dyn AudioPort>` for `SipEngine::spawn`.
    pub fn create_engine_bridge(self: &Arc<Self>, account_id: &str) -> Box<dyn AudioPort> {
        let slot_id = {
            let mut guard = self.account_slots.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(&existing) = guard.get(account_id) {
                existing
            } else {
                let id = self.next_slot_id.fetch_add(1, Ordering::Relaxed);
                guard.insert(account_id.to_string(), id);
                id
            }
        };
        Box::new(EngineAudioBridge {
            slot_id,
            hub: Arc::clone(self),
            tx_primed: false,
            last_tx_sample: 0,
        })
    }

    /// Grants exclusive hardware audio focus to `(account_id, call_id)`.
    pub fn acquire_focus(&self, account_id: &str, call_id: &str) {
        let slot_id = {
            let guard = self.account_slots.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(account_id).copied().unwrap_or(0)
        };
        {
            let mut target = self.focus_target.lock().unwrap_or_else(|e| e.into_inner());
            *target = Some(AudioFocusTarget {
                account_id: account_id.to_string(),
                call_id: call_id.to_string(),
            });
        }
        self.focused_slot_id.store(slot_id, Ordering::Release);
    }

    /// Releases audio focus if currently held by `(account_id, call_id)`.
    pub fn release_focus_if_matches(&self, account_id: &str, call_id: &str) {
        let mut target = self.focus_target.lock().unwrap_or_else(|e| e.into_inner());
        let matches = target
            .as_ref()
            .is_some_and(|t| t.account_id == account_id && t.call_id == call_id);
        if matches {
            *target = None;
            self.focused_slot_id.store(0, Ordering::Release);
            self.telemetry.reset();
        }
    }

    pub fn clear_focus(&self) {
        let mut target = self.focus_target.lock().unwrap_or_else(|e| e.into_inner());
        *target = None;
        self.focused_slot_id.store(0, Ordering::Release);
        self.telemetry.reset();
    }

    pub fn current_focus(&self) -> Option<AudioFocusTarget> {
        self.focus_target
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Release);
        if muted {
            self.telemetry.update_tx(0.0, [0.0; VIS_SPECTRUM_BANDS]);
        }
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Acquire)
    }

    pub fn voice_telemetry(&self) -> VoiceVisSnapshot {
        self.telemetry.snapshot()
    }

    /// Publishes an outbound (`TX`) DTMF keypress impulse onto the visualizer telemetry when `account_id` holds focus.
    pub fn record_tx_dtmf(&self, account_id: &str, digit: char) {
        let slot_id = {
            let guard = self.account_slots.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(account_id).copied().unwrap_or(0)
        };
        if self.is_slot_focused(slot_id) || self.focused_slot_id.load(Ordering::Acquire) == 0 {
            self.telemetry.record_tx_dtmf(digit);
        }
    }

    /// Publishes an inbound (`RX`) DTMF impulse onto the visualizer telemetry when `account_id` holds focus.
    pub fn record_rx_dtmf(&self, account_id: &str, digit: char) {
        let slot_id = {
            let guard = self.account_slots.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(account_id).copied().unwrap_or(0)
        };
        if self.is_slot_focused(slot_id) {
            self.telemetry.record_rx_dtmf(digit);
        }
    }

    /// Publishes live `Settings -> Audio` microphone telemetry only when no active call holds focus.
    pub fn update_monitor_tx(&self, rms: f32, bands: [f32; VIS_SPECTRUM_BANDS]) {
        if self.focused_slot_id.load(Ordering::Acquire) == 0 {
            self.telemetry.update_tx(rms, bands);
        }
    }

    /// Clears idle preview telemetry when leaving `Settings -> Audio` monitoring.
    pub fn clear_monitor_telemetry(&self) {
        if self.focused_slot_id.load(Ordering::Acquire) == 0 {
            self.telemetry.reset();
        }
    }

    fn is_slot_focused(&self, slot_id: u64) -> bool {
        slot_id != 0 && self.focused_slot_id.load(Ordering::Acquire) == slot_id
    }
}

/// Per-`SipEngine` `AudioPort` bridge gated by [`SingleFocusAudioHub`].
pub struct EngineAudioBridge {
    slot_id: u64,
    hub: Arc<SingleFocusAudioHub>,
    tx_primed: bool,
    last_tx_sample: i16,
}

impl AudioPort for EngineAudioBridge {
    fn sample_rate_hz(&self) -> u32 {
        CANONICAL_SAMPLE_RATE_HZ
    }

    fn capture_20ms(&mut self) -> [i16; PCM_FRAME_SAMPLES_8KHZ_20MS] {
        [0; PCM_FRAME_SAMPLES_8KHZ_20MS]
    }

    fn capture_frame_20ms(&mut self) -> Vec<i16> {
        const TX_PREROLL_SAMPLES: usize = PCM_FRAME_SAMPLES_48KHZ_20MS + 480; // 30 ms
        const UNDERRUN_RAMP_SAMPLES: usize = 64;

        let mut frame = vec![0i16; PCM_FRAME_SAMPLES_48KHZ_20MS];
        if !self.hub.is_slot_focused(self.slot_id) {
            self.tx_primed = false;
            self.last_tx_sample = 0;
            return frame;
        }

        let mut got_full_frame = false;
        {
            let mut queues = self
                .hub
                .engine_queues
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let avail = queues.mic_rx.slots();
            if !self.tx_primed && avail >= TX_PREROLL_SAMPLES {
                self.tx_primed = true;
            }
            if self.tx_primed && avail >= PCM_FRAME_SAMPLES_48KHZ_20MS {
                if let Ok(chunk) = queues.mic_rx.read_chunk(PCM_FRAME_SAMPLES_48KHZ_20MS) {
                    let (first, second) = chunk.as_slices();
                    frame[..first.len()].copy_from_slice(first);
                    frame[first.len()..PCM_FRAME_SAMPLES_48KHZ_20MS].copy_from_slice(second);
                    chunk.commit_all();
                    self.last_tx_sample = frame[PCM_FRAME_SAMPLES_48KHZ_20MS - 1];
                    got_full_frame = true;
                }
            } else {
                self.tx_primed = false;
            }
        }

        if !got_full_frame && self.last_tx_sample != 0 {
            let start = i32::from(self.last_tx_sample);
            for (i, sample) in frame.iter_mut().take(UNDERRUN_RAMP_SAMPLES).enumerate() {
                let remain = (UNDERRUN_RAMP_SAMPLES - i) as i32;
                *sample = ((start * remain) / (UNDERRUN_RAMP_SAMPLES as i32)) as i16;
            }
            self.last_tx_sample = 0;
        }

        if self.hub.is_muted() {
            frame.fill(0);
            self.hub.telemetry.update_tx(0.0, [0.0; VIS_SPECTRUM_BANDS]);
            return frame;
        }
        let (rms, bands) = compute_frame_vis_metrics(&frame);
        self.hub.telemetry.update_tx(rms, bands);
        frame
    }

    fn playout_20ms(&mut self, samples: &[i16]) {
        if !self.hub.is_slot_focused(self.slot_id) {
            return;
        }
        let (rms, bands) = compute_frame_vis_metrics(samples);
        self.hub.telemetry.update_rx(rms, bands);

        let mut queues = self
            .hub
            .engine_queues
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let avail = queues.speaker_tx.slots().min(samples.len());
        if avail > 0 {
            if let Ok(chunk) = queues.speaker_tx.write_chunk_uninit(avail) {
                chunk.fill_from_iter(samples[..avail].iter().copied());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focused_bridge_streams_spsc_pcm_and_updates_telemetry() {
        let hub = Arc::new(SingleFocusAudioHub::new());
        let mut rt = hub.take_realtime_endpoints().unwrap();
        let mut bridge_a = hub.create_engine_bridge("acc-a");
        let mut bridge_b = hub.create_engine_bridge("acc-b");

        hub.acquire_focus("acc-a", "call-1");

        // Push 1440 mic samples (30 ms pre-roll) from RT side -> only focused bridge_a reads them.
        let mic_in = vec![9_000i16; 1_440];
        assert_eq!(rt.push_captured_samples_rt(&mic_in), 1_440);
        let unfocused_tx = bridge_b.capture_frame_20ms();
        assert!(unfocused_tx.iter().all(|&s| s == 0));
        let focused_tx = bridge_a.capture_frame_20ms();
        assert_eq!(focused_tx[0], 9_000);
        assert!(hub.voice_telemetry().tx_rms > 0.1);

        // Playout from unfocused bridge_b is ignored; focused bridge_a feeds RT speaker consumer.
        let rx_in = vec![7_500i16; 960];
        bridge_b.playout_20ms(&rx_in);
        assert_eq!(hub.voice_telemetry().rx_frame_seq, 0);

        bridge_a.playout_20ms(&rx_in);
        assert_eq!(hub.voice_telemetry().rx_frame_seq, 1);
        let mut spk_out = [0i16; 960];
        assert_eq!(rt.pop_speaker_samples_rt(&mut spk_out), 960);
        assert_eq!(spk_out[0], 7_500);

        hub.release_focus_if_matches("acc-a", "call-1");
        assert_eq!(hub.current_focus(), None);
    }
}
