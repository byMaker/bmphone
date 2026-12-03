//! MODULE_CONTRACT: Real-time `cpal` input/output stream negotiation (`open_input_stream`, `open_output_stream`), lock-free `OutputMixerState` callback mixer, Lindley cushion gating, and SPSC ring helpers.
//! INVARIANTS: `#![forbid(unsafe_code)]`; `cpal` RT callbacks touch ONLY stack buffers, wait-free `rtrb` SPSC endpoints (`voice_rx`, `tone_cmd_rx`, `custom_pcm_rx`, `retired_pcm_tx`), and atomics — zero mutexes, zero heap allocations/drops, zero syscalls, zero panics.
//! SAFETY_AND_RT: Hard real-time callback boundary; `Stream` build runs with a bounded `2 s` timeout guard.

use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{
    BufferSize, Host, SampleFormat, Stream, StreamConfig, SupportedBufferSize,
    SupportedStreamConfig, SupportedStreamConfigRange,
};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::resample::LinearResampler;
use crate::tones::{ActiveToneKind, ToneCommand, TonePlayer};
use crate::{AEC3_SUBBLOCK_SAMPLES_10MS, CANONICAL_SAMPLE_RATE_HZ};

use super::devices::{find_input_device, find_output_device};
use super::{
    HW_IN_RING_CAPACITY, OUTPUT_STREAM_WARMUP_SAMPLES, PREFERRED_HW_BUFFER_MS,
    STREAM_BUILD_TIMEOUT, TONE_CMD_RING_CAPACITY, VOICE_ONSET_FADE_SAMPLES,
    VOICE_OUT_RING_CAPACITY, VOICE_POST_CALLBACK_CUSHION_SAMPLES,
};

pub(super) struct ActiveInputStream {
    _stream: Stream,
    pub(super) sample_rate_hz: u32,
    pub(super) broken: Arc<AtomicBool>,
    pub(super) hw_in_rx: Consumer<i16>,
}

pub(super) struct ActiveOutputStream {
    _stream: Stream,
    pub(super) sample_rate_hz: u32,
    pub(super) broken: Arc<AtomicBool>,
    pub(super) voice_tx: Producer<i16>,
    pub(super) voice_active: Arc<AtomicBool>,
    pub(super) voice_epoch: Arc<AtomicU32>,
    pub(super) observed_period_48k: Arc<AtomicU32>,
    pub(super) tone_cmd_tx: Producer<ToneCommand>,
    pub(super) custom_pcm_tx: Producer<Option<Arc<[i16]>>>,
    pub(super) retired_pcm_rx: Consumer<Arc<[i16]>>,
    pub(super) tone_playing: Arc<AtomicBool>,
    pub(super) preview_playing: Arc<AtomicBool>,
    pub(super) alert_gain_q1000: Arc<AtomicU16>,
}

pub(super) struct OutputMixerState {
    out_rate_hz: u32,
    voice_rx: Consumer<i16>,
    pub(super) voice_active: Arc<AtomicBool>,
    pub(super) voice_epoch: Arc<AtomicU32>,
    pub(super) observed_period_48k: Arc<AtomicU32>,
    local_voice_epoch: u32,
    voice_primed: bool,
    cb_index: u32,
    tone_cmd_rx: Consumer<ToneCommand>,
    custom_pcm_rx: Consumer<Option<Arc<[i16]>>>,
    retired_pcm_tx: Producer<Arc<[i16]>>,
    tone_player: TonePlayer,
    pub(super) tone_playing: Arc<AtomicBool>,
    pub(super) preview_playing: Arc<AtomicBool>,
    pub(super) alert_gain_q1000: Arc<AtomicU16>,
    resampler: LinearResampler,
    stage_48k: [i16; 1_024],
    stage_len: usize,
    last_voice_sample: i16,
}

impl OutputMixerState {
    #[allow(clippy::too_many_arguments)]
    fn new(
        out_rate_hz: u32,
        voice_rx: Consumer<i16>,
        voice_active: Arc<AtomicBool>,
        voice_epoch: Arc<AtomicU32>,
        observed_period_48k: Arc<AtomicU32>,
        tone_cmd_rx: Consumer<ToneCommand>,
        custom_pcm_rx: Consumer<Option<Arc<[i16]>>>,
        retired_pcm_tx: Producer<Arc<[i16]>>,
        tone_playing: Arc<AtomicBool>,
        preview_playing: Arc<AtomicBool>,
        alert_gain_q1000: Arc<AtomicU16>,
        warmup_samples: u32,
        initial_custom_pcm: Option<Arc<[i16]>>,
    ) -> Self {
        Self {
            out_rate_hz: out_rate_hz.max(8_000),
            voice_rx,
            voice_active,
            voice_epoch,
            observed_period_48k,
            local_voice_epoch: 0,
            voice_primed: false,
            cb_index: 0,
            tone_cmd_rx,
            custom_pcm_rx,
            retired_pcm_tx,
            tone_player: TonePlayer::with_stream_warmup_and_custom(
                warmup_samples,
                initial_custom_pcm,
            ),
            tone_playing,
            preview_playing,
            alert_gain_q1000,
            resampler: LinearResampler::new(CANONICAL_SAMPLE_RATE_HZ, out_rate_hz),
            stage_48k: [0i16; 1_024],
            stage_len: 0,
            last_voice_sample: 0,
        }
    }

