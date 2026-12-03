//! MODULE_CONTRACT: `10 ms` `48 kHz` audio DSP worker loop (`run_dsp_worker`), on-demand stream open/close hysteresis, clock-drift compensation, `AEC3` + `VoiceDsp` chaining, 5-WAV diagnostic dump recording, and 3-second microphone self-test.
//! INVARIANTS: `#![forbid(unsafe_code)]`; steady-state `10 ms` ticks operate on pre-allocated buffers; far-end render feeds `AEC3` immediately before speaker ring push, and raw mic capture passes through `AEC3` before software mute and `AudioPort`.
//! SAFETY_AND_RT: Dedicated non-blocking `10 ms` worker thread (`bmphone-audio-dsp`); drops retired custom-ringtone `Arc<[i16]>` buffers outside the RT callback thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use bmsip_media::condition_mic_frame;

use crate::aec3::Aec3Metrics;
use crate::aec_backends::MultiBackendAec;
use crate::aec_dump::{
    now_epoch_ms_u64, spawn_save_aec_dump, AecDumpMeta, AecDumpRecorder, AecDumpTick,
};
use crate::resample::{DriftCompensator, LinearResampler};
use crate::router::{RealtimeAudioEndpoints, SingleFocusAudioHub, SPSC_RING_CAPACITY_SAMPLES};
use crate::tones::{RingtonePresetId, ToneCommand};
use crate::voice_dsp::{RxVoiceNormalizer, TxVoiceProcessor};
use crate::{AEC3_SUBBLOCK_SAMPLES_10MS, CANONICAL_SAMPLE_RATE_HZ};

use super::devices::spawn_async_device_enum;
use super::streams::{
    alert_gain_q1000_from_db, apply_speaker_gain_and_onset_fade, compute_vu_rms, db_to_gain_q8,
    drain_consumer, open_input_stream, open_output_stream, pop_consumer, push_producer,
    trim_consumer_to_latest, ActiveInputStream, ActiveOutputStream,
};
use super::{
    AlertToneMode, AudioCallState, AudioEngineSettings, MicTestPhase, RuntimeCommand,
    SharedAudioState, CAPTURE_STAGE_MAX_SAMPLES, CAPTURE_STAGE_TRIM_TO, DSP_TICK,
    IDLE_CLOSE_HYSTERESIS_TICKS, MIC_TEST_DURATION_SAMPLES, REOPEN_BACKOFF_TICKS,
    TONE_HOLD_GUARD_TICKS, VOICE_OUT_RING_CAPACITY, VOICE_POST_CALLBACK_CUSHION_SAMPLES,
};

enum MicTestWorkerState {
    Idle,
    Recording { cursor: usize },
    PlayingBack { cursor: usize },
}

