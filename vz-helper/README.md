# vz-helper

Runs one macOS guest with Apple's Virtualization.framework on an Apple-silicon Mac (macOS 14 or later). The Rust
core (`core/src/backend/vz`) starts it and talks to it in JSON lines; the helper has no network port of its own for
control and no token.

Origin: ported from the DeviceLab `apple_vz` helper (`devicelab` repository, `apps/api/app/engines/_tbd/apple_vz/helper/main.swift`,
with `apple_common/swift/Wire.swift` and `Imaging.swift`; DeviceLab ADR-0029 and ADR-0030). The VM bundle, the
installer, the window capture, the synthesised input and the guest byte pump are that code. What changed here: the
control channel (stdin and stdout JSON lines instead of a token-protected TCP socket), a `boot` command that makes the
VM (so one process can halt, restore files and boot again, or boot from saved state), save and restore of the running
state, `probe` and `fetch`, and a loopback listener the helper opens for the guest channel.

## Build

```
swift build -c release --package-path vz-helper
codesign --force -s - --entitlements vz-helper/vz-helper.entitlements "$(swift build -c release --package-path vz-helper --show-bin-path)/vz-helper"
```

The `com.apple.security.virtualization` entitlement is required to start a VM; an ad hoc signature is enough on the
Mac that built it. The emulator finds the helper next to its own executable (`vz-helper`), on `PATH`, or at
`MACOS_EMULATOR_VZ_HELPER`. Packaging (signing for distribution) is MAC-E6's.

Frames come from ScreenCaptureKit: macOS asks once for the Screen Recording permission for `vz-helper`.

## One-shot commands

Each prints JSON lines on stdout and exits 0, or prints `{"error": "..."}` and exits 1. Diagnostics go to stderr.

| Command | Output |
|---|---|
| `--version` | the version, as plain text |
| `probe` | `{"version", "macos", "arm64", "virtualization", "save_restore"}` |
| `latest-ipsw` | `{"url", "build", "os_version"}`: the newest restore image this Mac supports (from Apple) |
| `fetch --url U --out F` | `{"progress": 0..1}` lines, then `{"done": true}` |
| `install --bundle D --ipsw F [--cpus N --memory-mb M --disk-gb G --width W --height H --ppi P]` | `{"os_version", "build"}` (read from the IPSW), `{"progress": 0..1}` lines, `{"done": true}` |
| `machine-id --out F` | writes a fresh `VZMacMachineIdentifier` (its `dataRepresentation`) to `F`, then `{"done": true}`. A duplicated device gets one so two copies can run at once |

`install` creates the bundle `D`: `Disk.img` (sparse), `AuxiliaryStorage`, `HardwareModel`, `MachineIdentifier` and
`config.json` (`mac_address`, `os_version`, `build`), then installs macOS from the IPSW. It does not boot the guest.

## `run`

```
vz-helper run --bundle D [--share DIR] [--cpus N] [--memory-mb M] [--width W --height H --ppi P] [--window background|visible]
```

The helper shows the VM in a window (behind other windows unless `--window visible`; Virtualization.framework draws
a guest display only into a `VZVirtualMachineView`), opens a loopback listener for the guest agent, then prints one
`ready` event and serves requests on stdin. `--share DIR` is shared read-only into the guest (VirtioFS, automount tag;
it appears as `/Volumes/My Shared Files/DeviceLab`). Closing stdin powers the VM off and exits the helper.

### Lines

A request is one line: `{"id": 7, "cmd": "frame", ...}`. Requests are answered one at a time, in order. A reply is
`{"id": 7, "ok": true, ...}` or `{"id": 7, "ok": false, "error": "...", "code": "busy", "hint": "..."}`. A reply with
`"bytes": K` is followed by exactly K raw bytes (no newline). An event has `event` and no `id`:

- `{"event": "ready", "version", "guest_port", "save_restore"}`: once, before the guest boots. `guest_port` is the
  loopback TCP port of the guest relay: every connection to it is joined to a new vsock connection to the guest agent
  on port 7070 as a raw byte relay, until either side closes. `save_restore` says whether this VM's configuration can
  be saved (`validateSaveRestoreSupport`).
- `{"event": "state", "state": "stopped"}`: the guest shut down or the VM was stopped; the helper exits right after.

### Commands

| `cmd` | Fields | Reply fields |
|---|---|---|
| `boot` | `restore` (optional path of a saved state) | `cpus`, `memory_mib`, `width`, `height` |
| `halt` | | power off now, keep the helper (the VM can be booted again from the bundle's files) |
| `pause`, `resume` | | |
| `save_state` | `path` | the VM must be paused; writes the machine state to `path` (macOS 14) |
| `state` | | `state` (`stopped`, `starting`, `running`, `paused`, `stopping`, `error`), `error` |
| `frame` | `max_width`, `quality` (0..1) | `width`, `height`, `format: "jpeg"`, then `bytes` of JPEG |
| `pointer` | `action` (`move`, `down`, `up`), `x`, `y` (guest pixels), `button` (`left`, `right`), `clicks` | |
| `scroll` | `x`, `y`, `dx`, `dy` (lines) | |
| `key` | `keycode` (macOS virtual key code), `down`, `chars` | |
| `keys` | `strokes`: `[[keycode, down, chars], ...]`, `delay_ms` | |
| `display` | `width`, `height` | resizes the running guest's display; the same two numbers back |
| `stop` | `force` | graceful (asks the guest to shut down) or immediate; then the `state` event |
| `show` | | brings the VM window to the front |
| `quit` | | powers off and exits |

Error codes: `bad_request`, `busy` (not in the right state), `unknown_command`, `capture_failed`, `no_window`,
`timeout`, `guest_unavailable`, `failed`.

A `keys` stroke with key code `65535` means "no key, only these characters": a character with no key on the US layout.
The helper hands it to the view as characters only and logs it; the guest keyboard takes key codes, so such text is
best effort and usually does not arrive.

## The bundle

`Disk.img`, `AuxiliaryStorage`, `HardwareModel`, `MachineIdentifier`, `config.json` belong to the helper; the core also
keeps `snapshots/`, `vz.json` and `share/` in the same folder. The helper reads the bundle on every `boot`, so the core
can replace `Disk.img` and `AuxiliaryStorage` (a snapshot restore) between a `halt` and a `boot`.

## Tests

`core/tests/vz_fake/fake_helper.rs` is a fake `vz-helper` that speaks these lines with no VM behind them. The core's
tests and the CLI conformance runner use it, so the Rust side runs on Linux CI. The Swift code itself is compiled by
the `vz-helper` job on `macos-latest` (see `.github/workflows/check.yml`); a hosted runner cannot boot a VM.