    /// Evaluates consumer-side Lindley queue gating once per hardware callback before pulling samples.
    ///
    /// Guarantees `cb[00]`'s initial ring-buffer prefill always emits silence while the DAC/PipeWire node
    /// settles, and arms continuous voice consumption on `cb[01+]` only when `avail >= Q_48 + 1_920` (`40 ms`).
    fn begin_callback(&mut self, total_frames: usize) {
        let q_48 = (((total_frames as u64) * (CANONICAL_SAMPLE_RATE_HZ as u64))
            .div_ceil(self.out_rate_hz as u64)) as usize;
        if self.cb_index >= 1 && q_48 > 0 {
            self.observed_period_48k
                .store((q_48 as u32).clamp(240, 4_800), Ordering::Relaxed);
        }

        let active = self.voice_active.load(Ordering::Acquire);
        let epoch = self.voice_epoch.load(Ordering::Acquire);
        if !active {
            drain_consumer(&mut self.voice_rx);
            self.voice_primed = false;
            self.local_voice_epoch = epoch;
        } else {
            if epoch != self.local_voice_epoch {
                self.local_voice_epoch = epoch;
                self.voice_primed = false;
            }
            if !self.voice_primed && self.cb_index >= 1 {
                let arm_threshold = (q_48 + VOICE_POST_CALLBACK_CUSHION_SAMPLES)
                    .min(VOICE_OUT_RING_CAPACITY.saturating_sub(960));
                if self.voice_rx.slots() >= arm_threshold {
                    self.voice_primed = true;
                }
            }
        }
        self.cb_index = self.cb_index.saturating_add(1);
    }

    fn pull_mixed_48k_chunk(&mut self, dst: &mut [i16], alert_gain: f32) {
        let n = dst.len();
        let v_got = if self.voice_primed {
            pop_consumer(&mut self.voice_rx, dst)
        } else {
            0
        };
        if v_got > 0 {
            self.last_voice_sample = dst[v_got - 1];
        }
        for sample in dst.iter_mut().skip(v_got) {
            self.last_voice_sample = ((i32::from(self.last_voice_sample) * 244) >> 8) as i16;
            *sample = self.last_voice_sample;
        }

        let mut a_buf = [0i16; 256];
        if self
            .tone_player
            .fill_samples_48k(&mut a_buf[..n], alert_gain)
        {
            for (v, &a) in dst.iter_mut().zip(a_buf[..n].iter()) {
                *v = soft_mix_i16(*v, a);
            }
        }
    }

    fn render_mono_frames(&mut self, out_frames: &mut [i16]) {
        while let Ok(next_pcm) = self.custom_pcm_rx.pop() {
            if let Some(old_arc) = self.tone_player.replace_custom_pcm(next_pcm) {
                let _ = self.retired_pcm_tx.push(old_arc);
            }
        }
        while let Ok(cmd) = self.tone_cmd_rx.pop() {
            self.tone_player.apply_command(cmd);
        }
        let alert_gain = (self.alert_gain_q1000.load(Ordering::Relaxed) as f32) * 0.001;

        if self.out_rate_hz == CANONICAL_SAMPLE_RATE_HZ {
            let mut offset = 0usize;
            while offset < out_frames.len() {
                let chunk = (out_frames.len() - offset).min(256);
                self.pull_mixed_48k_chunk(&mut out_frames[offset..offset + chunk], alert_gain);
                offset += chunk;
            }
            self.tone_playing
                .store(self.tone_player.is_active(), Ordering::Relaxed);
            self.preview_playing.store(
                self.tone_player.active_kind() == ActiveToneKind::RingtonePreview,
                Ordering::Relaxed,
            );
            return;
        }

        let mut written = 0usize;
        while written < out_frames.len() {
            if self.stage_len <= 512 {
                let free = self.stage_48k.len().saturating_sub(self.stage_len);
                let pull_n = free.min(256);
                if pull_n > 0 {
                    let start = self.stage_len;
                    let mut tmp = [0i16; 256];
                    self.pull_mixed_48k_chunk(&mut tmp[..pull_n], alert_gain);
                    self.stage_48k[start..start + pull_n].copy_from_slice(&tmp[..pull_n]);
                    self.stage_len += pull_n;
                }
            }
            if self.stage_len == 0 {
                out_frames[written..].fill(0);
                break;
            }
            let (consumed, produced) = self.resampler.process(
                &self.stage_48k[..self.stage_len],
                &mut out_frames[written..],
            );
            if consumed > 0 && consumed <= self.stage_len {
                self.stage_48k.copy_within(consumed..self.stage_len, 0);
                self.stage_len -= consumed;
            }
            written += produced;
            if consumed == 0 && produced == 0 {
                out_frames[written..].fill(0);
                break;
            }
        }
        self.tone_playing
            .store(self.tone_player.is_active(), Ordering::Relaxed);
        self.preview_playing.store(
            self.tone_player.active_kind() == ActiveToneKind::RingtonePreview,
            Ordering::Relaxed,
        );
    }
}