pub(super) fn run_dsp_worker(
    hub: Arc<SingleFocusAudioHub>,
    mut endpoints: Option<RealtimeAudioEndpoints>,
    mut settings: AudioEngineSettings,
    cmd_rx: Receiver<RuntimeCommand>,
    shared: Arc<SharedAudioState>,
) {
    let host = cpal::default_host();
    let enum_in_flight = Arc::new(AtomicBool::new(false));
    spawn_async_device_enum(&shared, &enum_in_flight);
    let _ = thread::Builder::new()
        .name("bmphone-ringtone-init".to_string())
        .spawn(crate::tones::warm_embedded_ringtones);

    let mut call_state = AudioCallState::default();
    let mut prev_voice_active = false;
    let mut prev_want_voice_out = false;
    let mut voice_epoch_counter: u32 = 1;
    let mut voice_fade_pos: usize = 0;
    let mut monitor_active = false;
    let mut aec3 = MultiBackendAec::new(settings.aec_engine);
    let mut tx_dsp = TxVoiceProcessor::new(
        settings.mic_agc,
        settings.mic_noise_suppression,
        !settings.aec3_enabled,
    );
    let mut rx_dsp = RxVoiceNormalizer::new(settings.speaker_agc);
    let mut far_render_hold_ticks: u8 = 0;
    let mut in_resampler = LinearResampler::new(CANONICAL_SAMPLE_RATE_HZ, CANONICAL_SAMPLE_RATE_HZ);
    let mut in_drift = DriftCompensator::with_bounds(160, 6_720);
    let mut out_drift = DriftCompensator::with_bounds(1_440, 3_840);
    let mut active_call_alert = AlertToneMode::None;
    let mut pending_tone_cmd: Option<ToneCommand> = None;
    let mut tone_hold_ticks = 0u16;
    let mut preview_hold_ticks = 0u16;

    // Pre-allocated worker buffers (zero allocation inside steady-state 10 ms ticks).
    let mut capture_stage = vec![0i16; CAPTURE_STAGE_MAX_SAMPLES + 2_048];
    let mut capture_stage_len = 0usize;
    let mut hw_raw_scratch = [0i16; 2_048];
    let mut resampled_scratch = [0i16; 2_048];
    let mut mic_test_buf = vec![0i16; MIC_TEST_DURATION_SAMPLES];
    let mut mic_test_state = MicTestWorkerState::Idle;

    let mut active_input: Option<ActiveInputStream> = None;
    let mut active_output: Option<ActiveOutputStream> = None;
    let mut input_idle_ticks = 0u16;
    let mut output_idle_ticks = 0u16;
    let mut input_retry_backoff = 0u16;
    let mut output_retry_backoff = 0u16;
    let mut aec_publish_ticks = 0u8;
    let mut dump_recorder = AecDumpRecorder::new();

    let mut next_tick = Instant::now();

    loop {
        let mut shutdown = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                RuntimeCommand::ApplySettings(next) => {
                    if next.input_device != settings.input_device {
                        active_input = None;
                        capture_stage_len = 0;
                        input_retry_backoff = 0;
                    }
                    if next.output_device != settings.output_device {
                        active_output = None;
                        output_retry_backoff = 0;
                    }
                    if let Some(out) = active_output.as_ref() {
                        out.alert_gain_q1000.store(
                            alert_gain_q1000_from_db(next.speaker_gain_db),
                            Ordering::Relaxed,
                        );
                    }
                    if next.aec_engine != settings.aec_engine {
                        aec3.set_kind(next.aec_engine);
                    } else if next.aec3_enabled != settings.aec3_enabled {
                        aec3.reset();
                    }
                    tx_dsp.set_mode(
                        next.mic_agc,
                        next.mic_noise_suppression,
                        !(call_state.voice_active && next.aec3_enabled),
                    );
                    rx_dsp.set_level(next.speaker_agc);
                    let custom_changed = next.custom_ringtone_pcm.as_ref().map(Arc::as_ptr)
                        != settings.custom_ringtone_pcm.as_ref().map(Arc::as_ptr);
                    if custom_changed {
                        if let Some(out) = active_output.as_mut() {
                            while out.retired_pcm_rx.pop().is_ok() {}
                            let _ = out.custom_pcm_tx.push(next.custom_ringtone_pcm.clone());
                        }
                    }
                    if next.ringtone_id != settings.ringtone_id
                        && active_call_alert == AlertToneMode::IncomingRingtone
                    {
                        dispatch_tone_cmd(
                            ToneCommand::StartIncoming(RingtonePresetId::from_str_id(
                                &next.ringtone_id,
                            )),
                            &mut active_output,
                            &mut pending_tone_cmd,
                            &mut tone_hold_ticks,
                        );
                    }
                    settings = next;
                }
                RuntimeCommand::SetCallState(next_call) => {
                    call_state = next_call;
                    if call_state.alert_tone != active_call_alert {
                        active_call_alert = call_state.alert_tone;
                        match call_state.alert_tone {
                            AlertToneMode::IncomingRingtone => {
                                clear_preview_flag(
                                    &mut preview_hold_ticks,
                                    &active_output,
                                    &shared,
                                );
                                dispatch_tone_cmd(
                                    ToneCommand::StartIncoming(RingtonePresetId::from_str_id(
                                        &settings.ringtone_id,
                                    )),
                                    &mut active_output,
                                    &mut pending_tone_cmd,
                                    &mut tone_hold_ticks,
                                );
                            }
                            AlertToneMode::OutboundRingback => {
                                clear_preview_flag(
                                    &mut preview_hold_ticks,
                                    &active_output,
                                    &shared,
                                );
                                dispatch_tone_cmd(
                                    ToneCommand::StartOutboundRingback,
                                    &mut active_output,
                                    &mut pending_tone_cmd,
                                    &mut tone_hold_ticks,
                                );
                            }
                            AlertToneMode::None => {
                                dispatch_tone_cmd(
                                    ToneCommand::StopCallAlert,
                                    &mut active_output,
                                    &mut pending_tone_cmd,
                                    &mut tone_hold_ticks,
                                );
                            }
                        }
                    }
                }
                RuntimeCommand::SetMonitorActive(active) => {
                    monitor_active = active;
                    if !active && !call_state.voice_active {
                        hub.clear_monitor_telemetry();
                    }
                }
                RuntimeCommand::RefreshDevices => {
                    spawn_async_device_enum(&shared, &enum_in_flight);
                }
                RuntimeCommand::StartMicEchoTest => {
                    mic_test_buf.fill(0);
                    mic_test_state = MicTestWorkerState::Recording { cursor: 0 };
                    shared.set_mic_test_phase(MicTestPhase::Recording {
                        remaining_ms: 3_000,
                    });
                }
                RuntimeCommand::PlaySpeakerTest => {
                    clear_preview_flag(&mut preview_hold_ticks, &active_output, &shared);
                    dispatch_tone_cmd(
                        ToneCommand::StartSpeakerTest,
                        &mut active_output,
                        &mut pending_tone_cmd,
                        &mut tone_hold_ticks,
                    );
                }
                RuntimeCommand::PreviewRingtone(id) => {
                    preview_hold_ticks = TONE_HOLD_GUARD_TICKS;
                    shared
                        .ringtone_preview_playing
                        .store(true, Ordering::Relaxed);
                    dispatch_tone_cmd(
                        ToneCommand::StartPreview(RingtonePresetId::from_str_id(&id)),
                        &mut active_output,
                        &mut pending_tone_cmd,
                        &mut tone_hold_ticks,
                    );
                }
                RuntimeCommand::StopPreviewTone => {
                    clear_preview_flag(&mut preview_hold_ticks, &active_output, &shared);
                    dispatch_tone_cmd(
                        ToneCommand::StopAll,
                        &mut active_output,
                        &mut pending_tone_cmd,
                        &mut tone_hold_ticks,
                    );
                    shared.tone_playing.store(false, Ordering::Relaxed);
                }
                RuntimeCommand::PlayDtmfTone(digit) => {
                    clear_preview_flag(&mut preview_hold_ticks, &active_output, &shared);
                    dispatch_tone_cmd(
                        ToneCommand::StartDtmf(digit),
                        &mut active_output,
                        &mut pending_tone_cmd,
                        &mut tone_hold_ticks,
                    );
                }
                RuntimeCommand::PlayCallConnectTone => {
                    clear_preview_flag(&mut preview_hold_ticks, &active_output, &shared);
                    dispatch_tone_cmd(
                        ToneCommand::StartCallConnectCue,
                        &mut active_output,
                        &mut pending_tone_cmd,
                        &mut tone_hold_ticks,
                    );
                }
                RuntimeCommand::PlayCallEndTone => {
                    clear_preview_flag(&mut preview_hold_ticks, &active_output, &shared);
                    dispatch_tone_cmd(
                        ToneCommand::StartCallEndCue,
                        &mut active_output,
                        &mut pending_tone_cmd,
                        &mut tone_hold_ticks,
                    );
                }
                RuntimeCommand::SetAecDumpAuto(enabled) => {
                    shared.aec_dump.set_auto_record(enabled);
                    if enabled && call_state.voice_active && !dump_recorder.is_recording() {
                        dump_recorder.start(build_dump_meta(
                            &settings,
                            active_input.as_ref(),
                            active_output.as_ref(),
                        ));
                        shared.aec_dump.set_recording_progress(true, 0);
                    }
                }
                RuntimeCommand::StartAecDump => {
                    if let Some(prev_payload) = dump_recorder
                        .finish(in_drift.adjustments_count(), out_drift.adjustments_count())
                    {
                        spawn_save_aec_dump(prev_payload, Arc::clone(&shared.aec_dump));
                    }
                    dump_recorder.start(build_dump_meta(
                        &settings,
                        active_input.as_ref(),
                        active_output.as_ref(),
                    ));
                    shared.aec_dump.set_recording_progress(true, 0);
                }
                RuntimeCommand::StopAndSaveAecDump => {
                    if let Some(payload) = dump_recorder
                        .finish(in_drift.adjustments_count(), out_drift.adjustments_count())
                    {
                        spawn_save_aec_dump(payload, Arc::clone(&shared.aec_dump));
                    }
                    shared.aec_dump.set_recording_progress(false, 0);
                }
                RuntimeCommand::Shutdown => {
                    if let Some(payload) = dump_recorder
                        .finish(in_drift.adjustments_count(), out_drift.adjustments_count())
                    {
                        spawn_save_aec_dump(payload, Arc::clone(&shared.aec_dump));
                    }
                    shared.aec_dump.set_recording_progress(false, 0);
                    shutdown = true;
                }
            }
        }

        if shutdown {
            break;
        }

        // Transition edge handling for active call voice session.
        if call_state.voice_active && !prev_voice_active {
            aec3.reset();
            tx_dsp.set_mode(
                settings.mic_agc,
                settings.mic_noise_suppression,
                !settings.aec3_enabled,
            );
            tx_dsp.reset();
            rx_dsp.reset();
            far_render_hold_ticks = 0;
            in_drift.reset();
            out_drift.reset();
            voice_fade_pos = 0;
            capture_stage_len = 0;
            if let Some(ep) = endpoints.as_mut() {
                drain_consumer(&mut ep.speaker_rx);
            }
            if shared.aec_dump.auto_record() && !dump_recorder.is_recording() {
                dump_recorder.start(build_dump_meta(
                    &settings,
                    active_input.as_ref(),
                    active_output.as_ref(),
                ));
                shared.aec_dump.set_recording_progress(true, 0);
            }
        } else if !call_state.voice_active && prev_voice_active {
            if let Some(payload) =
                dump_recorder.finish(in_drift.adjustments_count(), out_drift.adjustments_count())
            {
                spawn_save_aec_dump(payload, Arc::clone(&shared.aec_dump));
            }
            shared.aec_dump.set_recording_progress(false, 0);
            aec3.reset();
            tx_dsp.set_mode(settings.mic_agc, settings.mic_noise_suppression, true);
            tx_dsp.reset();
            rx_dsp.reset();
            far_render_hold_ticks = 0;
            in_drift.reset();
            out_drift.reset();
            voice_fade_pos = 0;
            shared.set_aec_metrics(Aec3Metrics::default());
        }
        prev_voice_active = call_state.voice_active;

        let is_mic_recording = matches!(mic_test_state, MicTestWorkerState::Recording { .. });
        let is_mic_playing = matches!(mic_test_state, MicTestWorkerState::PlayingBack { .. });
        let want_voice_out = call_state.voice_active || is_mic_playing;

        let tone_wanted = pending_tone_cmd.is_some()
            || tone_hold_ticks > 0
            || active_output
                .as_ref()
                .is_some_and(|o| o.tone_playing.load(Ordering::Relaxed));
        shared.tone_playing.store(tone_wanted, Ordering::Relaxed);
        tone_hold_ticks = tone_hold_ticks.saturating_sub(1);

        let preview_wanted = matches!(pending_tone_cmd, Some(ToneCommand::StartPreview(_)))
            || preview_hold_ticks > 0
            || active_output
                .as_ref()
                .is_some_and(|o| o.preview_playing.load(Ordering::Relaxed));
        shared
            .ringtone_preview_playing
            .store(preview_wanted, Ordering::Relaxed);
        preview_hold_ticks = preview_hold_ticks.saturating_sub(1);

        let want_input = call_state.voice_active
            || monitor_active
            || is_mic_recording
            || dump_recorder.is_recording();
        let want_output = want_voice_out || tone_wanted;

        // Check stream error flags (USB/Bluetooth unplug recovery).
        if active_input
            .as_ref()
            .is_some_and(|s| s.broken.load(Ordering::Acquire))
        {
            active_input = None;
            capture_stage_len = 0;
            input_retry_backoff = REOPEN_BACKOFF_TICKS;
        }
        if active_output
            .as_ref()
            .is_some_and(|s| s.broken.load(Ordering::Acquire))
        {
            active_output = None;
            voice_fade_pos = 0;
            output_retry_backoff = REOPEN_BACKOFF_TICKS;
        }

        // On-demand cpal input stream lifecycle.
        if want_input {
            input_idle_ticks = 0;
            if active_input.is_none() {
                if input_retry_backoff > 0 {
                    input_retry_backoff -= 1;
                } else if let Some(stream) =
                    open_input_stream(&host, settings.input_device.as_deref())
                {
                    in_resampler.set_rates(stream.sample_rate_hz, CANONICAL_SAMPLE_RATE_HZ);
                    capture_stage_len = 0;
                    active_input = Some(stream);
                } else {
                    input_retry_backoff = REOPEN_BACKOFF_TICKS;
                }
            }
        } else if active_input.is_some() {
            input_idle_ticks = input_idle_ticks.saturating_add(1);
            if input_idle_ticks >= IDLE_CLOSE_HYSTERESIS_TICKS {
                active_input = None;
                capture_stage_len = 0;
                shared.set_mic_vu(0.0);
            }
        } else {
            shared.set_mic_vu(0.0);
        }

        // On-demand cpal output stream lifecycle.
        let mut newly_opened_output = false;
        if want_output {
            output_idle_ticks = 0;
            if active_output.is_none() {
                if output_retry_backoff > 0 {
                    output_retry_backoff -= 1;
                } else {
                    let initial_alert_gain = alert_gain_q1000_from_db(settings.speaker_gain_db);
                    if let Some(mut stream) = open_output_stream(
                        &host,
                        settings.output_device.as_deref(),
                        initial_alert_gain,
                        settings.custom_ringtone_pcm.clone(),
                    ) {
                        if let Some(cmd) = pending_tone_cmd.take() {
                            let _ = stream.tone_cmd_tx.push(cmd);
                        } else if active_call_alert == AlertToneMode::IncomingRingtone {
                            let _ = stream.tone_cmd_tx.push(ToneCommand::StartIncoming(
                                RingtonePresetId::from_str_id(&settings.ringtone_id),
                            ));
                        } else if active_call_alert == AlertToneMode::OutboundRingback {
                            let _ = stream.tone_cmd_tx.push(ToneCommand::StartOutboundRingback);
                        }
                        active_output = Some(stream);
                        newly_opened_output = true;
                    } else {
                        output_retry_backoff = REOPEN_BACKOFF_TICKS;
                    }
                }
            }
        } else if active_output.is_some() {
            output_idle_ticks = output_idle_ticks.saturating_add(1);
            if output_idle_ticks >= IDLE_CLOSE_HYSTERESIS_TICKS {
                active_output = None;
            }
        }

        // Synchronize consumer-side Lindley playout gate (`voice_active` + `voice_epoch`) and trim any
        // pre-open backlog accumulated while ALSA/PipeWire was waking up so Call #1 and Call #2 start identically.
        if want_voice_out && (!prev_want_voice_out || newly_opened_output) {
            voice_epoch_counter = voice_epoch_counter.wrapping_add(1);
            voice_fade_pos = 0;
            out_drift.reset();
            if call_state.voice_active {
                if let Some(ep) = endpoints.as_mut() {
                    trim_consumer_to_latest(&mut ep.speaker_rx, AEC3_SUBBLOCK_SAMPLES_10MS * 2);
                }
            }
        }
        prev_want_voice_out = want_voice_out;

        if let Some(out) = active_output.as_mut() {
            while out.retired_pcm_rx.pop().is_ok() {}
            out.voice_epoch
                .store(voice_epoch_counter, Ordering::Release);
            out.voice_active.store(want_voice_out, Ordering::Release);
            let q_obs = out.observed_period_48k.load(Ordering::Relaxed) as usize;
            out_drift.set_bounds(q_obs + 960, q_obs + 3_360);
        }

        // 1. Pull far-end voice playback (`speaker_rx` -> `00_rx_raw` -> `RxVoiceNormalizer` -> `Speaker Gain` -> `AEC3 render ref` & `01_render_ref` -> `cpal voice_tx`).
        // `OutputMixerState` gates consumption inside the RT callback until `voice_rx >= Q_48 + 1_920` after `cb[00]`.
        far_render_hold_ticks = far_render_hold_ticks.saturating_sub(1);
        let mut tick_rx_raw_samples = 0u16;
        let mut tick_render_samples = 0u16;
        let mut tick_delay_hint_ms = 0u16;
        let mut tick_rx_gain_db_x10 = 0i16;
        if let Some(ep) = endpoints.as_mut() {
            if call_state.voice_active {
                if active_output.is_some() {
                    let spk_gain_q8 = db_to_gain_q8(settings.speaker_gain_db, 18.0);
                    let mut pulled_blocks = 0u8;
                    while ep.speaker_rx.slots() >= AEC3_SUBBLOCK_SAMPLES_10MS && pulled_blocks < 4 {
                        let mut far_block = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS];
                        let got = ep.pop_speaker_samples_rt(&mut far_block);
                        if got == 0 {
                            break;
                        }
                        pulled_blocks += 1;
                        if dump_recorder.is_recording() {
                            dump_recorder.push_rx_raw_samples(&far_block);
                            tick_rx_raw_samples = tick_rx_raw_samples
                                .saturating_add(AEC3_SUBBLOCK_SAMPLES_10MS as u16);
                        }
                        // Normalize incoming voice BEFORE speaker gain and AEC render reference so AEC sees exact speaker waveform.
                        tick_rx_gain_db_x10 = rx_dsp.process_10ms(&mut far_block);
                        apply_speaker_gain_and_onset_fade(
                            &mut far_block,
                            spk_gain_q8,
                            &mut voice_fade_pos,
                        );
                        if block_dbfs_10ms(&far_block) > -50.0 {
                            // 380 ms acoustic delay + RT60 room reverb hold for residual-echo AGC guard.
                            far_render_hold_ticks = 38;
                        }
                        let out_fill_samples = active_output
                            .as_ref()
                            .map(|o| VOICE_OUT_RING_CAPACITY.saturating_sub(o.voice_tx.slots()))
                            .unwrap_or(VOICE_POST_CALLBACK_CUSHION_SAMPLES);
                        let in_buffered_samples = capture_stage_len
                            + active_input
                                .as_ref()
                                .map(|inp| inp.hw_in_rx.slots())
                                .unwrap_or(0);
                        let delay_ms = ((((out_fill_samples + in_buffered_samples) as u32) * 1_000)
                            / CANONICAL_SAMPLE_RATE_HZ)
                            .saturating_add(45)
                            .clamp(20, 360) as u16;
                        tick_delay_hint_ms = delay_ms;
                        if let Some(out) = active_output.as_mut() {
                            let mut adapted = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS + 1];
                            let n = out_drift.adapt_block_10ms(
                                &far_block,
                                out_fill_samples,
                                &mut adapted,
                            );
                            if settings.aec3_enabled {
                                aec3.push_render_samples(&adapted[..n], delay_ms);
                            }
                            if dump_recorder.is_recording() {
                                dump_recorder.push_render_samples(&adapted[..n]);
                                tick_render_samples = tick_render_samples.saturating_add(n as u16);
                            }
                            push_producer(&mut out.voice_tx, &adapted[..n]);
                        } else {
                            if settings.aec3_enabled {
                                aec3.analyze_render_10ms(&far_block, delay_ms);
                            }
                            if dump_recorder.is_recording() {
                                dump_recorder.push_render_samples(&far_block);
                                tick_render_samples = tick_render_samples
                                    .saturating_add(AEC3_SUBBLOCK_SAMPLES_10MS as u16);
                            }
                        }
                    }
                } else if ep.speaker_rx.slots() > AEC3_SUBBLOCK_SAMPLES_10MS * 4 {
                    trim_consumer_to_latest(&mut ep.speaker_rx, AEC3_SUBBLOCK_SAMPLES_10MS * 2);
                }
            } else if ep.speaker_rx.slots() > 0 {
                drain_consumer(&mut ep.speaker_rx);
            }
        }

        // 2. Drive 3s mic-test playback when recording phase finished.
        if let MicTestWorkerState::PlayingBack { ref mut cursor } = mic_test_state {
            let mut pb_block = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS];
            let end = (*cursor + AEC3_SUBBLOCK_SAMPLES_10MS).min(mic_test_buf.len());
            let slice = &mic_test_buf[*cursor..end];
            pb_block[..slice.len()].copy_from_slice(slice);
            *cursor = end;
            if let Some(out) = active_output.as_mut() {
                push_producer(&mut out.voice_tx, &pb_block);
            }
            if *cursor >= mic_test_buf.len() {
                mic_test_state = MicTestWorkerState::Idle;
                shared.set_mic_test_phase(MicTestPhase::Idle);
            } else {
                let rem_ms = ((mic_test_buf.len() - *cursor) / 48) as u16;
                shared.set_mic_test_phase(MicTestPhase::PlayingBack {
                    remaining_ms: rem_ms,
                });
            }
        }

        // 3. Drain `cpal` raw input, resample to 48 kHz, run `AEC3`, apply `TxVoiceProcessor` / Mic Gain, compute VU & feed `mic_tx` / Mic Test.
        let mut tick_capture_blocks = 0u8;
        let mut tick_far_echo_guard = false;
        let mut tick_tx_gain_db_x10 = 0i16;
        let is_muted_now = hub.is_muted();
        if let Some(inp) = active_input.as_mut() {
            let raw_read = pop_consumer(&mut inp.hw_in_rx, &mut hw_raw_scratch);
            if raw_read > 0 {
                let mut offset = 0usize;
                while offset < raw_read {
                    let (consumed, produced) = in_resampler
                        .process(&hw_raw_scratch[offset..raw_read], &mut resampled_scratch);
                    if produced > 0 {
                        let space = capture_stage.len().saturating_sub(capture_stage_len);
                        let copy_n = produced.min(space);
                        capture_stage[capture_stage_len..capture_stage_len + copy_n]
                            .copy_from_slice(&resampled_scratch[..copy_n]);
                        capture_stage_len += copy_n;
                    }
                    if consumed == 0 {
                        break;
                    }
                    offset += consumed;
                }
            }

            if capture_stage_len > CAPTURE_STAGE_MAX_SAMPLES {
                let drop_n = capture_stage_len - CAPTURE_STAGE_TRIM_TO;
                capture_stage.copy_within(drop_n..capture_stage_len, 0);
                capture_stage_len = CAPTURE_STAGE_TRIM_TO;
            }

            let mic_gain_q8 = db_to_gain_q8(settings.mic_gain_db, 24.0);
            let mut processed_blocks = 0u8;
            while capture_stage_len >= AEC3_SUBBLOCK_SAMPLES_10MS && processed_blocks < 4 {
                let mut block = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS];
                block.copy_from_slice(&capture_stage[..AEC3_SUBBLOCK_SAMPLES_10MS]);
                capture_stage.copy_within(AEC3_SUBBLOCK_SAMPLES_10MS..capture_stage_len, 0);
                capture_stage_len -= AEC3_SUBBLOCK_SAMPLES_10MS;
                processed_blocks += 1;
                tick_capture_blocks = tick_capture_blocks.saturating_add(1);

                let raw_mic_copy = block;

                if call_state.voice_active && settings.aec3_enabled {
                    aec3.process_capture_10ms(&mut block);
                }

                let post_aec_copy = block;

                let aec_active = call_state.voice_active && settings.aec3_enabled;
                let far_echo_guard = aec_active
                    && settings.mic_agc.is_active()
                    && far_render_hold_ticks > 0
                    && is_far_echo_dominated(&raw_mic_copy, &post_aec_copy);
                tick_far_echo_guard |= far_echo_guard;

                if mic_gain_q8 == 0 {
                    block.fill(0);
                } else {
                    // Bypass manual Mic Gain soft-limiter when Auto Mic Gain is active so AGC2 receives unclipped linear PCM.
                    if !settings.mic_agc.is_active() && (mic_gain_q8 as i32 - 256).abs() > 2 {
                        condition_mic_frame(&mut block, 0, mic_gain_q8);
                    }
                    tick_tx_gain_db_x10 = tx_dsp.process_10ms(&mut block, far_echo_guard);
                }

                if dump_recorder.is_recording() {
                    let tx_final_copy = if is_muted_now {
                        [0i16; AEC3_SUBBLOCK_SAMPLES_10MS]
                    } else {
                        block
                    };
                    dump_recorder.push_capture_triplet(
                        &raw_mic_copy,
                        &post_aec_copy,
                        &tx_final_copy,
                    );
                }

                let block_vu = compute_vu_rms(&block);
                let prev_vu = shared.mic_vu();
                shared.set_mic_vu(prev_vu * 0.65 + block_vu * 0.35);

                if monitor_active && !call_state.voice_active {
                    let (rms, bands) = crate::telemetry::compute_frame_vis_metrics(&block);
                    hub.update_monitor_tx(rms, bands);
                }

                if let MicTestWorkerState::Recording { ref mut cursor } = mic_test_state {
                    let rem = mic_test_buf.len().saturating_sub(*cursor);
                    let take = rem.min(AEC3_SUBBLOCK_SAMPLES_10MS);
                    mic_test_buf[*cursor..*cursor + take].copy_from_slice(&block[..take]);
                    *cursor += take;
                    if *cursor >= mic_test_buf.len() {
                        mic_test_state = MicTestWorkerState::PlayingBack { cursor: 0 };
                        shared.set_mic_test_phase(MicTestPhase::PlayingBack {
                            remaining_ms: 3_000,
                        });
                    } else {
                        let rem_ms = ((mic_test_buf.len() - *cursor) / 48) as u16;
                        shared.set_mic_test_phase(MicTestPhase::Recording {
                            remaining_ms: rem_ms,
                        });
                    }
                }

                if call_state.voice_active {
                    if let Some(ep) = endpoints.as_mut() {
                        let fill = SPSC_RING_CAPACITY_SAMPLES.saturating_sub(ep.mic_tx.slots());
                        let mut adapted = [0i16; AEC3_SUBBLOCK_SAMPLES_10MS + 1];
                        let n = in_drift.adapt_block_10ms(&block, fill, &mut adapted);
                        let _ = ep.push_captured_samples_rt(&adapted[..n]);
                    }
                }
            }
        }

        if dump_recorder.is_recording() {
            if tick_render_samples > 0 || tick_capture_blocks > 0 || tick_rx_raw_samples > 0 {
                let (_lag, fg_conv, lin_db, tot_db, dt_p) = aec3.debug_state();
                let est_ms = aec3.metrics(0).delay_ms;
                dump_recorder.push_tick(AecDumpTick {
                    render_samples: tick_render_samples,
                    capture_blocks: tick_capture_blocks,
                    delay_hint_ms: tick_delay_hint_ms,
                    est_delay_ms: est_ms,
                    lin_erle_db_x10: (lin_db.clamp(-30.0, 60.0) * 10.0).round() as i16,
                    tot_erle_db_x10: (tot_db.clamp(0.0, 60.0) * 10.0).round() as u16,
                    dt_prob_pct: (dt_p.clamp(0.0, 1.0) * 100.0).round() as u8,
                    fg_converged: fg_conv,
                    aec3_enabled: settings.aec3_enabled,
                    mic_muted: is_muted_now,
                    rx_raw_samples: tick_rx_raw_samples,
                    mic_agc_lvl: settings.mic_agc.code(),
                    mic_ns_lvl: settings.mic_noise_suppression.code(),
                    spk_agc_lvl: settings.speaker_agc.code(),
                    far_echo_guard: tick_far_echo_guard,
                    tx_gain_db_x10: tick_tx_gain_db_x10,
                    rx_gain_db_x10: tick_rx_gain_db_x10,
                    aec_backend_code: settings.aec_engine.code(),
                    mic_gain_db_x10: (settings.mic_gain_db.clamp(-60.0, 24.0) * 10.0).round()
                        as i16,
                    spk_gain_db_x10: (settings.speaker_gain_db.clamp(-60.0, 24.0) * 10.0).round()
                        as i16,
                });
            }
            if dump_recorder.is_full() {
                if let Some(payload) = dump_recorder
                    .finish(in_drift.adjustments_count(), out_drift.adjustments_count())
                {
                    spawn_save_aec_dump(payload, Arc::clone(&shared.aec_dump));
                }
                shared.aec_dump.set_recording_progress(false, 0);
            } else {
                shared
                    .aec_dump
                    .set_recording_progress(true, dump_recorder.recorded_ms());
            }
        }

        aec_publish_ticks = aec_publish_ticks.wrapping_add(1);
        if call_state.voice_active && aec_publish_ticks.is_multiple_of(5) {
            let total_drifts = in_drift.adjustments_count() + out_drift.adjustments_count();
            shared.set_aec_metrics(aec3.metrics(total_drifts));
        }

        next_tick += DSP_TICK;
        let now = Instant::now();
        if next_tick > now {
            thread::sleep(next_tick - now);
        } else if now.duration_since(next_tick) > Duration::from_millis(80) {
            next_tick = now;
        }
    }
}

