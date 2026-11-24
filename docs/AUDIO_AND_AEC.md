# Audio Pipeline, Pure-Rust AEC3 & Voice Visualizer Telemetry

## 1. Canonical `48 000 Hz` Framing Contract

`bmphone-audio` standardizes all internal voice processing at **`48 000 Hz` mono 16-bit/float PCM**:

- **`bmsip_engine::AudioPort` quantum:** `20 ms` = **`960` samples** (`FRAME_SAMPLES_48KHZ_20MS`).
- **`AEC3` sub-block quantum:** `10 ms` = **`480` samples** (`AEC3_SUBBLOCK_SAMPLES_10MS`), giving an exact `2 x 10 ms` subdivision per `20 ms` RTP packet without fractional buffering jitter.
- Codec sample-rate adaptation (`Opus 48 kHz`, `G.722 16 kHz`, `G.711 8 kHz`) is handled transparently inside `bmsip-media` / `bmsip-engine`.

---

## 2. Single-Focus Multi-Account Arbitration (`SingleFocusAudioHub`)

Because `bmphone-core` maintains `0..N` concurrently registered `SipEngine` instances, each engine receives a lightweight `EngineAudioBridge` (`AudioPort`) bound to an atomic slot ID:

1. At most **one** `(AccountId, CallId)` holds hardware audio focus at any moment (`focused_slot_id`).
2. Focused slot frames flow through capture/playback and update `SharedVoiceTelemetry`.
3. Unfocused or locally held engines read zero-filled `960`-sample frames and discard decoded playout without blocking their `20 ms` RTP/RTCP workers.
4. Switching active calls in `PhoneController` automatically sends `EngineCommand::Hold` to the previously active call before moving `focused_slot_id`.

---

## 3. Real-Time Callback, Drift Compensation & Pure-Rust `AEC3` Invariants

When hardware `cpal` streams are active (`AudioRuntime`, introduced in `v0.3.0`):

- **Zero RT Violations:** Inside `cpal` input/output callbacks, mutex locks, heap allocations (`Vec`, `Box`, `String`), syscalls, I/O, logging, and panics are strictly forbidden; frames cross thread boundaries solely via pre-allocated lock-free `rtrb` SPSC ring buffers.
- **On-Demand Hardware Stream Lifecycle & Native PulseAudio/PipeWire Enumeration:** Device discovery uses `cpal 0.18` (`pulseaudio` backend with ALSA fallback) on a background helper thread (`bmphone-audio-enum`), exposing human-readable `AudioDeviceItem { id, label }` descriptions while filtering out PulseAudio `.monitor` loopback sources and virtual ALSA plugin clutter. Capture and playback `cpal` streams open only while needed (`voice_active`, `Settings -> General` monitoring, `Test Mic (3s)`, or active ringtone/chime playback) with a `600 ms` idle-close hysteresis, `500 ms` hot-unplug retry backoff, fast `default_*_config()` matching, and preferred `BufferSize::Fixed(1920)` (`40 ms` total ring buffer = `4 × 10 ms` callback periods at `48 kHz`, falling back automatically to `BufferSize::Default` if rejected).
- **Consumer-Side Lindley Playout Gate & Smoothed Clock Drift:** Devices operating outside `48 000 Hz` pass through allocation-free `LinearResampler` instances at the I/O edges. Outbound TX capture holds a `30 ms` (`1 440`-sample) SPSC pre-roll before streaming full `960`-sample `20 ms` frames (`64`-sample ramp on underrun). On the playback side, `OutputMixerState::begin_callback` enforces a consumer-side Lindley queue gate directly inside the RT callback: `cb[00]`'s full-buffer prefill always emits silence while the USB/PipeWire DAC wakes from `SUSPENDED`, and continuous voice consumption arms on `cb[01+]` strictly when `avail >= Q_48 + 1_920` (`40 ms` post-callback cushion) with a `64`-sample (`1.33 ms`) onset ramp. `DriftCompensator` smooths fill via a `1/16` EMA and sets watermarks dynamically relative to the observed callback period quantum (`[Q_obs + 960, Q_obs + 3_360]`), preventing transient callback bursts from triggering false phase jumps while guaranteeing `low_water > Q_obs`.
- **No Cascaded OS Echo Cancellation & 3 Selectable Pure-Rust AEC Engines (`MultiBackendAec`):** `bmphone` never enables PipeWire/PulseAudio `echo-cancel` modules alongside internal echo cancellation. Users can select `Off (Clean Audio)` or any of three embedded pure-Rust `48 kHz` echo cancellation backends in `Settings -> General -> Echo Cancel` (`EchoCancellerBackend`, toggleable live during calls via `UiCommand::SetAecEnabled` / `UiCommand::SetAecBackend`):
  1. **`Built-in (bmphone P-MDF)` (`Aec3Pipeline`):** First-party fullband `48 kHz` `512`-FFT Overlap-Save Dual-Filter (Foreground + Shadow) Proportionate MDF (`28 × 5 ms = 140 ms` RIR with broadband stopband regularization for `G.711`/`G.722` calls and $C^0$-continuous `fg_sub_gain` ramping), unified `960`-tap (`0..480 ms`) `2 kHz` NLMS delay matched filter, `38 Hz` DC blockers, ambient-noise-compensated convergence & double-talk detection (preserving natural room tone on noisy `-40 dBFS` USB webcams without pumping), phantom-echo path-jump reset, nonlinear speaker harmonic model, and `480`-sample Princen-Bradley Sine-WOLA residual echo suppressor.
  2. **`Sonora (WebRTC AEC3)` (`sonora 0.3`, `BSD-3-Clause`):** Pure-Rust port of Google WebRTC `AudioProcessing` (`EchoCanceller` + `HighPassFilter`) operating natively on `48 000 Hz` mono `10 ms` frames with `1 024`-sample drift-safe render staging and live `delay_ms` / `ERLE` telemetry.
  3. **`AEC3 (WebRTC Port)` (`aec3 0.4`, `MIT OR BSD-3-Clause`):** Pure-Rust graph/pipeline port of Google WebRTC `AEC3` (`LinearPipeline` with `HighPassFilter` + `AEC3` + `48 kHz` fullband post-filter, `AGC2`/`NS` disabled to preserve user `Mic Gain` linearity) fed via `1 024`-sample `f32` render staging.