pub(super) fn apply_speaker_gain_and_onset_fade(
    samples: &mut [i16],
    spk_gain_q8: u16,
    fade_pos: &mut usize,
) {
    let apply_gain = (i32::from(spk_gain_q8) - 256).abs() > 2;
    let gain = i64::from(spk_gain_q8);
    for sample in samples.iter_mut() {
        let mut v = i64::from(*sample);
        if apply_gain {
            v = (v * gain) >> 8;
        }
        if *fade_pos < VOICE_ONSET_FADE_SAMPLES {
            // Smooth first non-zero onset over 64 samples (1.33 ms) to eliminate step clicks
            // when a remote tone generator (e.g. Milliwatt) begins mid-cycle.
            if v != 0 || *fade_pos > 0 {
                *fade_pos += 1;
                v = (v * (*fade_pos as i64)) / (VOICE_ONSET_FADE_SAMPLES as i64);
            }
        }
        *sample = v.clamp(-32_767, 32_767) as i16;
    }
}

fn soft_mix_i16(a: i16, b: i16) -> i16 {
    let sum = i32::from(a) + i32::from(b);
    let abs = sum.abs();
    if abs <= 26_000 {
        return sum as i16;
    }
    let excess = abs - 26_000;
    let compressed = 26_000 + (excess * 6_767) / (excess + 6_767);
    (compressed * sum.signum()).clamp(-32_767, 32_767) as i16
}

fn apply_preferred_buffer_size(cfg: &mut StreamConfig, supported_buf: &SupportedBufferSize) {
    let target_frames = ((cfg.sample_rate as u64) * (PREFERRED_HW_BUFFER_MS as u64) / 1_000)
        .clamp(240, 8_192) as u32;
    if let SupportedBufferSize::Range { min, max } = supported_buf {
        let clamped = target_frames.clamp(*min, (*max).max(*min));
        cfg.buffer_size = BufferSize::Fixed(clamped);
    }
}

fn select_preferred_input_config(
    default_cfg: Option<SupportedStreamConfig>,
    supported: &[SupportedStreamConfigRange],
) -> Option<(StreamConfig, SampleFormat)> {
    if let Some(def) = &default_cfg {
        let fmt = def.sample_format();
        if def.channels() == 1
            && def.sample_rate() == CANONICAL_SAMPLE_RATE_HZ
            && matches!(
                fmt,
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
            )
        {
            let mut cfg: StreamConfig = (*def).into();
            apply_preferred_buffer_size(&mut cfg, def.buffer_size());
            return Some((cfg, fmt));
        }
    }

    for target_ch in [1u16, 2u16] {
        for range in supported {
            let fmt = range.sample_format();
            if !matches!(
                fmt,
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
            ) {
                continue;
            }
            if range.channels() == target_ch
                && range.min_sample_rate() <= CANONICAL_SAMPLE_RATE_HZ
                && range.max_sample_rate() >= CANONICAL_SAMPLE_RATE_HZ
            {
                let chosen = range.with_sample_rate(CANONICAL_SAMPLE_RATE_HZ);
                let mut cfg: StreamConfig = chosen.into();
                apply_preferred_buffer_size(&mut cfg, chosen.buffer_size());
                return Some((cfg, fmt));
            }
        }
    }

    select_preferred_output_config(default_cfg, supported)
}

fn select_preferred_output_config(
    default_cfg: Option<SupportedStreamConfig>,
    supported: &[SupportedStreamConfigRange],
) -> Option<(StreamConfig, SampleFormat)> {
    if let Some(def) = &default_cfg {
        let fmt = def.sample_format();
        if def.sample_rate() == CANONICAL_SAMPLE_RATE_HZ
            && matches!(
                fmt,
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
            )
        {
            let mut cfg: StreamConfig = (*def).into();
            apply_preferred_buffer_size(&mut cfg, def.buffer_size());
            return Some((cfg, fmt));
        }
    }

    for range in supported {
        let fmt = range.sample_format();
        if !matches!(
            fmt,
            SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
        ) {
            continue;
        }
        if range.channels() <= 2
            && range.min_sample_rate() <= CANONICAL_SAMPLE_RATE_HZ
            && range.max_sample_rate() >= CANONICAL_SAMPLE_RATE_HZ
        {
            let chosen = range.with_sample_rate(CANONICAL_SAMPLE_RATE_HZ);
            let mut cfg: StreamConfig = chosen.into();
            apply_preferred_buffer_size(&mut cfg, chosen.buffer_size());
            return Some((cfg, fmt));
        }
    }

    default_cfg.map(|d| {
        let fmt = d.sample_format();
        let buf_range = *d.buffer_size();
        let mut cfg: StreamConfig = d.into();
        apply_preferred_buffer_size(&mut cfg, &buf_range);
        (cfg, fmt)
    })
}

