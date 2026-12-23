<div align="center">
  <img src="./assets/logo.svg" width="96" height="96" alt="bmphone logo" />
  <h1>bmphone</h1>
  <p>
    <strong>Minimalist Linux desktop SIP &amp; SRTP softphone written in safe Rust</strong><br />
    Built on <a href="https://github.com/byMaker/bmsip"><code>bmsip</code></a> (<code>v0.20.1</code>) · Ubuntu GNOME (Libadwaita + Yaru) UI · Multi-Account SIP, BLF/PIDF &amp; Voicemail MWI · <code>48 kHz</code> Pure-Rust AEC3 &amp; Voice DSP · OS Keyring Security
  </p>
  <p>
    <a href="https://github.com/byMaker/bmphone/releases"><strong>Releases (<code>v0.11.2</code>)</strong></a> ·
    <a href="./CHANGELOG.md">Changelog</a> ·
    <a href="./ARCHITECTURE.md">Architecture</a> ·
    <a href="./docs/AUDIO_AND_AEC.md">Audio &amp; AEC3</a> ·
    <a href="./docs/CONFIGURATION_AND_SECURITY.md">Config &amp; Security</a> ·
    <a href="./docs/TESTING.md">PBX Lab</a> ·
    <a href="./LICENSE">AGPL-3.0-only</a> ·
    <a href="https://bymaker.com">bymaker.com</a>
  </p>
</div>

<p align="center">
  <img src="./assets/showcase.png" width="100%" alt="bmphone — Multi-Account SIP, 48 kHz Sonora AEC3 & SDES-SRTP Active Call, and Call History" />
</p>

---

## Key Capabilities

- **48 kHz Live Headset/Speakerphone Audio, 3 AEC Engines & 4-Level Voice DSP:** On-demand PipeWire / PulseAudio / ALSA capture and playback (`cpal 0.18` + lock-free `rtrb` SPSC rings) with human-readable device enumeration, edge resampling, clock-drift compensation, three embedded pure-Rust acoustic echo cancellers selectable in `Settings -> Audio` or live mid-call via `[AEC ▾]` (`Built-in P-MDF` `0..480 ms` Dual-Filter + Sine-WOLA, `Sonora` WebRTC AEC3 `BSD-3-Clause`, and `AEC3` WebRTC Port `MIT OR BSD-3-Clause`), 4-level (`Off | Low | Med | High`) `Auto Mic Gain` (`AGC`), `Noise Filter` (`DNR`), and `Speaker Auto Level` (`ALC`) (`TxVoiceProcessor` + `RxVoiceNormalizer` with residual-echo guard) in `Settings -> Audio` with `(?)` help popovers and a dedicated in-call `[🎚 AGC · DNR · ALC ▾]` mixer, developer-mode 5-WAV + `meta.json` `"timeline"` call dump recorder (`BMPHONE_BUILD_MODE=dev` in `.env`), `0%..200%` gain sliders with `100%` unity detent, live VU meter, 3-second mic self-test, speaker chime test, procedural + embedded `48 kHz` 8-bit Opus ringtones, and custom user ringtone import (`MP3`, `WAV`, `OGG`, `Opus`, `FLAC`, `M4A`) with `20 s` previews.

