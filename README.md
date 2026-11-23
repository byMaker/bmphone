# bmphone

**bmphone** is a minimalist Linux desktop SIP softphone written in safe Rust on top of [`bmsip`](https://github.com/byMaker/bmsip), designed around an Ubuntu GNOME (Libadwaita + Yaru) compact single-window interface, concurrent multi-account SIP lines, `48 kHz` real-time audio with pure-Rust `AEC3`, and OS Keyring secret storage.

- **Current Version:** `0.6.5` ([CHANGELOG.md](./CHANGELOG.md))
- **Architecture Specification:** [ARCHITECTURE.md](./ARCHITECTURE.md)
- **Developer & Security Guides:** [Audio & AEC3 Pipeline](./docs/AUDIO_AND_AEC.md) · [Configuration & Security](./docs/CONFIGURATION_AND_SECURITY.md)
- **License:** `AGPL-3.0-only` ([LICENSE](./LICENSE) · [NOTICE](./NOTICE) · [bymaker.com](https://bymaker.com))

---

## Key Capabilities

- **48 kHz Live Headset Audio & Pure-Rust AEC3:** On-demand PipeWire / PulseAudio / ALSA capture and playback (`cpal 0.18` + lock-free `rtrb` SPSC rings) with human-readable device enumeration, edge resampling, clock-drift compensation, `0..320 ms` NLMS echo cancellation (`AEC3`, toggleable live during calls), `Settings -> General` audio controls (`0%..200%` gain sliders), live VU level meter, 3-second mic record/playback self-test, speaker chime test, and procedural + embedded `48 kHz` 8-bit Opus ringtones.

- **Full Multi-Line Telephony Controls:** Hold/Resume across concurrent SIP lines, `DTMF` keypad & keyboard input (`RFC 4733`, `SIP INFO`, or `Dual`) with ITU-T Q.23 dual-band spectrum visualization, `183` Early Media, Blind (`REFER`) & Attended (`Replaces`) Transfer, per-account codec priority ordering (`Opus`, `G.722`, `PCMU`, `PCMA`), TLS SNI / validation, and automatic + manual `NetworkChanged` route recovery.

- **Contacts-First Minimalist UI (Ubuntu GNOME Aesthetic):** Frameless resizable rounded single-window Libadwaita + Yaru layout (`420x640` up to `840x1280 px`, `90%..180%` UI scale selector or `Ctrl` + `+/-`/`0`/Wheel, zero secondary OS sub-windows for seamless floating DE and tiling WM compatibility) with automatic Light/Dark XDG Portal detection, system Ubuntu Sans typography + MIT-licensed Phosphor icons, toggleable 16-band `Spectrum Bars` call visualizer, floating account switcher, directory search, `History` call log with SIP termination reasons and 1-click `+ Save` to Contacts, and an on-demand `#` dialpad.
- **Linux System Tray, Notifications & Single-Instance Activation:** `StatusNotifierItem` + `dbusmenu` tray badge (`ksni`) for Ubuntu AppIndicator, KDE, XFCE, and Waybar; actionable `org.freedesktop.Notifications` (`Answer` / `Decline`) with automatic dismissal on answer/`CANCEL`; clean Wayland/X11 `[×]` hide-to-background lifecycle plus D-Bus single-instance wakeup (`com.bymaker.bmphone.SingleInstance`).
- **Concurrent Multi-Account & Multi-Line SIP:** Powered by isolated `bmsip-engine` instances (`0..10` simultaneously registered SIP accounts) with a HeaderBar outbound line switcher and automatic single-focus `SIP Hold` arbitration when switching between active calls.
- **Zero-Plaintext Credentials & Redacted Diagnostics:** SIP passwords live exclusively in the Linux OS Keyring (`Secret Service` / `KWallet`) via `bmphone-platform`; bounded live application logs automatically scrub secrets, `Authorization` headers, and SDES keys, alongside 1-click `bmsip` Black-Box JSON call exports.

---

## Workspace Map

```text
bmphone/
├── crates/
│   ├── bmphone-storage/    # Atomic JSON persistence & secret-free models (Accounts, Contacts, Recents, Preferences)
│   ├── bmphone-platform/   # OS Keyring, redacted `AppLogBuffer`, XDG Portal theme, SNI tray, Freedesktop notifications
│   ├── bmphone-audio/      # 48 kHz cpal audio I/O, pure-Rust AEC3, ringtones, SingleFocusAudioHub, telemetry
│   ├── bmphone-core/       # Headless multi-account `PhoneController`, auto-Hold focus arbitration, and PBX test suite
│   └── bmphone-app/        # Ubuntu GNOME `eframe`/`egui` desktop UI (`theme`, `components/`, `ui/`, `visualizer`, `main`)
├── ringtones/              # Embedded 48 kHz Ogg Opus 8-bit ringtone assets
├── docs/
│   ├── AUDIO_AND_AEC.md              # 48 kHz framing, lock-free SPSC queues, AEC3 invariants, and audio metrics
│   └── CONFIGURATION_AND_SECURITY.md # XDG layout, OS Keyring secrets, TLS/SDES-SRTP rules, and Black-Box diagnostics
├── .devcontainer/          # Rust dev container + Asterisk 20 (PJSIP), FreeSWITCH 1.10, Kamailio 5.8
├── ARCHITECTURE.md         # Layer contracts, crate DAG, concurrency model, and staged roadmap
└── CHANGELOG.md            # Release history synchronized with workspace Cargo.toml
```

---

## Quickstart (Dev Container Build + Host Desktop Launch)

All compilation, formatting, lint, and automated PBX test commands execute inside the `dev` container:

```bash
# 1. Start the Rust dev container and 3 SIP test servers
docker compose up -d --build dev asterisk freeswitch kamailio

# 2. Run formatting, strict clippy lints, and headless + PBX integration tests
docker compose exec -T dev sh -c "cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace"

# 3. Build the Linux desktop GUI binary inside dev
docker compose exec -T dev sh -c "cargo build --release -p bmphone-app"
```

Then launch the compiled GUI directly on your Linux host desktop (Wayland or X11):

```bash
./target/release/bmphone
```
