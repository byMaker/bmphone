# bmphone Architecture

## 1. Crate Dependency DAG & Layer Contracts

Every crate in the `bmphone` workspace enforces `#![forbid(unsafe_code)]` and consumes `bmsip` (`v0.16.0`) strictly as a pinned GitHub `git` dependency without duplicating SIP, SDP, RTP/RTCP, SRTP, or codec logic.

```text
                ┌───────────────┐
                │  bmphone-app  │  (Thin Desktop UI & CLI entrypoint)
                └───────┬───────┘
                        │ UiCommand / AppStateSnapshot
                        ▼
                ┌───────────────┐
                │ bmphone-core  │  (Headless Multi-Account Supervisor)
                └──┬────┬────┬──┘
       ┌───────────┘    │    └────────────┐
       ▼                ▼                 ▼
┌──────────────┐ ┌───────────────┐ ┌──────────────────┐
│bmphone-audio │ │bmphone-storage│ │bmphone-platform  │
│ (48kHz Hub & │ │ (Atomic JSON  │ │ (Keyring, Logs,  │
│  Telemetry)  │ │  Persistence) │ │  Tray & Notify)  │
└──────┬───────┘ └───────────────┘ └──────────────────┘
       │ AudioPort
       ▼
┌──────────────┐
│ bmsip-engine │  (0..N isolated SIP/RTP/SRTP engines)
└──────────────┘
```

### Layer Invariants

- **`bmphone-storage`:** Crash-safe atomic JSON writes (`temp file + sync_all + fs::rename`) for `AccountProfile`s, `Contacts`, `Recents`, `AppPreferences`, and exported `bmsip` Black-Box JSON call traces. Zero secret fields exist in serialized structs.
- **`bmphone-platform`:** Narrow traits isolating OS Keyring (`CredentialStore` over `Secret Service` / `KWallet` + deterministic `InMemoryCredentialStore`), secret-redacting `AppLogBuffer`, XDG directory discovery, `StatusNotifierItem` tray state, and `org.freedesktop.Notifications`.
- **`bmphone-audio`:** Canonical `48 000 Hz` mono framing (`960` samples per `20 ms` `AudioPort` frame = `2 x 480`-sample `10 ms` `AEC3` sub-blocks), wait-free atomic focus/mute gating (`SingleFocusAudioHub`), and lock-free `VoiceVisSnapshot` metrics for the 4 dot-array voice visualizers.
- **`bmphone-core`:** Zero GUI dependencies. Spawns one independent `bmsip_engine::SipEngine` per enabled `AccountId` and enforces **Single-Focus Audio Arbitration**: dialing, answering, or focusing a second call across any account automatically places the previously active call on `SIP Hold` (`EngineCommand::Hold`) before switching audio focus.
- **`bmphone-app`:** Thin Linux desktop presentation layer emitting non-blocking `UiCommand` intents and rendering immutable `AppStateSnapshot`s.

---

## 2. Concurrency & Lock-Safety Model

1. **No Global Singletons:** Multiple `PhoneController` instances run concurrently in integration tests within one process.
2. **Non-Blocking Poll Loop:** `PhoneController::tick` drains `EngineEvent`s, tray actions, and notification actions without holding mutexes across external calls.
3. **Wait-Free Audio Focus:** `EngineAudioBridge` checks atomic slot IDs (`Ordering::Acquire`) on each `20 ms` media tick so `SipEngine` RTP threads never contend with UI or storage locks.

---

## 3. Staged Roadmap

- **`v0.1.0` (Current — Stage 1):** Workspace scaffold, Docker multi-PBX lab, atomic `bmphone-storage`, OS Keyring & redacted `AppLogBuffer` (`bmphone-platform`), `SingleFocusAudioHub` & visualizer telemetry (`bmphone-audio`), headless multi-account `PhoneController` (`bmphone-core`) with auto-Hold arbitration and PBX integration tests.
- **`v0.2.0` (Stage 2):** Ubuntu GNOME (Libadwaita + Yaru) compact `eframe`/`egui` English UI, XDG Portal Dark/Light sync, Contacts-first workflow, `StatusNotifierItem` tray, D-Bus single-instance wakeup, and actionable Freedesktop notifications.
- **`v0.3.0` (Stage 3):** Real-time `48 kHz` `cpal` capture/playback over `rtrb` SPSC ring buffers, pure-Rust `AEC3`, device hot-plug & drift compensation, Mic/Speaker self-test, and synthesized ringtones.
- **`v0.4.0` (Stage 4):** Complete multi-line call controls (`Mute`, `Hold`, `DTMF`, `183` Early Media, Blind & Attended Transfer, `TLS` + `SDES-SRTP` UI validation, `NetworkChanged`).
- **`v0.5.0` (Stage 5):** 4 configurable 60-FPS dot-array voice visualizers (`Dot Matrix Wave`, `Silk Particle Flow`, `Cloud Transfer`, `Mirror Horizon`).
- **`v0.6.0` (Stage 6):** Native `.deb` packaging (`cargo-deb`), `.desktop` & scalable SVG icon installation, `sip:` URI handler forwarding, and portable `.tar.gz` bundle.