- **Full Multi-Line Telephony, Hybrid BLF/PIDF, Voicemail MWI & Live Security Indicators:** Hold/Resume across concurrent SIP lines, `DTMF` keypad & keyboard input (`RFC 4733`, `SIP INFO`, or `Dual`) with ITU-T Q.23 dual-band spectrum visualization, `183` Early Media, Blind (`REFER`) & Attended (`Replaces`) Transfer, per-account codec priority ordering (`Opus`, `G.722`, `PCMU`, `PCMA`), Hybrid Busy Lamp Field (`Event: dialog` RFC 4235 + companion `Event: presence` RFC 3863/4480 PIDF with live `Idle` / `Ringing` / `Busy` / `Offline` / hollow-ring `N/A` badges, automatic `BLF` group tab, concrete-line binding, PBX ACL backoff, and 1-click Directed Call Pickup via per-account `Pickup Prefix` or RFC 3891 `Replaces`), RFC 3326 `AnsweredElsewhere` call classification (no false missed-call badges when answered on another phone), optional soft `Connect Tone` / `End Tone` call cues, RFC 3842 / RFC 6665 Voicemail Message Waiting Indication (`Auto` hybrid Solicited `SUBSCRIBE` + Unsolicited `NOTIFY`, zero-clutter HeaderBar unread pill, 1-click mailbox dial, and auto-opening in-call `DTMF` keypad), live in-call codec + signaling (`TLS` / `UDP` / `TCP`) & media (`SRTP` / `RTP`) encryption status chips with downgrade warnings, TLS SNI / validation, custom `bmphone/<ver> (bmsip/<ver>)` SIP `User-Agent`, automatic `25 s` RFC 5626 UDP CRLF NAT keep-alives, and automatic + manual `NetworkChanged` route recovery.

- **Contacts-First Minimalist UI (Ubuntu GNOME Aesthetic):** Frameless resizable rounded single-window Libadwaita + Yaru layout (`420x640` up to `840x1280 px`, `90%..180%` UI scale selector or `Ctrl` + `+/-`/`0`/Wheel, zero secondary OS sub-windows for seamless floating DE and tiling WM compatibility) with selectable Auto (XDG Portal) / Light / Dark appearance, system Ubuntu Sans typography + MIT-licensed Phosphor icons, persisted contact groups (`<Groups A–Z> | Other`), global search & global sort order (`Name` or `Extension`), always-visible `SIP Line` bindings (accented when custom, subtle muted when default), OS Keyring password status indicator & per-transport port/security preservation in `Settings -> Accounts`, `History` call log with SIP termination reasons, `Settings -> About` license/credits view, and an on-demand `#` dialpad.
- **Linux System Tray, Notifications & Desktop Integration:** `StatusNotifierItem` + `dbusmenu` tray badge (`ksni`) for Ubuntu AppIndicator, KDE, XFCE, and Waybar with Variant A status handset, contextual active call / hold / mute / line switcher & `Call Voicemail (N)` menu actions; actionable `org.freedesktop.Notifications` (`Answer` / `Decline` on incoming calls, `Call Voicemail` on new voicemail) with automatic dismissal on answer/`CANCEL`; clean Wayland/X11 `[×]` hide-to-background lifecycle, automatic user `.desktop` / `hicolor` SVG icon + `sip:` URI handler registration, and D-Bus single-instance wakeup (`com.bymaker.bmphone.SingleInstance`).
- **Concurrent Multi-Account & Multi-Line SIP:** Powered by isolated `bmsip-engine` instances (`0..10` simultaneously registered SIP accounts) with a HeaderBar outbound line switcher and automatic single-focus `SIP Hold` arbitration when switching between active calls.
- **Zero-Plaintext Credentials & Redacted Diagnostics:** SIP passwords live exclusively in the Linux OS Keyring (`Secret Service` / `KWallet`) via `bmphone-platform`; bounded live application logs automatically scrub secrets, `Authorization` headers, and SDES keys, alongside 1-click `bmsip` Black-Box JSON call exports and automatic Black-Box persistence on abnormal signaling timeouts.

---

## Workspace Map

