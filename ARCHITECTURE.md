# bmphone Architecture

## 1. Crate Dependency DAG & Layer Contracts

Every crate in the `bmphone` workspace enforces `#![forbid(unsafe_code)]` and consumes `bmsip` (`v0.16.0`) strictly as a pinned GitHub `git` dependency without duplicating SIP, SDP, RTP/RTCP, SRTP, or codec logic.

```text
                ┌───────────────┐
                │  bmphone-app  │  (Ubuntu GNOME `eframe`/`egui` Desktop UI)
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
│  Telemetry)  │ │  Persistence) │ │  SNI & D-Bus)    │
└──────┬───────┘ └───────────────┘ └──────────────────┘
       │ AudioPort
       ▼
┌──────────────┐
│ bmsip-engine │  (0..N isolated SIP/RTP/SRTP engines)
└──────────────┘
```

### Layer Invariants

- **`bmphone-storage`:** Crash-safe atomic JSON writes (`temp file + sync_all + fs::rename`) for `AccountProfile`s, `Contacts`, `10 000`-entry FIFO `Recents`, `AppPreferences`, and exported `bmsip` Black-Box JSON call traces. Zero secret fields exist in serialized structs.
- **`bmphone-platform`:** Narrow traits and Linux D-Bus/TZif adapters isolating OS Keyring (`OsKeyringCredentialStore` + `InMemoryCredentialStore`), secret-redacting `AppLogBuffer`, RFC 8536 `/etc/localtime` local calendar formatting (`LocalDateTime`), XDG Portal theme detection (`LinuxThemeDetector`), `StatusNotifierItem` + `dbusmenu` tray (`LinuxTrayBackend`), actionable `org.freedesktop.Notifications` (`LinuxNotificationBackend`), and single-instance D-Bus wakeup (`com.bymaker.bmphone.SingleInstance`).
- **`bmphone-audio`:** Canonical `48 000 Hz` mono framing (`960` samples per `20 ms` `AudioPort` frame = `2 x 480`-sample `10 ms` `AEC3` sub-blocks), lock-free `rtrb` SPSC hardware queues, on-demand `cpal` headset capture/playback (`AudioRuntime`) with edge resampling and drift compensation, pure-Rust `AEC3`, procedural `TonePlayer` ringtones, wait-free atomic focus/mute gating (`SingleFocusAudioHub`), and lock-free `VoiceVisSnapshot` metrics.
- **`bmphone-core`:** Zero GUI dependencies. Spawns one independent `bmsip_engine::SipEngine` per enabled `AccountId` and enforces **Single-Focus Audio Arbitration**: dialing, answering, or focusing a second call across any account automatically places the previously active call on `SIP Hold` (`EngineCommand::Hold`) before switching audio focus.
- **`bmphone-app`:** Immediate-mode Ubuntu GNOME (Libadwaita + Yaru) single-window UI (`420x640` up to `840x1280 px`) rendering `AppStateSnapshot`s, audio device/self-test controls, call workflows, `egui-phosphor` icons, full-canvas ambient voice background, and dispatching non-blocking `UiCommand`s.

---

## 2. Concurrency & Wayland/X11 Background Model

1. **No Global Singletons:** Multiple `PhoneController` instances run concurrently in integration tests within one process.
2. **Non-Blocking Poll Loop & Wayland Heartbeat:** `bmphone-app` runs a `250 ms` background repaint heartbeat (`egui::Context::request_repaint`) so `PhoneController::tick` continues draining SIP registrations, incoming calls, tray clicks, and D-Bus wakeups even when the window is hidden to the tray under Wayland compositors.
3. **Graceful Vanilla GNOME Fallback:** `LinuxTrayBackend::is_available` caches `org.freedesktop.DBus.NameHasOwner("org.kde.StatusNotifierWatcher")` on a `3 s` background worker thread; if absent, `[×]` closes cleanly instead of hiding an unreachable window, while single-instance D-Bus activation always raises an existing background window.

---

## 3. Staged Roadmap

- **`v0.1.0` (Stage 1 — Completed):** Workspace scaffold, Docker multi-PBX lab, atomic `bmphone-storage`, OS Keyring & redacted `AppLogBuffer`, `SingleFocusAudioHub`, headless multi-account `PhoneController`, and PBX integration tests.
- **`v0.2.0`–`v0.2.2` (Stage 2 — Completed):** Ubuntu GNOME (Libadwaita + Yaru) frameless `eframe`/`egui` desktop UI (`420x640 px`), XDG Portal Dark/Light sync, Contacts-first workflow, `StatusNotifierItem` tray, D-Bus single-instance wakeup, actionable Freedesktop notifications, system fonts & vector icons, and selectable dot-array voice visualizers.
- **`v0.3.0`–`v0.3.1` (Stage 3 — Completed):** On-demand `48 kHz` `cpal` headset capture/playback over `rtrb` SPSC ring buffers, pure-Rust `AEC3` with live bypass toggle, device hot-plug recovery & drift compensation, `Settings -> Audio` device pickers, Mic/Speaker Gain, 3-second Mic Record/Playback test, Speaker test, and isolated procedural ringtones.
- **`v0.4.0` (Stage 4 — Completed):** Complete multi-line call controls (`183` Early Media, keyboard & dual `DTMF`, Blind/Attended `REFER`/`Replaces` Transfer, `NetworkChanged` route recovery, per-account codec priority & TLS/SDES UI controls, and in-app Black-Box JSON export).
- **`v0.5.0`–`v0.5.2` (Stage 5 — Completed):** True `48 kHz` 3-band speech filterbank (`low < 450 Hz`, `mid 450..2800 Hz`, `high > 2800 Hz`), logarithmic `dBFS` perceptual telemetry, `110 ms` ITU-T Q.23 DTMF sidetone, and callback-resident `TonePlayer` synthesis eliminating PipeWire `1024`-quantum underruns.
- **`v0.6.0`–`v0.6.4` (Current — Stage 6):** Elastic `2×` window sizing (`384x560..840x1280 px`), UI scaling (`80%..160%`), HeaderBar Minimize button + floating account switcher overlay with per-account DND & reconnect, `egui-phosphor` icons, modular `UiTokens` + `components/` + `ui/` screen architecture, animated inline editors, floating top mini-toast notifications, 2-line `Line One`/`Line Two` call switcher & context-aware transfer/DTMF dock, virtualized `10 000`-entry `Recents` call log with local timestamps & SIP line metadata, Lindley-gated `40 ms` PipeWire/ALSA playout, post-call status activities, centered delete confirmation modals, and full-canvas 16-band opposing dot-matrix call spectrum visualizers (`Spectrum Bars`, `Center Wings`).
- **`v0.7.0` (Stage 7):** Native `.deb` packaging (`cargo-deb`), `.desktop` & scalable SVG icon installation, `sip:` URI handler forwarding, and portable `.tar.gz` bundle.