pub(super) fn open_input_stream(host: &Host, preferred: Option<&str>) -> Option<ActiveInputStream> {
    let device = find_input_device(host, preferred)?;
    let default_cfg = device.default_input_config().ok();
    let fast_match = default_cfg.as_ref().is_some_and(|def| {
        def.channels() == 1
            && def.sample_rate() == CANONICAL_SAMPLE_RATE_HZ
            && matches!(
                def.sample_format(),
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
            )
    });
    let supported: Vec<SupportedStreamConfigRange> = if fast_match {
        Vec::new()
    } else {
        device
            .supported_input_configs()
            .ok()
            .map(|ranges| ranges.collect())
            .unwrap_or_default()
    };
    let (mut stream_cfg, sample_format) = select_preferred_input_config(default_cfg, &supported)?;

    for attempt in 0..2 {
        if attempt == 1 {
            if stream_cfg.buffer_size == BufferSize::Default {
                return None;
            }
            stream_cfg.buffer_size = BufferSize::Default;
        }
        let channels = (stream_cfg.channels as usize).max(1);
        let sample_rate_hz = stream_cfg.sample_rate;
        let (mut hw_in_tx, hw_in_rx) = RingBuffer::new(HW_IN_RING_CAPACITY);
        let broken = Arc::new(AtomicBool::new(false));
        let broken_err = Arc::clone(&broken);
        let err_fn = move |_err| {
            broken_err.store(true, Ordering::Release);
        };

        let built = match sample_format {
            SampleFormat::F32 => device.build_input_stream(
                stream_cfg,
                move |data: &[f32], _| {
                    push_mono_f32(&mut hw_in_tx, data, channels);
                },
                err_fn,
                Some(STREAM_BUILD_TIMEOUT),
            ),
            SampleFormat::I16 => device.build_input_stream(
                stream_cfg,
                move |data: &[i16], _| {
                    push_mono_i16(&mut hw_in_tx, data, channels);
                },
                err_fn,
                Some(STREAM_BUILD_TIMEOUT),
            ),
            SampleFormat::U16 => device.build_input_stream(
                stream_cfg,
                move |data: &[u16], _| {
                    push_mono_u16(&mut hw_in_tx, data, channels);
                },
                err_fn,
                Some(STREAM_BUILD_TIMEOUT),
            ),
            _ => return None,
        };

        if let Ok(stream) = built {
            if stream.play().is_ok() {
                return Some(ActiveInputStream {
                    _stream: stream,
                    sample_rate_hz,
                    broken,
                    hw_in_rx,
                });
            }
        }
    }
    None
}

pub(super) fn open_output_stream(
    host: &Host,
    preferred: Option<&str>,
    initial_alert_gain_q1000: u16,
    initial_custom_pcm: Option<Arc<[i16]>>,
) -> Option<ActiveOutputStream> {
    let device = find_output_device(host, preferred)?;
    let default_cfg = device.default_output_config().ok();
    let fast_match = default_cfg.as_ref().is_some_and(|def| {
        def.sample_rate() == CANONICAL_SAMPLE_RATE_HZ
            && matches!(
                def.sample_format(),
                SampleFormat::F32 | SampleFormat::I16 | SampleFormat::U16
            )
    });
    let supported: Vec<SupportedStreamConfigRange> = if fast_match {
        Vec::new()
    } else {
        device
            .supported_output_configs()
            .ok()
            .map(|ranges| ranges.collect())
            .unwrap_or_default()
    };
    let (mut stream_cfg, sample_format) = select_preferred_output_config(default_cfg, &supported)?;

    for attempt in 0..2 {
        if attempt == 1 {
            if stream_cfg.buffer_size == BufferSize::Default {
                return None;
            }
            stream_cfg.buffer_size = BufferSize::Default;
        }
        let channels = (stream_cfg.channels as usize).max(1);
        let out_rate_hz = stream_cfg.sample_rate;

        let (voice_tx, voice_rx) = RingBuffer::new(VOICE_OUT_RING_CAPACITY);
        let voice_active = Arc::new(AtomicBool::new(false));
        let voice_epoch = Arc::new(AtomicU32::new(0));
        let observed_period_48k = Arc::new(AtomicU32::new(AEC3_SUBBLOCK_SAMPLES_10MS as u32));

        let (tone_cmd_tx, tone_cmd_rx) = RingBuffer::new(TONE_CMD_RING_CAPACITY);
        let (custom_pcm_tx, custom_pcm_rx) = RingBuffer::new(8);
        let (retired_pcm_tx, retired_pcm_rx) = RingBuffer::new(8);
        let tone_playing = Arc::new(AtomicBool::new(false));
        let preview_playing = Arc::new(AtomicBool::new(false));
        let alert_gain_q1000 = Arc::new(AtomicU16::new(initial_alert_gain_q1000));

        let broken = Arc::new(AtomicBool::new(false));
        let broken_err = Arc::clone(&broken);
        let err_fn = move |_err| {
            broken_err.store(true, Ordering::Release);
        };

        let mut mixer = OutputMixerState::new(
            out_rate_hz,
            voice_rx,
            Arc::clone(&voice_active),
            Arc::clone(&voice_epoch),
            Arc::clone(&observed_period_48k),
            tone_cmd_rx,
            custom_pcm_rx,
            retired_pcm_tx,
            Arc::clone(&tone_playing),
            Arc::clone(&preview_playing),
            Arc::clone(&alert_gain_q1000),
            OUTPUT_STREAM_WARMUP_SAMPLES,
            initial_custom_pcm.clone(),
        );

        let built = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                stream_cfg,
                move |out: &mut [f32], _| {
                    fill_output_slice_f32(out, channels, &mut mixer);
                },
                err_fn,
                Some(STREAM_BUILD_TIMEOUT),
            ),
            SampleFormat::I16 => device.build_output_stream(
                stream_cfg,
                move |out: &mut [i16], _| {
                    fill_output_slice_i16(out, channels, &mut mixer);
                },
                err_fn,
                Some(STREAM_BUILD_TIMEOUT),
            ),
            SampleFormat::U16 => device.build_output_stream(
                stream_cfg,
                move |out: &mut [u16], _| {
                    fill_output_slice_u16(out, channels, &mut mixer);
                },
                err_fn,
                Some(STREAM_BUILD_TIMEOUT),
            ),
            _ => return None,
        };

        if let Ok(stream) = built {
            if stream.play().is_ok() {
                return Some(ActiveOutputStream {
                    _stream: stream,
                    sample_rate_hz: out_rate_hz,
                    broken,
                    voice_tx,
                    voice_active,
                    voice_epoch,
                    observed_period_48k,
                    tone_cmd_tx,
                    custom_pcm_tx,
                    retired_pcm_rx,
                    tone_playing,
                    preview_playing,
                    alert_gain_q1000,
                });
            }
        }
    }
    None
}