```text
bmphone/
├── assets/                 # Brand mark (logo.svg), 512x512 avatar, UI showcase (showcase.png), and 1280x640 social preview
├── crates/
│   ├── bmphone-storage/    # Atomic JSON persistence & secret-free models (Accounts, Contacts, Recents, Preferences)
│   ├── bmphone-platform/   # OS Keyring, redacted `AppLogBuffer`, XDG Portal theme, SNI tray, Freedesktop notifications
│   ├── bmphone-audio/      # 48 kHz cpal audio I/O, 3-engine AEC + 4-level Voice DSP, 5-WAV dumps, 20 s ringtones, telemetry
│   ├── bmphone-core/       # Headless multi-account `PhoneController`, auto-Hold focus arbitration, and PBX test suite
│   └── bmphone-app/        # Ubuntu GNOME `eframe`/`egui` desktop UI (`theme`, `components/`, `ui/`, `visualizer`, `main`)
├── ringtones/              # Embedded 48 kHz Ogg Opus 8-bit ringtone assets
├── scripts/
│   └── package-linux.sh    # Stripped prod release packager (.deb, .rpm, .pkg.tar.zst, .tar.gz)
├── docs/
│   ├── AUDIO_AND_AEC.md              # 48 kHz framing, lock-free SPSC queues, AEC3 invariants, and audio metrics
│   ├── CONFIGURATION_AND_SECURITY.md # XDG layout, OS Keyring secrets, TLS/SDES-SRTP rules, and Black-Box diagnostics
│   └── TESTING.md                    # Multi-PBX lab cheat-sheet (Asterisk, FreeSWITCH, Kamailio) & test extensions
├── .env.example            # Compile-time build mode template (`BMPHONE_BUILD_MODE=prod|dev`)
├── .devcontainer/          # Rust dev container + Asterisk 20 (PJSIP), FreeSWITCH 1.10, Kamailio 5.8
├── .github/workflows/      # Automated tagged Linux release builder & publisher
├── ARCHITECTURE.md         # Layer contracts, crate DAG, concurrency model, and staged roadmap
└── CHANGELOG.md            # Release history synchronized with workspace Cargo.toml
```

---

## Installation (Linux Packages & Portable Binary)

Prebuilt `x86_64` beta packages are attached to [GitHub Releases](https://github.com/byMaker/bmphone/releases) for every tagged release (`0.x.y` releases are marked as `Pre-release`):

- **Ubuntu / Debian / Linux Mint / Pop!_OS (`.deb`):**

  ```bash
  sudo apt install ./bmphone_0.11.2_amd64.deb
  ```

- **Fedora / openSUSE / RHEL 10+ (`.rpm`):**

  ```bash
  sudo dnf install ./bmphone-0.11.2-1.x86_64.rpm
  # or on openSUSE: sudo zypper install ./bmphone-0.11.2-1.x86_64.rpm
  ```

- **Arch / Manjaro / EndeavourOS (`.pkg.tar.zst`):**

  ```bash
  sudo pacman -U ./bmphone-0.11.2-1-x86_64.pkg.tar.zst
  ```

- **Portable Universal Binary (`.tar.gz`, no root required):**

  ```bash
  tar -xzf bmphone-v0.11.2-linux-x86_64.tar.gz
  ./bmphone-v0.11.2-linux-x86_64/bmphone
  ```

System packages install `/usr/bin/bmphone`, the scalable Yaru `hicolor` SVG icon, and `/usr/share/applications/bmphone.desktop` (`sip:` / `sips:` / `tel:` URI handler). The portable archive automatically installs a user-local `.desktop` entry and SVG icon under `~/.local/share/` on first launch when no system package is present.

---

## Quickstart (Dev Container Build + Host Desktop Launch)

All compilation, formatting, lint, and automated PBX test commands execute inside the `dev` container:

```bash
# 1. Start the Rust dev container and 3 SIP test servers
docker compose up -d --build dev asterisk freeswitch kamailio

# 2. Run formatting, strict clippy lints, and headless + PBX integration tests
docker compose exec -T dev sh -c "cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace"

# 3. Build the Linux desktop GUI binary inside dev (dev mode, unstripped symbols)
docker compose exec -T dev sh -c "cargo build --release -p bmphone-app"

# 4. Build stripped production release packages (.deb, .rpm, .pkg.tar.zst, .tar.gz)
docker compose exec -T dev sh -c "./scripts/package-linux.sh"
```

Then launch the compiled GUI directly on your Linux host desktop (Wayland or X11):

```bash
./target/release/bmphone

# Standard Linux CLI options & single-instance controls
./target/release/bmphone --help
./target/release/bmphone --version
./target/release/bmphone -v                        # Mirror redacted SIP/audio logs to stderr (or use BMPHONE_LOG=info)
./target/release/bmphone "sip:601@pbx.example.com" # Forward URI to running instance (or start and dial)
./target/release/bmphone --quit                    # Gracefully unregister and stop a background instance
```