- **Signal Ordering & `.env`-Gated 4-WAV Diagnostic Dump Recorder (`AecDumpRecorder`):** Far-end render (`2 x 10 ms`, up to `4` sub-blocks drained per `10 ms` tick) passes linear `speaker_gain_db` scaling (`0%..200%` UI range with `100%` unity detent) and feeds `MultiBackendAec::push_render_samples` immediately prior to speaker output (`stream_delay_ms`); raw linear microphone capture passes `MultiBackendAec::process_capture_10ms` *before* `mic_gain_db` soft limiting, software mute, and `AudioPort::capture_frame_20ms`. In developer builds (`BMPHONE_BUILD_MODE=dev` in root `.env`, exposing `--aec-dump`, `Settings -> Logs -> AEC Call Dump`, and in-call `[● Dump]`), `AecDumpRecorder` records up to `120 s` of synchronized `48 kHz` `01_render_ref.wav`, `02_mic_raw.wav`, `03_aec_out.wav`, `04_tx_final.wav`, and per-tick `meta.json` in pre-allocated RAM and flushes sequential `<YYYY-MM-DD_HH-MM-SS>_dump-NNN/` stacks on a background thread (`artifacts/aec-dump/`). Production builds (`BMPHONE_BUILD_MODE=prod`) compile out all dump UI controls cleanly.
- **Callback-Direct Isolated Alert Synthesis & Embedded 8-Bit Opus Ringtones:** Procedural ringtones (`Yaru Soft Pulse`, `Nordic Marimba`, `Classic Studio Bell`, `Minimal Droplet`), 4 embedded `48 kHz` Ogg Opus 8-bit ringtones (`ringtones/*.opus`, decoded once into `'static` `OnceLock` buffers via pure-Rust `opus-pure` and normalized to `peak <= 0.18`), ETSI `425 Hz` ringback, `110 ms` ITU-T Q.23 local DTMF sidetones, and speaker test chimes play sample-accurately inside the real-time `cpal` output callback (`OutputMixerState` + `TonePlayer::fill_samples_48k`) controlled via a lock-free `ToneCommand` SPSC queue with $C^1$ raised-cosine envelopes, `960`-sample cold-open warmup, $C^0$ de-click retrigger stitching, and `soft_mix_i16` knee limiting isolated strictly outside `AEC3` and outbound RTP.

---

## 4. 16-Band Logarithmic Spectral & ITU-T Q.23 DTMF Visualizer Telemetry

`SharedVoiceTelemetry` publishes normalized fixed-point (`Q10000`) atomics every `20 ms` (or `10 ms` while monitoring the live headset microphone in `Settings -> General`), alongside lock-free DTMF sequence/digit counters (`tx_dtmf_seq`, `rx_dtmf_seq`):

- **16-Band `48 000 Hz` Resonator Filterbank (`compute_frame_vis_metrics`, `VIS_SPECTRUM_BANDS = 16`):** Precomputed RBJ constant-0dB-peak bandpass biquad resonators (`Q = 2.5`) tile `100 Hz .. 14 000 Hz` logarithmically across both `tx_bands[16]` and `rx_bands[16]`, with spectral-tilt compensation and perceptual `dBFS` mapping (`band_rms_to_perceptual`) so multi-band conversational speech and fullband test tones articulate cleanly without noise-floor jitter or saturation.
- **Toggleable `Spectrum Bars` & ITU-T Q.23 Dual-Band DTMF Impulses:** When enabled in `Settings -> General -> Voice Visualizer` (`Spectrum Bars: Off | On`), `bmphone-app::visualizer` renders an edge-to-edge undulating micro-dot cloth (`70%` global grid opacity) with two-stage envelope smoothing (`24 ms` attack / `150 ms` release -> `20 ms` glide), always-visible left/right baseline markers, gap-free inward coral-red (`TX`) and blue (`RX`) logarithmic dot-bars, and exact dual-band ITU-T Q.23 excitation (`697..941 Hz` + `1209..1633 Hz`) with elastic spring waves across the dot fabric on outbound (`0–9, *, #`) or inbound DTMF events.
