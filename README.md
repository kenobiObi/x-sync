# x-sync - Linux side

Control your Linux computer (Fedora, Debian, Ubuntu; GNOME / KDE; X11 / Wayland) from your
Android phone: real-time clipboard sync, mouse/keyboard/media control, power control.

### Android

[Download the apk (latest version)](https://github.com/kenobiObi/x-sync/releases/download/v1.0.0/xsync-v1.0.0.apk)


## Install

```bash
./install.sh            # builds from source, installs, starts the service
xsync pair         # shows a QR code + 6-digit code
```

Packages: `cargo install cargo-deb && cargo deb` (Debian/Ubuntu),
`cargo install cargo-generate-rpm && cargo build --release && cargo generate-rpm` (Fedora).
After a package install run `systemctl --user enable --now xsync`.

If `xsync status` reports `uinput NOT accessible`, log out and log in again
(the udev rule grants /dev/uinput to the active session user).

## Graphical panel

`xsync gui` (or the "x-sync" entry of the applications menu) opens the control panel:
Dashboard (start/stop/restart, autostart, features, fingerprint), Pair a phone (QR code,
manual code, countdown), Phones (revoke), Settings (saved to config.toml, restarts the
service), Logs (service journal). The terminal commands below keep working unchanged.
Headless build without GUI: `cargo build --release --no-default-features`.

## Commands

| Command | Role |
|---|---|
| `xsync daemon` | Server (started by the systemd user unit) |
| `xsync pair` | New phone: QR code + code (5 min, single use, 5 attempts) |
| `xsync devices` | Trusted phones |
| `xsync revoke <id\|name>` | Remove a phone (disconnected within 5 s) |
| `xsync status` | Daemon, addresses, fingerprint, uinput access |
| `xsync keys` | Key names accepted by the protocol |
| `xsync gui` | Graphical control panel |

Config: `~/.config/xsync/config.toml` (port, feature toggles, notifications).
Logs: `journalctl --user -u xsync -f`.

## Security

- TLS with a self-signed certificate; the phone **pins the SHA-256 fingerprint** (given by the QR code).
- Pairing code is single use, expires in 5 minutes, destroyed after 5 wrong attempts.
- Only a hash of each phone token is stored; files are mode 0600.
- Nothing is reachable before authentication; unauthenticated connections are dropped after 20 s.

## Protocol v1 (for the Android app)

- Discovery: mDNS `_xsync._tcp.local.` (TXT: `id`, `fp`, `name`, `v`), or the QR code.
- QR content (JSON): `{"app":"xsync","v":1,"name","id","hosts":[ips],"port","fp","code"}`.
- Connect to `wss://<host>:<port>`, accept **only** the certificate whose SHA-256 equals `fp`.
- One JSON object per text frame. Server sends `hello` first.
- Authenticate with `{"type":"pair","code","device_id","device_name"}` (first time, answer
  `pair_ok` with `token`, store it) or `{"type":"auth","device_id","token"}`; answer `auth_ok`
  with `capabilities` {clipboard, input, power}.
- Send `{"type":"ping"}` every 15 s (idle connections are closed after 45 s).

Commands (phone -> computer):

```json
{"type":"clipboard_set","text":"..."}      {"type":"clipboard_get"}
{"type":"mouse_move","dx":4.5,"dy":-2}
{"type":"mouse_button","button":"left|right|middle","action":"click|double_click|press|release"}
{"type":"scroll","dx":0,"dy":1.5}           // dy > 0 scrolls down, in wheel notches
{"type":"key","key":"tab","modifiers":["alt"]}
{"type":"text","text":"Bonjour","terminal":false}
{"type":"power","action":"lock|logout|suspend|hibernate|reboot|shutdown"}
{"type":"system_info"}                      {"type":"unpair"}
```

Events (computer -> phone): `clipboard {text}`, `system_info {info}`, `power_ack {action}`,
`pong`, `unpaired`, `error {code,message}` (codes: bad_request, auth_required, auth_failed,
pairing_not_active, pairing_wrong_code, disabled, unavailable, command_failed, too_large, revoked).

Notes: `text` is typed through clipboard + Ctrl+V (Ctrl+Shift+V if `terminal`), so it works
with any keyboard layout (AZERTY included). `key` accepts non-letter keys, `c`/`v`/`x`
(layout-stable), F-keys, media, volume and brightness keys.