fn build_dump_meta(
    settings: &AudioEngineSettings,
    active_input: Option<&ActiveInputStream>,
    active_output: Option<&ActiveOutputStream>,
) -> AecDumpMeta {
    AecDumpMeta {
        started_epoch_ms: now_epoch_ms_u64(),
        input_device: settings
            .input_device
            .clone()
            .unwrap_or_else(|| "System Default (PipeWire)".to_string()),
        input_hw_rate_hz: active_input.map_or(CANONICAL_SAMPLE_RATE_HZ, |s| s.sample_rate_hz),
        output_device: settings
            .output_device
            .clone()
            .unwrap_or_else(|| "System Default (PipeWire)".to_string()),
        output_hw_rate_hz: active_output.map_or(CANONICAL_SAMPLE_RATE_HZ, |s| s.sample_rate_hz),
        mic_gain_db: settings.mic_gain_db,
        speaker_gain_db: settings.speaker_gain_db,
        aec3_enabled_initial: settings.aec3_enabled,
        aec_backend: settings.aec_engine.id_str(),
        mic_agc_level: settings.mic_agc.id_str(),
        mic_ns_level: settings.mic_noise_suppression.id_str(),
        speaker_agc_level: settings.speaker_agc.id_str(),
        in_drift_adjustments: 0,
        out_drift_adjustments: 0,
    }
}

