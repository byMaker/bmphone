# bmphone

**bmphone** is a minimalist Linux desktop SIP softphone written in safe Rust on top of [`bmsip`](https://github.com/byMaker/bmsip), designed around an Ubuntu GNOME (Libadwaita + Yaru) compact single-window interface, concurrent multi-account SIP lines, `48 kHz` real-time audio with pure-Rust `AEC3`, OS Keyring secret storage, and 4 configurable dot-array voice visualizers.

- **Current Version:** `0.2.1` ([CHANGELOG.md](./CHANGELOG.md))
- **Architecture Specification:** [ARCHITECTURE.md](./ARCHITECTURE.md)
- **Developer & Security Guides:** [Audio & AEC3 Pipeline](./docs/AUDIO_AND_AEC.md) · [Configuration & Security](./docs/CONFIGURATION_AND_SECURITY.md)
- **License:** `AGPL-3.0-only` ([LICENSE](./LICENSE) · [NOTICE](./NOTICE) · [bymaker.com](https://bymaker.com))

---

## Key Capabilities

- **Contacts-First Minimalist UI (Ubuntu GNOME Aesthetic):** Frameless rounded single-window Libadwaita + Yaru layout (`356x544 px`, zero floating sub-dialogs for seamless floating DE and tiling WM compatibility) with automatic Light/Dark XDG Portal detection, system Ubuntu Sans typography, directory search, recent calls with 1-click `+ Save` to Contacts, and an on-demand `#` dialpad.
- **Linux System Tray, Notifications & Single-Instance Activation:** `StatusNotifierItem` + `dbusmenu` tray badge (`ksni`) for Ubuntu AppIndicator, KDE, XFCE, and Waybar; actionable `org.freedesktop.Notifications` (`Answer` / `Decline`) with automatic dismissal on answer/`CANCEL`; `[×]` hide-to-tray plus D-Bus single-instance wakeup (`com.bymaker.bmphone.SingleInstance`).
- **Concurrent Multi-Account & Multi-Line SIP:** Powered by isolated `bmsip-engine` instances (`0..N` simultaneously registered SIP accounts) with a HeaderBar outbound line switcher and automatic single-focus `SIP Hold` arbitration when switching between active calls.
- **Zero-Plaintext Credentials & Redacted Diagnostics:** SIP passwords live exclusively in the Linux OS Keyring (`Secret Service` / `KWallet`) via `bmphone-platform`; bounded live application logs automatically scrub secrets, `Authorization` headers, and SDES keys, alongside 1-click `bmsip` Black-Box JSON call exports.
- **4 Configurable Pure-Dot Voice Visualizers:** Live `egui::Painter` implementations of `Dot Matrix Wave`, `Silk Particle Flow`, `Cloud Transfer`, and `Mirror Horizon` driven by lock-free `TX`/`RX` voice metrics.

---

## Workspace Map

```text
bmphone/
├── crates/
│   ├── bmphone-storage/    # Atomic JSON persistence & secret-free models (Accounts, Contacts, Recents, Preferences)
│   ├── bmphone-platform/   # OS Keyring, redacted `AppLogBuffer`, XDG Portal theme, SNI tray, Freedesktop notifications
│   ├── bmphone-audio/      # Canonical 48 kHz `SingleFocusAudioHub`, `rtrb` SPSC endpoints, visualizer telemetry
│   ├── bmphone-core/       # Headless multi-account `PhoneController`, auto-Hold focus arbitration, and PBX test suite
│   └── bmphone-app/        # Ubuntu GNOME `eframe`/`egui` desktop UI (`theme`, `ui`, `visualizer`, `main`)
├── docs/
│   ├── AUDIO_AND_AEC.md              # 48 kHz framing, lock-free SPSC queues, AEC3 invariants, and visualizer metrics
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
