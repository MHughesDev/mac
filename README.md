# macOS Emulator

Real macOS in a window on Windows, Linux and macOS, and a headless mode that DeviceLab drives.

**Status: QEMU backend (MAC-E2).** The core runs a VM under QEMU: the machine macOS needs, KVM/WHPX/HVF acceleration with a TCG fallback, qcow2 disks, start, stop, reset, snapshots and resource limits, and a VNC screen on loopback. It cannot run macOS yet: a device boots the UEFI firmware alone until OpenCore and the macOS download arrive (MAC-E3). The window (MAC-E5) shows the screen, has the toolbar, the device manager, the settings and the first-setup wizard; the OSK key and the install flow in it are placeholders until MAC-E3 lands. See [the plan](#plan).

## What it is

The macOS Emulator runs **real macOS** as a virtual machine on your own computer, like the Android Emulator runs Android:

- **On Windows, Linux and Intel Macs**, macOS runs as an x86_64 guest under **QEMU with OpenCore**. QEMU accelerates it with WHPX on Windows, KVM on Linux and HVF on Intel Macs. x86_64 guests stop at **macOS 26**, the last release for Intel.
- **On Apple-silicon Macs**, macOS runs on Apple's **Virtualization framework** instead (MAC-E7). That gives real ARM macOS, including releases after 26.
- **You download macOS yourself, from Apple.** The emulator starts a recovery download from Apple's servers when you ask it to (MAC-E3). This repository ships no macOS.
- **It has its own window.** The window shows the display and a toolbar (power, reset, snapshot, screenshot). It also has a device manager for creating, editing, deleting and snapshotting devices, and settings for CPU, memory, disk, resolution and HiDPI, clipboard, shared folder and network (MAC-E5).
- **It has a headless mode for DeviceLab.** `macos-emulator --headless` runs without a window and serves DeviceLab's host contract, `devicelab-emu/1` (MAC-E4). [DeviceLab](https://github.com/MHughesDev/device_lab) then offers macOS as an operating-system choice, shows the screen in its own UI and gives agents access. DeviceLab never shows the emulator's window.
- **One core serves both.** The window and headless mode are clients of the same Rust core, so no VM logic is written twice.
- **The guest agent comes with it.** The in-guest agent (`agent/`) is installed into the guest at first boot (MAC-E3). DeviceLab reaches it through the emulator's guest bridge.

The design is DeviceLab's [ADR-0030](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0030-apple-emulators-as-standalone-products.md), and the PRs are listed in its [plan](https://github.com/MHughesDev/device_lab/blob/master/docs/roadmap/apple-emulators-plan.md).

## Licence caveat

Apple's macOS licence allows macOS to run only on Apple-branded hardware. Running macOS under QEMU on a PC breaks that licence, and that is your responsibility.

- This repository ships **no macOS**: no installers, no disk images and no recovery images. You start the download from Apple yourself.
- This repository ships **no OSK key**: Apple's SMC key string is never committed. The emulator asks you for it once, at first setup, and keeps it in your operating system's keychain (MAC-E3).

The code is Apache-2.0 (see [LICENSE](LICENSE)). No affiliation with Apple. macOS is a trademark of Apple Inc.

## Layout

| Path | What it is |
| --- | --- |
| `core/` | `macos-emulator-core`, the Rust core. It holds the device spec (CPUs, memory, disk, display, image, model) and the lifecycle state machine, which uses DeviceLab's words (`creating`, `stopped`, `starting`, `running`, `stopping`, `resetting`, `quarantined`, `error`, `deleting`). It also has the `Backend` trait with its two backends, `qemu` (`core/src/backend/qemu/`) and `vz` (`core/src/backend/vz/`, which drives the Swift `vz-helper/`), the device store in a per-user data directory, the `Emulator` facade that both clients call, a small VNC client for the device's screen (`core/src/rfb.rs`), and the loopback JPEG frames server the `vz` screen uses (`core/src/frames.rs`). |
| `vz-helper/` | A Swift package (Apple silicon, macOS 14+) that runs one VM with Virtualization.framework: IPSW install, window capture, input, the vsock bridge to the guest agent, save and restore of VM state. The core drives it with JSON lines on stdin and stdout; `vz-helper/README.md` has the protocol. Ported from DeviceLab's parked `apple_vz` helper. |
| `cli/` | `macos-emulator`, the headless command. `--headless` serves [`devicelab-emu/1`](https://github.com/MHughesDev/device_lab/blob/master/docs/api/emulator-protocol.md) (`cli/src/devicelab_emu/`); `--protocols` says so in one JSON line. `cli/conformance/` holds DeviceLab's conformance vectors, pinned to a device_lab commit, and `cli/tests/conformance.rs` plays them. See [Headless mode](#headless-mode). |
| `app/` | The desktop window: a Tauri v2 shell (`app/src-tauri`) with a React 19 + Vite + TypeScript frontend (`app/src`). It shows the VNC screen on a canvas (scaling, HiDPI, full screen, keyboard capture, a Mac keyboard on a PC), with the toolbar, the device manager, the settings and the first-setup wizard. In a plain browser it runs against a fake core (`bun run dev`). |
| `agent/` | The in-guest macOS agent, a Swift launchd daemon that speaks [`devicelab-guest/1`](https://github.com/MHughesDev/device_lab/blob/master/docs/api/guest-protocol.md). See [agent/README.md](agent/README.md). |

The data directory holds one folder per device under `devices/`. It is `%LOCALAPPDATA%\macOS Emulator` on Windows, `~/Library/Application Support/macOS Emulator` on macOS and `~/.local/share/macos-emulator` on Linux. `MACOS_EMULATOR_DATA_DIR` or `--data-dir` overrides it.

## QEMU

On Windows, Linux and Intel Macs the emulator runs devices with [QEMU](https://www.qemu.org/) 8 or newer, which you install yourself:

- **Linux:** `sudo apt install qemu-system-x86 qemu-utils ovmf` (or your distribution's packages). For speed, your user needs `/dev/kvm` (the `kvm` group). macOS also needs `kvm.ignore_msrs=1`; the device's runtime notes say so when it is off.
- **Windows:** the QEMU installer from qemu.org. For speed, turn on **Windows Hypervisor Platform** in Windows Features.
- **Intel Mac:** `brew install qemu`. HVF is used when the Mac supports it.

Without an accelerator the device still runs, emulated (TCG), and reports `slow: true` with the reason. The emulator finds `qemu-system-x86_64` and `qemu-img` on `PATH`, and the UEFI firmware (OVMF) in the usual places. These environment variables override that:

| Variable | What |
| --- | --- |
| `MACOS_EMULATOR_QEMU_DIR` | The directory that holds `qemu-system-x86_64` and `qemu-img` |
| `MACOS_EMULATOR_FIRMWARE_CODE`, `MACOS_EMULATOR_FIRMWARE_VARS` | The UEFI firmware code and the template of each device's variables (both needed) |
| `MACOS_EMULATOR_ACCEL` | Force `kvm`, `whpx`, `hvf` or `tcg` |
| `MACOS_EMULATOR_QEMU_CPU` | Override the `-cpu` value |

What a device runs on: a q35 machine, a Haswell-class Intel CPU (`Haswell-noTSX`, vendor GenuineIntel), an AHCI disk, a vmxnet3 NIC on QEMU's user-mode network, a USB keyboard and tablet, and a VGA display at the device's resolution. QMP, QEMU's control channel, is a Unix socket in the device's folder (a loopback TCP port on Windows). The screen is QEMU's VNC server on 127.0.0.1 with a fresh random password each start. Nothing listens on any other address. A running device reports what it actually got: the accelerator, the CPUs, the memory and the disk size, the VNC endpoint, and notes such as CPUs clamped to the host's count.

Stop presses the ACPI power button, then asks QEMU to quit, then kills it. Snapshots are `savevm`/`loadvm`/`delvm` while running (with memory; not under WHPX, which cannot save a running VM) and `qemu-img snapshot` while stopped (disks only). Reset returns to the snapshot named `clean` when there is one, and otherwise gives the device a blank disk and fresh UEFI variables.

## Build and run

You need Rust (stable, 1.85 or newer) and [Bun](https://bun.sh). On Linux you also need the WebKitGTK development packages that Tauri uses:

```sh
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev
```

Windows needs WebView2, which Windows 11 already has. macOS needs nothing extra.

```sh
# The core and the headless command
cargo test -p macos-emulator-core -p macos-emulator-cli
cargo run -p macos-emulator-cli -- --headless

# The window: dev server and hot reload
cd app && bun install && bun run tauri dev
```

`bun run tauri build` (in `app/`) builds a release binary. The installers are built by the release workflow ([Releases](#releases)). All the checks are in [TESTING.md](TESTING.md).

## Headless mode

`macos-emulator --headless --data-dir DIR [--token-file PATH] [--port N]` is the command DeviceLab runs (it finds it with `macos-emulator --protocols`). The control token is in `DEVICELAB_EMU_TOKEN` or in the file `--token-file` names, never on the command line. The emulator listens on `127.0.0.1` only, writes one ready line (`{"protocol":"devicelab-emu/1","host":"127.0.0.1","port":N}`) to standard output, and ends, stopping its devices, on `shutdown`, end of standard input or SIGTERM (CTRL_BREAK on Windows). Exit status: 0 a normal end, 1 it could not start (port taken, bad data directory, unreadable token file, QEMU or its firmware missing), 2 a usage error (unknown option, no token or two, a malformed token). Logs go to standard error and to `logs`.

What it serves, against the emulator protocol:

- **Capabilities:** `snapshot_save`, `snapshot_restore`, `snapshot_list`, `snapshot_delete`, `snapshot_live` (not under WHPX, which cannot save a running VM), `set_display`, `input_pointer`, `input_key`, `input_text`, and revision 1.1's `open_url` (the guest agent's `open_url`, over the guest channel on both backends; a device whose guest does not answer gets `failed`). Not served, and so `unsupported`: `input_button` (no model lists a button, so `shake` is not offered either), `input_touch`, `set_rotation`, `set_location_route` and `set_orientation` (they do not apply to a Mac), `clipboard_*` and the other extended controls. The `increased_contrast` flag is not offered: it is a parameter of `set_appearance`, which a Mac does not serve, and `devicelab-guest/1` has no op to set it. `hello` carries no revision number (the protocol keeps revisions off the wire); the capabilities are what is served.
- **Screen:** `rfb`, QEMU's own VNC server on loopback with a password new at every start. The input methods send RFB key and pointer events over the same server.
- **Images:** `macos-26`, `macos-15`, `macos-14`, `macos-13`, all `interactive` until MAC-E3 (a person finishes the installer on the screen). The seam is `SetupFlow` (`cli/src/devicelab_emu/setup.rs`): an image whose flow says `automatic` is `done` after `create`, and `Server::finish_setup(device)` marks an interactive one `done` and takes its `clean` baseline.
- **Guest channel:** `guest_connect` relays to a virtio-serial port named `com.devicelab.guest`, which QEMU serves as a loopback TCP socket (`-chardev socket,...,host=127.0.0.1,server=on`). QEMU's vsock device is Linux-only and a macOS guest has no vsock driver, so this is the one channel that works on Windows, Linux and Intel Macs. This PR provides the host side only: macOS has no stock driver for either device, so how the in-guest agent (which listens on vsock port 7070 today, see `agent/README.md`) reaches the port is for MAC-E3 and the agent to settle. On Apple silicon (MAC-E7) it will be vsock. One connection to the channel at a time. The guest token DeviceLab gives `create` is kept in `guest-token` (0600) in the device's directory and never sent anywhere.
- **Devices:** DeviceLab chooses the device id. Each device's directory has the core's `device.json` and the protocol layer's `emu.json`. Every device is `stopped` when the process starts. The core's `quarantined` (a failed reset) is reported as `error`, and `deleting` is never shown.

## Releases

Every release is a GitHub release tagged `v<version>` (the version in `Cargo.toml` and `app/package.json`; the workflow refuses a tag that disagrees). `.github/workflows/release.yml` builds everything on Windows, Linux and macOS runners, installs each installer on its runner and starts the headless command from the installed copy, then publishes. Only a `v*` tag publishes. A manual run (workflow dispatch) and every pull request build and verify the same files and keep them as the `release-assets` artifact.

### Asset names and checksums

| File | For |
|---|---|
| `macOS-Emulator-<version>-windows-x64-setup.exe` | Windows 10 and 11, x64 (NSIS, per-user) |
| `macOS-Emulator-<version>-linux-x64.deb` | Debian and Ubuntu |
| `macOS-Emulator-<version>-linux-x64.AppImage` | other Linux distributions |
| `macOS-Emulator-<version>-macos-x64.dmg` | Intel Macs, with QEMU |
| `macOS-Emulator-<version>-macos-arm64.dmg` | Apple silicon (the Virtualization-framework backend, MAC-E7; no QEMU in it) |
| `devicelab-guest-agent-<agent version>-macos-universal.pkg` | the guest agent, installed inside a macOS guest (`agent/VERSION`, see [agent/README.md](agent/README.md)) |
| `SHA256SUMS` | the checksum of every file above |

`SHA256SUMS` is the output of `sha256sum`: one line per file, `<64 lowercase hex digits>`, two spaces, the file name (no directory), sorted by name. `sha256sum -c SHA256SUMS` and `shasum -a 256 -c SHA256SUMS` read it. On Windows, compare `(Get-FileHash .\<file name>).Hash` (it prints upper case) with the file's line, ignoring case. The URL of a file is `https://github.com/MHughesDev/mac/releases/download/v<version>/<file name>`; DeviceLab's components pin that URL and the file's sha256 from `SHA256SUMS`. (The guest agent package is also inside every installer, in an `agent` folder beside `qemu`, and the emulator finds it there; DeviceLab does not need to pin it.) Assets are never replaced once published: a fix is a new version. The names are fixed in `packaging/release-assets.sh`, and the workflow fails if this table and the script disagree.

### Where the command is installed

DeviceLab finds the headless `macos-emulator` where its [emulator protocol](https://github.com/MHughesDev/device_lab/blob/master/docs/api/emulator-protocol.md) says. The installers put it there, next to the window's program (`macos-emulator-app`), and the release workflow checks these exact paths on each runner:

| Installer | Command |
|---|---|
| Windows `-setup.exe` (per-user) | `%LOCALAPPDATA%\Programs\macOS Emulator\macos-emulator.exe` |
| Linux `.deb` | `/usr/bin/macos-emulator` |
| macOS `.dmg` (drag the app to `/Applications` or `~/Applications`) | `macOS Emulator.app/Contents/MacOS/macos-emulator` |

The AppImage is not a place DeviceLab looks: set the path in DeviceLab's settings or use the `.deb`.

### The guest agent package in the installers

Every installer also carries the guest agent `.pkg` of the same release (built by the release's `agent` job): `agent\` beside the program on Windows, `/usr/lib/macOS Emulator/agent/` on Linux, `Contents/Resources/agent/` in the macOS app. At startup the app and the headless command point `MACOS_EMULATOR_AGENT_PKG` at it unless it is already set, which is how the guest setup finds the package; DeviceLab sets nothing. The workflow checks the file is in each installer.

### QEMU in the installers

The Windows, Linux and Intel Mac installers carry QEMU (`qemu-system-x86_64`, `qemu-img`, their libraries and the UEFI firmware), so nothing else needs installing. The emulator uses it unless `MACOS_EMULATOR_QEMU_DIR` names another (the bundled folder is `qemu` beside the program on Windows, `/usr/lib/macOS Emulator/qemu/bin` on Linux, `Contents/Resources/qemu/bin` in the app on macOS). Apple silicon uses the Virtualization framework and carries no QEMU. The Apple-silicon dmg carries `vz-helper` in `Contents/MacOS`, next to `macos-emulator`, signed with `vz-helper/vz-helper.entitlements` (the virtualization entitlement; ad hoc unless a Developer ID is configured), and needs macOS 14 or later. The first time a Mac VM shows its window, macOS asks to let `vz-helper` record the screen: grant **Screen Recording** to `vz-helper` in System Settings, Privacy and Security (the helper captures the VM's window, and it is a separate program from the app, so it is listed on its own). The Apple-silicon installer is cross-built on an Intel runner, so CI checks its contents (architecture, entitlement) but cannot start it; that needs an Apple-silicon Mac.

The exact versions and SHA-256 checksums are in `packaging/qemu/pins.env`; every download is checked against them and the build stops on a mismatch. Linux and macOS build QEMU from the pinned source release (`packaging/qemu/stage-unix.sh`); Windows unpacks the pinned QEMU for Windows installer by Stefan Weil (`packaging/qemu/stage-windows.sh`), which is QEMU 7.1 or newer (the core's QMP uses AF_UNIX there). QEMU is GPL-2.0: each installer includes its licence texts in `qemu/licenses/` and `qemu/SOURCE.txt`, which points to the corresponding source (a pinned URL and checksum, and the recipe).

### Installing an unsigned build

The builds are unsigned until the maintainer adds signing secrets (below). That is fine to use, but the system warns:

- **Windows (SmartScreen):** "Windows protected your PC" appears for an unsigned installer. Choose **More info**, then **Run anyway**. Check the file against `SHA256SUMS` first (`Get-FileHash .\macOS-Emulator-...-setup.exe`).
- **macOS (Gatekeeper):** open the dmg and drag the app to Applications. The first time, Control-click the app, choose **Open**, then **Open** again. If macOS says the app is damaged (a quarantined download), run `xattr -dr com.apple.quarantine "/Applications/macOS Emulator.app"`. The guest agent `.pkg` installs with `sudo installer -pkg devicelab-guest-agent-<version>-macos-universal.pkg -target /`.
- **Linux:** `sudo apt install ./macOS-Emulator-<version>-linux-x64.deb`, or `chmod +x` the AppImage and run it.

### Update notice

At startup the window asks GitHub (`/repos/MHughesDev/mac/releases/latest`: published releases only, not drafts or pre-releases) whether a newer version exists and shows a notice with a link to its release page. It never downloads or installs anything. It can be turned off in Settings, and `MACOS_EMULATOR_UPDATE_URL` points it at another server (for tests). The headless command does not check. The logic is `app/src-tauri/src/update.rs`, tested against a fake HTTP server.

### Cutting a release

1. In a PR, set the version in `Cargo.toml` (`[workspace.package]`) and `app/package.json`, and refresh `Cargo.lock`. Bump `agent/VERSION` and `AgentInfo.version` only when the agent changed.
2. Merge it, then push the tag: `git tag v<version> && git push origin v<version>`.
3. The workflow builds, verifies and publishes. Download one file and check it against `SHA256SUMS`.

### Signing (optional)

Signing switches on when these repository secrets exist; without them the same workflow produces unsigned builds. It never signs on a pull request.

| Secret | What |
|---|---|
| `WINDOWS_SIGNING_PFX`, `WINDOWS_SIGNING_PFX_PASSWORD` | base64 of an Authenticode `.pfx`, and its password. `WINDOWS_TIMESTAMP_URL` is optional (default `http://timestamp.digicert.com`) |
| `MACOS_SIGNING_P12`, `MACOS_SIGNING_P12_PASSWORD` | base64 of a `.p12` with the Developer ID Application and Developer ID Installer identities |
| `MACOS_CODESIGN_IDENTITY`, `MACOS_INSTALLER_IDENTITY` | e.g. `Developer ID Application: Name (TEAMID)` and `Developer ID Installer: Name (TEAMID)` |
| `APPLE_NOTARY_APPLE_ID`, `APPLE_NOTARY_TEAM_ID`, `APPLE_NOTARY_PASSWORD` | optional: notarize with an Apple ID and an app-specific password |

The signing paths have not run yet (no certificates exist); check the first signed release with `signtool verify /pa`, `codesign --verify --deep --strict` and `spctl -a -vv` on real machines.

### Building an installer by hand

```sh
packaging/qemu/stage-unix.sh app/src-tauri/stage/qemu      # Linux or macOS; stage-windows.sh on Windows (Git Bash)
packaging/stage-app.sh                                      # the headless command, as Tauri's sidecar
agent/packaging/build-pkg.sh && mkdir -p app/src-tauri/stage/agent && cp agent/out/*.pkg app/src-tauri/stage/agent/   # on a Mac; any .pkg will do for a trial build
cd app && bun install --frozen-lockfile && bun run tauri build --bundles deb --config src-tauri/tauri.bundle.conf.json
```

The installers appear in `target/release/bundle/`. For a build without QEMU, put any file in `app/src-tauri/stage/qemu/`.

## Plan

| PR | What |
| --- | --- |
| MAC-E1 | The skeleton: the Tauri app, the core crate, the headless command and CI. Orbit is retired. |
| MAC-E2 | The QEMU backend: a q35 machine with an AHCI disk, a vmxnet3 NIC and a VNC display, WHPX/KVM/HVF with a TCG fallback, create/boot/stop/reset/snapshot, resource limits. |
| MAC-E3 | Getting macOS: OpenCore, the recovery download from Apple, the install flow, first-boot provisioning of the guest agent, the OSK key in the keychain. |
| MAC-E4 | Headless mode serving `devicelab-emu/1`, passing DeviceLab's conformance vectors. |
| MAC-E5 | The window: the display with scaling and HiDPI, the toolbar, the device manager, the settings. |
| MAC-E6 | Packaging and releases: installers with QEMU bundled, the guest agent `.pkg` in the same release, SHA256SUMS, an update notice. See [Releases](#releases). |
| MAC-E7 | The Virtualization-framework backend for Apple silicon. |

## Contributing

Read [AGENTS.md](AGENTS.md) and [TESTING.md](TESTING.md). The contracts, `devicelab-emu/1` and `devicelab-guest/1`, live in DeviceLab's `docs/api/`. Change them there first.
