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
- **On-Demand Hardware Stream Lifecycle:** Capture and playback `cpal` streams open only while needed (`voice_active`, `Settings -> Audio` monitoring, `Test Mic (3s)`, or active ringtone/chime playback) with a `600 ms` idle-close hysteresis and `500 ms` hot-unplug retry backoff. Input configuration prefers native `1`-channel mono `48 000 Hz`, and `2`-channel headset inputs avoid `-6 dB` attenuation when only one channel carries the mic signal.
- **Edge Resampling, Pre-Roll & Clock Drift:** Devices operating outside `48 000 Hz` pass through allocation-free `LinearResampler` instances at the I/O edges. Outbound TX capture holds a `30 ms` (`1 440`-sample) SPSC pre-roll before streaming full `960`-sample `20 ms` frames (smoothing brief underruns with a `64`-sample ramp), hardware output pre-seeds `50 ms` (`2 400` samples) of silence **before** `stream.play()` and paces `1 × 480`-sample block per `10 ms` tick within `40..130 ms` (`1 920..6 240`-sample) `DriftCompensator` bounds so PipeWire `1024`-frame quanta never underrun, with exponential tail smoothing (`last_voice_sample`) across transient dropouts.
- **No Cascaded OS Echo Cancellation & Live Bypass:** `bmphone` never enables PipeWire/PulseAudio `echo-cancel` modules alongside internal `AEC3`, and users can toggle `AEC: ON / OFF` live during a call (`UiCommand::SetAecEnabled`) or in `Settings -> Audio` to run clean direct audio.
- **Signal Ordering:** Far-end render (`2 x 10 ms`) passes optional `speaker_gain_db` soft limiting and feeds `Aec3Pipeline::analyze_render_10ms` immediately prior to speaker output (`stream_delay_ms`); raw linear microphone capture passes `Aec3Pipeline::process_capture_10ms` (`512`-tap `16 kHz` NLMS + Geigel double-talk guard with `150 ms` speech hangover + smoothed NLP gate) *before* `mic_gain_db` soft limiting, software mute, and `AudioPort::capture_frame_20ms`.
- **Callback-Direct Isolated Alert Synthesis:** Ringtones (`RingtonePresetId`), ETSI `425 Hz` ringback, `110 ms` ITU-T Q.23 local DTMF sidetones, and speaker test chimes synthesize sample-accurately inside the real-time `cpal` output callback (`OutputMixerState` + `TonePlayer::fill_samples_48k`) controlled via a lock-free `ToneCommand` SPSC queue with $C^1$ raised-cosine envelopes, `960`-sample cold-open warmup, $C^0$ de-click retrigger stitching, `soft_mix_i16` knee limiting, and calibrated headset levels (`-20.9 dBFS` DTMF, `-16.5..-19.6 dBFS` tones) isolated strictly outside `AEC3` and outbound RTP.

---

## 4. 3-Band Spectral Telemetry & 60-FPS Pure-Dot Visualizers

`SharedVoiceTelemetry` publishes normalized fixed-point (`Q10000`) atomics every `20 ms` (or `10 ms` while monitoring the live headset microphone in `Settings -> Audio`):

- **3-Band `48 000 Hz` Filterbank & Logarithmic `dBFS` Scaling (`compute_frame_vis_metrics`):** Two-pole cascaded split filters separate energy across `low < 450 Hz` (vocal fundamental), `mid 450..2 800 Hz` (formant core), and `high > 2 800 Hz` (air/sibilants) for both `tx_bands[3]` and `rx_bands[3]`, mapped logarithmically over perceptual `dBFS` ranges (`-51..-8 dBFS` overall RMS, `-53..-10 dBFS` low/mid, `-55..-12 dBFS` high) with a soft quadratic noise-floor knee across the bottom `0..15%` so normal `0 dB` headset levels drive smooth visual articulation without noise-floor jitter.
- **Bidirectional Packet Pulses & 2-Stage Smooth Background Rendering:** `tx_frame_seq` (`rms > 0.05`) and `rx_frame_seq` advance on active speech frames, driving a 2-stage cascaded envelope filter (`65 ms` attack / `190 ms` release -> `55 ms` glide), $C^1$ sine-squared bell-curve wavefronts, and continuous fractional dot opacity across the 2 full-body ambient background visualizers (`Dot Matrix`, `Mirror Horizon`) at `60 FPS`.