fn push_mono_f32(tx: &mut Producer<i16>, data: &[f32], channels: usize) {
    let mut buf = [0i16; 256];
    let mut count = 0usize;
    let ch_f = channels as f32;
    for frame in data.chunks_exact(channels) {
        let mono_f = if channels == 1 {
            frame[0]
        } else if channels == 2 {
            let a = frame[0];
            let b = frame[1];
            let aa = a.abs();
            let bb = b.abs();
            if aa.min(bb) < aa.max(bb) * 0.15 {
                if aa >= bb {
                    a
                } else {
                    b
                }
            } else {
                0.5 * (a + b)
            }
        } else {
            let mut sum = 0.0_f32;
            for &s in frame {
                sum += s;
            }
            sum / ch_f
        };
        let mono = (mono_f.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        buf[count] = mono;
        count += 1;
        if count == buf.len() {
            push_producer(tx, &buf[..count]);
            count = 0;
        }
    }
    if count > 0 {
        push_producer(tx, &buf[..count]);
    }
}

fn push_mono_i16(tx: &mut Producer<i16>, data: &[i16], channels: usize) {
    let mut buf = [0i16; 256];
    let mut count = 0usize;
    let ch_i = channels as i32;
    for frame in data.chunks_exact(channels) {
        let mono_i = if channels == 1 {
            frame[0] as i32
        } else if channels == 2 {
            let a = frame[0] as i32;
            let b = frame[1] as i32;
            let aa = a.abs();
            let bb = b.abs();
            if (aa.min(bb) as f32) < (aa.max(bb) as f32) * 0.15 {
                if aa >= bb {
                    a
                } else {
                    b
                }
            } else {
                (a + b) / 2
            }
        } else {
            let mut sum = 0i32;
            for &s in frame {
                sum += s as i32;
            }
            sum / ch_i
        };
        buf[count] = mono_i.clamp(-32768, 32767) as i16;
        count += 1;
        if count == buf.len() {
            push_producer(tx, &buf[..count]);
            count = 0;
        }
    }
    if count > 0 {
        push_producer(tx, &buf[..count]);
    }
}

fn push_mono_u16(tx: &mut Producer<i16>, data: &[u16], channels: usize) {
    let mut buf = [0i16; 256];
    let mut count = 0usize;
    let ch_i = channels as i32;
    for frame in data.chunks_exact(channels) {
        let mono_i = if channels == 1 {
            (frame[0] as i32) - 32_768
        } else if channels == 2 {
            let a = (frame[0] as i32) - 32_768;
            let b = (frame[1] as i32) - 32_768;
            let aa = a.abs();
            let bb = b.abs();
            if (aa.min(bb) as f32) < (aa.max(bb) as f32) * 0.15 {
                if aa >= bb {
                    a
                } else {
                    b
                }
            } else {
                (a + b) / 2
            }
        } else {
            let mut sum = 0i32;
            for &s in frame {
                sum += (s as i32) - 32_768;
            }
            sum / ch_i
        };
        buf[count] = mono_i.clamp(-32768, 32767) as i16;
        count += 1;
        if count == buf.len() {
            push_producer(tx, &buf[..count]);
            count = 0;
        }
    }
    if count > 0 {
        push_producer(tx, &buf[..count]);
    }
}

fn fill_output_slice_f32(out: &mut [f32], channels: usize, mixer: &mut OutputMixerState) {
    let mut mono = [0i16; 256];
    let mut frame_off = 0usize;
    let total_frames = out.len() / channels;
    mixer.begin_callback(total_frames);
    while frame_off < total_frames {
        let n = (total_frames - frame_off).min(mono.len());
        mixer.render_mono_frames(&mut mono[..n]);
        for (i, &sample) in mono.iter().enumerate().take(n) {
            let sample_f = (sample as f32) / 32768.0;
            let base = (frame_off + i) * channels;
            out[base..base + channels].fill(sample_f);
        }
        frame_off += n;
    }
}

fn fill_output_slice_i16(out: &mut [i16], channels: usize, mixer: &mut OutputMixerState) {
    let mut mono = [0i16; 256];
    let mut frame_off = 0usize;
    let total_frames = out.len() / channels;
    mixer.begin_callback(total_frames);
    while frame_off < total_frames {
        let n = (total_frames - frame_off).min(mono.len());
        mixer.render_mono_frames(&mut mono[..n]);
        for (i, &s) in mono.iter().enumerate().take(n) {
            let base = (frame_off + i) * channels;
            out[base..base + channels].fill(s);
        }
        frame_off += n;
    }
}

fn fill_output_slice_u16(out: &mut [u16], channels: usize, mixer: &mut OutputMixerState) {
    let mut mono = [0i16; 256];
    let mut frame_off = 0usize;
    let total_frames = out.len() / channels;
    mixer.begin_callback(total_frames);
    while frame_off < total_frames {
        let n = (total_frames - frame_off).min(mono.len());
        mixer.render_mono_frames(&mut mono[..n]);
        for (i, &sample) in mono.iter().enumerate().take(n) {
            let u = ((sample as i32) + 32_768).clamp(0, 65_535) as u16;
            let base = (frame_off + i) * channels;
            out[base..base + channels].fill(u);
        }
        frame_off += n;
    }
}

pub(super) fn trim_consumer_to_latest(rx: &mut Consumer<i16>, keep_max: usize) {
    let avail = rx.slots();
    if avail > keep_max {
        if let Ok(chunk) = rx.read_chunk(avail - keep_max) {
            chunk.commit_all();
        }
    }
}

pub(super) fn push_producer(tx: &mut Producer<i16>, samples: &[i16]) {
    let avail = tx.slots().min(samples.len());
    if avail == 0 {
        return;
    }
    if let Ok(chunk) = tx.write_chunk_uninit(avail) {
        chunk.fill_from_iter(samples[..avail].iter().copied());
    }
}

pub(super) fn pop_consumer(rx: &mut Consumer<i16>, out: &mut [i16]) -> usize {
    let avail = rx.slots().min(out.len());
    if avail == 0 {
        return 0;
    }
    if let Ok(chunk) = rx.read_chunk(avail) {
        let (first, second) = chunk.as_slices();
        out[..first.len()].copy_from_slice(first);
        out[first.len()..avail].copy_from_slice(second);
        chunk.commit_all();
        return avail;
    }
    0
}

pub(super) fn drain_consumer(rx: &mut Consumer<i16>) {
    let avail = rx.slots();
    if avail > 0 {
        if let Ok(chunk) = rx.read_chunk(avail) {
            chunk.commit_all();
        }
    }
}

pub(super) fn alert_gain_q1000_from_db(db: f32) -> u16 {
    if !db.is_finite() {
        return 1_000;
    }
    if db <= -55.0 {
        return 0;
    }
    let clamped = db.clamp(-24.0, 6.0);
    let linear = 10.0_f32.powf(clamped / 20.0);
    (linear * 1_000.0).round().clamp(50.0, 2_000.0) as u16
}

pub(super) fn db_to_gain_q8(db: f32, max_db: f32) -> u16 {
    if !db.is_finite() {
        return 256;
    }
    if db <= -55.0 {
        return 0;
    }
    let clamped = db.clamp(-24.0, max_db);
    let linear = 10.0_f32.powf(clamped / 20.0);
    (linear * 256.0).round().clamp(1.0, 4096.0) as u16
}

pub(super) fn compute_vu_rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sum_sq = 0.0_f64;
    for &s in samples {
        let n = (s as f64) / 32768.0;
        sum_sq += n * n;
    }
    let rms = (sum_sq / (samples.len() as f64)).sqrt() as f32;
    (rms * 3.4).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tones::RingtonePresetId;

    #[test]
    fn pipewire_1024_quantum_callbacks_play_tones_with_zero_dropouts_or_clicks() {
        for out_rate_hz in [48_000_u32, 44_100_u32] {
            let (mut voice_tx, voice_rx) = RingBuffer::new(VOICE_OUT_RING_CAPACITY);
            let voice_active = Arc::new(AtomicBool::new(false));
            let voice_epoch = Arc::new(AtomicU32::new(1));
            let observed_period_48k = Arc::new(AtomicU32::new(480));

            let (mut tone_cmd_tx, tone_cmd_rx) = RingBuffer::new(TONE_CMD_RING_CAPACITY);
            let (_custom_tx, custom_rx) = RingBuffer::new(8);
            let (retired_tx, _retired_rx) = RingBuffer::new(8);
            let tone_playing = Arc::new(AtomicBool::new(false));
            let preview_playing = Arc::new(AtomicBool::new(false));
            let alert_gain_q1000 = Arc::new(AtomicU16::new(1_000));

            let mut mixer = OutputMixerState::new(
                out_rate_hz,
                voice_rx,
                Arc::clone(&voice_active),
                Arc::clone(&voice_epoch),
                Arc::clone(&observed_period_48k),
                tone_cmd_rx,
                custom_rx,
                retired_tx,
                Arc::clone(&tone_playing),
                Arc::clone(&preview_playing),
                Arc::clone(&alert_gain_q1000),
                OUTPUT_STREAM_WARMUP_SAMPLES,
                None,
            );

            // 1. MinimalDroplet cold start under PipeWire 2 x 1024 startup burst + steady 1024 callbacks.
            tone_cmd_tx
                .push(ToneCommand::StartPreview(RingtonePresetId::MinimalDroplet))
                .expect("queue preview");
            let mut mono_stream = Vec::new();
            let mut stereo_buf = vec![0.0_f32; 1024 * 2];
            for cb in 0..45 {
                fill_output_slice_f32(&mut stereo_buf, 2, &mut mixer);
                if cb == 0 {
                    // Simulate immediate second callback in PipeWire startup burst.
                    fill_output_slice_f32(&mut stereo_buf, 2, &mut mixer);
                    mono_stream.extend(stereo_buf.iter().step_by(2).copied());
                    continue;
                }
                mono_stream.extend(stereo_buf.iter().step_by(2).copied());
            }
            assert!(tone_playing.load(Ordering::Relaxed));
            assert!(preview_playing.load(Ordering::Relaxed));

            // Check continuity and bounds across full stream (including stereo f32 callback output).
            let mut prev = 0.0_f32;
            let mut max_abs = 0.0_f32;
            for (idx, &y) in mono_stream.iter().enumerate() {
                assert!(y.is_finite() && y.abs() <= 1.0, "clipped at {idx}: {y}");
                max_abs = max_abs.max(y.abs());
                let step = (y - prev).abs();
                assert!(
                    step < 0.045,
                    "click/discontinuity at rate={out_rate_hz} idx={idx}: step={step}"
                );
                prev = y;
            }
            assert!(max_abs > 0.04 && max_abs < 0.25);

            // Verify zero mid-note dropouts during MinimalDroplet's first chime body (after warmup).
            let first_nonzero = mono_stream
                .iter()
                .position(|&s| s.abs() > 0.003)
                .expect("expected active chime samples");
            let body_len = ((10_000_u64 * (out_rate_hz as u64)) / 48_000) as usize;
            let active_body = &mono_stream[first_nonzero..first_nonzero + body_len];
            for (w_idx, win) in active_body.as_chunks::<64>().0.iter().enumerate() {
                let win_peak = win.iter().fold(0.0_f32, |acc, &v| acc.max(v.abs()));
                assert!(
                    win_peak > 0.002,
                    "detected zero-hole dropout in MinimalDroplet body at rate={out_rate_hz} win={w_idx}"
                );
            }

            // 2. Active voice + simultaneous SpeakerTest + DTMF '5' on warm stream.
            voice_active.store(true, Ordering::Release);
            let voice_phase_step = 2.0 * std::f32::consts::PI * 220.0 / 48_000.0;
            let mut voice_phase = 0.0_f32;
            let mut fade_pos = 0usize;
            let mut push_voice_960 = |tx: &mut Producer<i16>| {
                let mut chunk = [0i16; 960];
                for s in &mut chunk {
                    *s = (voice_phase.sin() * 14_000.0) as i16;
                    voice_phase += voice_phase_step;
                }
                apply_speaker_gain_and_onset_fade(&mut chunk, 256, &mut fade_pos);
                push_producer(tx, &chunk);
            };
            for _ in 0..4 {
                push_voice_960(&mut voice_tx);
            }
            tone_cmd_tx.push(ToneCommand::StartSpeakerTest).unwrap();
            let mut mixed_mono = Vec::new();
            for cb in 0..35 {
                while VOICE_OUT_RING_CAPACITY.saturating_sub(voice_tx.slots()) < 4_800 {
                    push_voice_960(&mut voice_tx);
                }
                if cb == 6 {
                    tone_cmd_tx.push(ToneCommand::StartDtmf('5')).unwrap();
                }
                fill_output_slice_f32(&mut stereo_buf, 2, &mut mixer);
                if cb == 0 || cb == 6 {
                    assert!(tone_playing.load(Ordering::Relaxed));
                    assert!(
                        !preview_playing.load(Ordering::Relaxed),
                        "speaker test / DTMF must clear preview_playing while keeping tone_playing active"
                    );
                }
                mixed_mono.extend(stereo_buf.iter().step_by(2).copied());
            }
            let mut prev_m = 0.0_f32;
            for (idx, &y) in mixed_mono.iter().enumerate() {
                assert!(y.is_finite() && y.abs() <= 1.0);
                let step = (y - prev_m).abs();
                assert!(
                    step < 0.06,
                    "voice+tone discontinuity at rate={out_rate_hz} idx={idx}: step={step}"
                );
                prev_m = y;
            }
        }
    }

    #[test]
    fn consumer_lindley_gate_prevents_cold_start_underruns_across_burst_sizes() {
        for (cb0_frames, period_frames) in [(1_920usize, 512usize), (4_800usize, 2_048usize)] {
            let (mut voice_tx, voice_rx) = RingBuffer::new(VOICE_OUT_RING_CAPACITY);
            let voice_active = Arc::new(AtomicBool::new(true));
            let voice_epoch = Arc::new(AtomicU32::new(1));
            let observed_period_48k = Arc::new(AtomicU32::new(480));
            let (_tone_tx, tone_rx) = RingBuffer::new(TONE_CMD_RING_CAPACITY);
            let (_custom_tx, custom_rx) = RingBuffer::new(8);
            let (retired_tx, _retired_rx) = RingBuffer::new(8);
            let tone_playing = Arc::new(AtomicBool::new(false));
            let preview_playing = Arc::new(AtomicBool::new(false));
            let alert_gain_q1000 = Arc::new(AtomicU16::new(1_000));

            let mut mixer = OutputMixerState::new(
                48_000,
                voice_rx,
                Arc::clone(&voice_active),
                Arc::clone(&voice_epoch),
                Arc::clone(&observed_period_48k),
                tone_rx,
                custom_rx,
                retired_tx,
                tone_playing,
                preview_playing,
                alert_gain_q1000,
                OUTPUT_STREAM_WARMUP_SAMPLES,
                None,
            );

            let omega = 2.0 * std::f64::consts::PI * 1004.0 / 48_000.0;
            let mut sample_idx = 0usize;
            let mut fade_pos = 0usize;
            let mut push_rtp_20ms = |tx: &mut Producer<i16>| {
                let mut pkt = [0i16; 960];
                for s in &mut pkt {
                    // Start at non-zero phase (pi/3) just like remote Asterisk Milliwatt!
                    *s = (((omega * (sample_idx as f64) + std::f64::consts::FRAC_PI_3).sin())
                        * 14_000.0) as i16;
                    sample_idx += 1;
                }
                apply_speaker_gain_and_onset_fade(&mut pkt, 256, &mut fade_pos);
                push_producer(tx, &pkt);
            };

            // Simulate Call #1 cold-open where 1 RTP packet (960 samples) arrived BEFORE cb[00]!
            // cb[00] requests the full ALSA buffer (`cb0_frames` = 1920 or 4800), which MUST NOT
            // prematurely swallow those 960 samples.
            push_rtp_20ms(&mut voice_tx);
            let mut cb0_buf = vec![0i16; cb0_frames];
            fill_output_slice_i16(&mut cb0_buf, 1, &mut mixer);
            assert!(cb0_buf.iter().all(|&s| s == 0));

            let mut rendered = Vec::new();
            let mut rtp_accum_frames = 0usize;
            let mut period_buf = vec![0i16; period_frames];
            for _ in 0..80 {
                // Simulate slight PipeWire cold-start DLL fast-drain (960 RTP samples per 964 consumed)
                // plus discrete 20 ms RTP arrival boundaries.
                rtp_accum_frames += period_frames;
                while rtp_accum_frames >= 964 {
                    rtp_accum_frames -= 964;
                    push_rtp_20ms(&mut voice_tx);
                }
                fill_output_slice_i16(&mut period_buf, 1, &mut mixer);
                rendered.extend_from_slice(&period_buf);
            }

            assert_eq!(
                observed_period_48k.load(Ordering::Relaxed) as usize,
                period_frames
            );
            let onset = rendered
                .iter()
                .position(|&s| s != 0)
                .expect("expected tone onset");
            // Zero clicks or mid-tone underruns from the very first sample through the end!
            let mut prev = 0i32;
            for (i, &s) in rendered[onset..].iter().enumerate() {
                let step = (i32::from(s) - prev).abs();
                assert!(
                    step <= 2_200,
                    "discontinuity at burst=({cb0_frames},{period_frames}) idx={i}: prev={prev} cur={s} step={step}"
                );
                prev = i32::from(s);
            }
        }
    }
}
