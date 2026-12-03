# Testing & Multi-PBX Lab Cheat-Sheet

## 1. SIP Servers & Credentials (`bmphone_bmphone-net`)

| Service | Host IP (Linux) | Docker Host | Ports | Users / Passwords | SRTP Support |
|---|---|---|---|---|---|
| `kamailio` | `172.21.0.2` | `kamailio` | `5060/udp`, `5060/tcp` | `1001..1004` (`secret1001..secret1004`) | Transparent proxy (passes SDP/`a=crypto:`) |
| `freeswitch` | `172.21.0.3` | `freeswitch` | `5060/udp`, `5060/tcp`, `5061/tls` | `1001..1004` (`secret1001..secret1004`) | Optional SDES (`Off` / `Opt` / `Req`) |
| `asterisk` | `172.21.0.4` | `asterisk` | `5060/udp`, `5060/tcp`, `5061/tls` | `1001..1004` (`secret1001..secret1004`) | `1001..1003`: Opt/Req; `1004`: Req only (`sdes`) |

Check current container IPs (may swap after container rebuilds):

```bash
docker network inspect bmphone_bmphone-net --format '{{range .Containers}}{{println .Name "->" .IPv4Address}}{{end}}'
```

---

## 2. Test Extensions

| Extension | Target PBX | Function |
|---|---|---|
| `600` / `700` | Asterisk / FreeSWITCH | Auto-answer `1 s` -> hangup |
| `601` / `701` | Asterisk / FreeSWITCH | Live audio & DTMF echo |
| `602` / `702` | Asterisk / FreeSWITCH | Speaking clock (Ast) / chime + `1 s` tick (FS) |
| `603` / `703` | Asterisk / FreeSWITCH | Continuous music/melody stream (Hold / Transfer test) |
| `604` / `704` | Asterisk / FreeSWITCH | IVR DTMF voice readback (Ast) / triad + echo (FS) |
| `605` / `705` | Asterisk / FreeSWITCH | Reference `1004 Hz` milliwatt tone |
| `606` / `706` | Asterisk / FreeSWITCH | `180 Ringing` (`4 s`) -> answer + audio stream |
| `607` / `707` | Asterisk / FreeSWITCH | Reject `486 Busy Here` |
| `608` / `708` | Asterisk / FreeSWITCH | Reject `603 Decline` |
| `609` / `709` | Asterisk / FreeSWITCH | Interactive `100 Hz..14 kHz` generator (Ast) / `261..3200 Hz` sweep (FS) |
| `610` / `*610` / `**610` | Asterisk | Solo BLF simulator (`Custom:blf610`): `*610` rings `610` for `15 s`, `**610` (`Pickup`) answers with music (`Busy` -> `Idle` on hangup) |
| `710` / `*710` / `**710` | FreeSWITCH | Solo BLF simulator (`710@freeswitch`): `*710` rings `710` for `15 s`, `**710` (`Pickup`) intercepts with melody (`Busy` -> `Idle` on hangup) |
| `**1001..**1004` | Asterisk / FreeSWITCH | Directed Call Pickup for ringing extension `1001..1004` |
| `*97` | Asterisk | Own mailbox `VoiceMailMain` (`PIN = 1001..1004`; `1` listen, `7` delete) |
| `*98` | Asterisk | Any mailbox `VoiceMailMain` prompt |
| `*1001..*1004` | Asterisk | Immediate voicemail deposit after `beep` (`VoiceMail(...,s)`) |
| `1001..1004` | Active server | Direct P2P / bridged user call with RFC 4235 BLF (`Event: dialog`) on all three PBXs (`1001` Unsolicited MWI, `1002` Solicited MWI on Asterisk) |

**Kamailio Proxy (`172.21.0.2`) automatic routing:** `600–610` / `*610` / `**610` -> Asterisk, `700–710` / `*710` / `**710` -> FreeSWITCH, `1001–1004` -> registered Kamailio clients (with in-memory RFC 4235 `presence_dialoginfo` / `pua_dialoginfo`).  
*(FreeSWITCH also keeps legacy `600`/`601` aliases for direct tests.)*

---

## 3. `bmphone` Account Profiles (`Settings -> Accounts`)

| Preset | User / Pass | Domain & Registrar | Port | Transport | SRTP | Auto-enabled Lab Flags |
|---|---|---|---|---|---|---|
| Asterisk UDP/SRTP | `1001` / `secret1001` | `172.21.0.4` | `5060` | `UDP` | `Off` / `Opt` / `Req` | `Allow Lab Cleartext SDES` (if `Req`) |
| Asterisk TLS+SRTP | `1004` / `secret1004` | `172.21.0.4` | `5061` | `TLS` | `Req` | `Accept self-signed TLS certs (Lab)` |
| FreeSWITCH UDP | `1001` / `secret1001` | `172.21.0.3` | `5060` | `UDP` | `Off` / `Opt` / `Req` | `Allow Lab Cleartext SDES` (if `Req`) |
| FreeSWITCH TLS+SRTP | `1004` / `secret1004` | `172.21.0.3` | `5061` | `TLS` | `Req` | `Accept self-signed TLS certs (Lab)` |
| Kamailio Proxy | `1002` / `secret1002` | `172.21.0.2` | `5060` | `UDP` / `TCP` | `Off` / `Opt` / `Req` | `Allow Lab Cleartext SDES` (if `Req`) |

---

## 4. PBX Consoles & Live Logs

### Asterisk
```bash
docker exec -it bmphone-asterisk-1 asterisk -rvvv
# Inside CLI:
#   pjsip show endpoints
#   pjsip show aor 1002
#   pjsip show contacts
#   voicemail show users
#   core show hints
#   devstate change Custom:blf610 RINGING|INUSE|NOT_INUSE
#   pjsip set logger on
#   core show channels

docker logs -f bmphone-asterisk-1
```

### FreeSWITCH
```bash
docker exec -it bmphone-freeswitch-1 fs_cli
# Inside CLI:
#   sofia status
#   sofia status profile internal reg
#   show calls
#   sofia global siptrace on
#   /exit

docker logs -f bmphone-freeswitch-1
```

### Kamailio
```bash
# Live registration & routing trace ([REGISTER], [ROUTE->ASTERISK], [ROUTE->FREESWITCH], [ROUTE->P2P])
docker logs -f bmphone-kamailio-1

# Interactive RPC console & one-liners
docker exec -it bmphone-kamailio-1 kamcmd
docker exec bmphone-kamailio-1 kamcmd ul.dump
docker exec bmphone-kamailio-1 kamcmd tm.stats
docker exec bmphone-kamailio-1 kamcmd core.tcp_list
docker exec bmphone-kamailio-1 kamcmd core.psx
```

---

## 5. Build, Test & Run Commands

```bash
# Start / rebuild dev container and 3 SIP servers
docker compose up -d --build dev asterisk freeswitch kamailio

# Verification gate (format + clippy + all unit & live PBX tests)
docker compose exec -T dev sh -c "cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace"

# Multi-PBX integration suite only
docker compose exec -T dev sh -c "cargo test -p bmphone-core --test multi_account_integration"

# Build release GUI binary & launch on Linux host
docker compose exec -T dev sh -c "cargo build --release -p bmphone-app"
./target/release/bmphone
```