#[inline]
fn block_dbfs_10ms(samples: &[i16; AEC3_SUBBLOCK_SAMPLES_10MS]) -> f32 {
    let mut sum_sq = 0.0_f64;
    for &s in samples {
        let f = f64::from(s) / 32_768.0;
        sum_sq += f * f;
    }
    let ms = sum_sq / (AEC3_SUBBLOCK_SAMPLES_10MS as f64);
    (10.0 * ms.max(1e-10).log10()) as f32
}

/// Backend-agnostic far-end single-talk detector: while speaker echo is in flight (`far_render_hold_ticks > 0`),
/// treats a frame as residual-echo-dominated whenever `AEC` subtracted `>= 4.0 dB` of echo energy OR post-AEC level is below `-36 dBFS`.
#[inline]
fn is_far_echo_dominated(
    raw_mic: &[i16; AEC3_SUBBLOCK_SAMPLES_10MS],
    post_aec: &[i16; AEC3_SUBBLOCK_SAMPLES_10MS],
) -> bool {
    let raw_db = block_dbfs_10ms(raw_mic);
    let post_db = block_dbfs_10ms(post_aec);
    (raw_db - post_db) >= 4.0 || post_db < -36.0
}

fn clear_preview_flag(
    preview_hold_ticks: &mut u16,
    active_output: &Option<ActiveOutputStream>,
    shared: &SharedAudioState,
) {
    *preview_hold_ticks = 0;
    if let Some(out) = active_output.as_ref() {
        out.preview_playing.store(false, Ordering::Relaxed);
    }
    shared
        .ringtone_preview_playing
        .store(false, Ordering::Relaxed);
}

fn dispatch_tone_cmd(
    cmd: ToneCommand,
    active_output: &mut Option<ActiveOutputStream>,
    pending_tone_cmd: &mut Option<ToneCommand>,
    tone_hold_ticks: &mut u16,
) {
    let holds_playback = !matches!(cmd, ToneCommand::StopCallAlert | ToneCommand::StopAll);
    if holds_playback {
        *tone_hold_ticks = (*tone_hold_ticks).max(TONE_HOLD_GUARD_TICKS);
    }
    if let Some(out) = active_output.as_mut() {
        if out.tone_cmd_tx.push(cmd).is_err() && holds_playback {
            *pending_tone_cmd = Some(cmd);
        }
    } else if holds_playback {
        *pending_tone_cmd = Some(cmd);
    } else if matches!(cmd, ToneCommand::StopAll)
        || matches!(
            pending_tone_cmd,
            Some(ToneCommand::StartIncoming(_) | ToneCommand::StartOutboundRingback)
        )
    {
        // Only cancel a queued call alert; never discard a cold-queued connect/end/DTMF cue.
        *pending_tone_cmd = None;
    }
}
