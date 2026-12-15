# macOS Emulator

Real macOS in a window on Windows, Linux and macOS, and a headless mode that DeviceLab drives.

**Status: getting macOS (MAC-E3).** The core runs a VM under QEMU (MAC-E2) and now gets macOS onto it: a pinned OpenCore with a per-device Mac identity, the macOS recovery download from Apple (verified, resumable), the install flow with its setup state (`required`, `in_progress`, `done`) and `clean` baseline, the OSK key in your OS keychain, and the guest agent provisioned at first boot. Steps for a person: [docs/macos-setup.md](docs/macos-setup.md). Real installs have not yet been run on real hardware. The window (MAC-E5) shows the screen and has the first-setup wizard. See [the plan](#plan).

## What it is

The macOS Emulator runs **real macOS** as a virtual machine on your own computer, like the Android Emulator runs Android:

- **On Windows, Linux and Intel Macs**, macOS runs as an x86_64 guest under **QEMU with OpenCore**. QEMU accelerates it with WHPX on Windows, KVM on Linux and HVF on Intel Macs. x86_64 guests stop at **macOS 26**, the last release for Intel.
- **On Apple-silicon Macs**, macOS runs on Apple's **Virtualization framework** instead (MAC-E7). That gives real ARM macOS, including releases after 26.
- **You download macOS yourself, from Apple.** The emulator starts a recovery download from Apple's servers when you ask it to, checks it against Apple's signed chunklist and resumes it if it is interrupted. This repository ships no macOS.
- **It has its own window.** The window shows the display and a toolbar (power, reset, snapshot, screenshot). It also has a device manager for creating, editing, deleting and snapshotting devices, and settings for CPU, memory, disk, resolution and HiDPI, clipboard, shared folder and network (MAC-E5).
- **It has a headless mode for DeviceLab.** `macos-emulator --headless` runs without a window and serves DeviceLab's host contract, `devicelab-emu/1` (MAC-E4). [DeviceLab](https://github.com/MHughesDev/device_lab) then offers macOS as an operating-system choice, shows the screen in its own UI and gives agents access. DeviceLab never shows the emulator's window.
- **One core serves both.** The window and headless mode are clients of the same Rust core, so no VM logic is written twice.
- **The guest agent comes with it.** The in-guest agent (`agent/`) is put on a provisioning disk with the device's token and installed at first boot (an auto-install path and a manual fallback, [docs/macos-setup.md](docs/macos-setup.md)). DeviceLab reaches it through the emulator's guest bridge.

The design is DeviceLab's [ADR-0030](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0030-apple-emulators-as-standalone-products.md), and the PRs are listed in its [plan](https://github.com/MHughesDev/device_lab/blob/master/docs/roadmap/apple-emulators-plan.md).

## Licence caveat

Apple's macOS licence allows macOS to run only on Apple-branded hardware. Running macOS under QEMU on a PC breaks that licence, and that is your responsibility.

- This repository ships **no macOS**: no installers, no disk images and no recovery images. You start the download from Apple yourself.
- This repository ships **no OSK key**: Apple's SMC key string is never committed. The emulator asks you for it once, at first setup, and keeps it in your operating system's keychain.
- Third-party licences (OpenCore, its kexts, the references used and the ones deliberately not used) are in [NOTICE](NOTICE).

The code is Apache-2.0 (see [LICENSE](LICENSE)). No affiliation with Apple. macOS is a trademark of Apple Inc.

## Layout

| Path | What it is |
| --- | --- |
| `core/` | `macos-emulator-core`, the Rust core. `core/src/macos/` gets macOS onto a QEMU device: OpenCore, the recovery download, the OSK key, the Mac identity, the install flow and the guest provisioning. It holds the device spec (CPUs, memory, disk, display, image, model) and the lifecycle state machine, which uses DeviceLab's words (`creating`, `stopped`, `starting`, `running`, `stopping`, `resetting`, `quarantined`, `error`, `deleting`). It also has the `Backend` trait with its two backends, `qemu` (`core/src/backend/qemu/`) and `vz` (`core/src/backend/vz/`, which drives the Swift `vz-helper/`), the device store in a per-user data directory, the `Emulator` facade that both clients call, a small VNC client for the device's screen (`core/src/rfb.rs`), and the loopback JPEG frames server the `vz` screen uses (`core/src/frames.rs`). |
| `vz-helper/` | A Swift package (Apple silicon, macOS 14+) that runs one VM with Virtualization.framework: IPSW install, window capture, input, the vsock bridge to the guest agent, save and restore of VM state. The core drives it with JSON lines on stdin and stdout; `vz-helper/README.md` has the protocol. Ported from DeviceLab's parked `apple_vz` helper. |
| `cli/` | `macos-emulator`, the headless command. `--headless` serves [`devicelab-emu/1`](https://github.com/MHughesDev/device_lab/blob/master/docs/api/emulator-protocol.md) (`cli/src/devicelab_emu/`); `--protocols` says so in one JSON line. `cli/conformance/` holds DeviceLab's conformance vectors, pinned to a device_lab commit, and `cli/tests/conformance.rs` plays them. See [Headless mode](#headless-mode). |
| `app/` | The desktop window: a Tauri v2 shell (`app/src-tauri`) with a React 19 + Vite + TypeScript frontend (`app/src`). It shows the VNC screen on a canvas (scaling, HiDPI, full screen, keyboard capture, a Mac keyboard on a PC), with the toolbar, the device manager, the settings and the first-setup wizard. In a plain browser it runs against a fake core (`bun run dev`). |
| `agent/` | The in-guest macOS agent, a Swift launchd daemon that speaks [`devicelab-guest/1`](https://github.com/MHughesDev/device_lab/blob/master/docs/api/guest-protocol.md). See [agent/README.md](agent/README.md). |

The data directory holds one folder per device under `devices/`. It is `%LOCALAPPDATA%\macOS Emulator` on Windows, `~/Library/Application Support/macOS Emulator` on macOS and `~/.local/share/macos-emulator` on Linux. `MACOS_EMULATOR_DATA_DIR` or `--data-dir` overrides it.

## QEMU

On Windows, Linux and Intel Macs the emulator runs devices with [QEMU](https://www.qemu.org/) 8 or newer, which you install yourself:

- **Linux:** `sudo apt install qemu-system-x86 qemu-utils ovmf` (or your distribution's packages). For speed, your user needs `/dev/kvm` (the `kvm` group). **macOS needs `kvm.ignore_msrs=1`**, or the guest stops at boot: `echo 1 | sudo tee /sys/module/kvm/parameters/ignore_msrs`, and `options kvm ignore_msrs=1` in `/etc/modprobe.d/kvm.conf` to keep it. The device's runtime notes say so when it is off.
- **Windows:** the QEMU installer from qemu.org, **version 7.1 or newer** (QMP runs on a Unix-domain socket there too; an older QEMU is refused, with no TCP fallback). For speed, turn on **Windows Hypervisor Platform** in Windows Features.
- **Intel Mac:** `brew install qemu`. HVF is used when the Mac supports it.

Without an accelerator the device still runs, emulated (TCG), and reports `slow: true` with the reason. The emulator finds `qemu-system-x86_64` and `qemu-img` on `PATH`, and the UEFI firmware (OVMF) in the usual places. These environment variables override that:

| Variable | What |
| --- | --- |
| `MACOS_EMULATOR_QEMU_DIR` | The directory that holds `qemu-system-x86_64` and `qemu-img` |
| `MACOS_EMULATOR_FIRMWARE_CODE`, `MACOS_EMULATOR_FIRMWARE_VARS` | The UEFI firmware code and the template of each device's variables (both needed) |
| `MACOS_EMULATOR_ACCEL` | Force `kvm`, `whpx`, `hvf` or `tcg` |
| `MACOS_EMULATOR_QEMU_CPU` | Override the `-cpu` value |
| `MACOS_EMULATOR_AGENT_PKG` | The guest agent's `.pkg` to put on the provisioning disk |
| `MACOS_EMULATOR_RECOVERY_URL` | Another recovery server (a mirror) instead of Apple's |
| `MACOS_EMULATOR_OC_KEXTS` | `0` leaves Lilu and RestrictEvents out of OpenCore |

What a device runs on: a q35 machine, a Haswell-class Intel CPU (`Haswell-noTSX`, vendor GenuineIntel, deliberately **without `invtsc`**, which would block snapshots; see [docs/macos-setup.md](docs/macos-setup.md)), OpenCore as the first boot disk, an AHCI system disk, the Apple SMC (`isa-applesmc`, with the OSK key), a per-device Mac identity in the SMBIOS tables (a `MacPro7,1` by default), a vmxnet3 NIC on QEMU's user-mode network, a USB keyboard and tablet, and a VGA display at the device's resolution. QMP, QEMU's control channel, is a Unix-domain socket in the device's folder on every host, Windows included. The screen is QEMU's VNC server on 127.0.0.1 with a fresh random password each start. Nothing listens on any other address. A running device reports what it actually got: the accelerator, the CPUs, the memory and the disk size, the VNC endpoint, and notes such as CPUs clamped to the host's count.

Stop presses the ACPI power button, then asks QEMU to quit, then kills it. Snapshots are `savevm`/`loadvm`/`delvm` while running (with memory; not under WHPX, which cannot save a running VM) and `qemu-img snapshot` while stopped (disks only). Reset returns to the snapshot named `clean`, which the emulator takes when setup is done, and before that gives the device a blank disk and the installer again.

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

`bun run tauri build` (in `app/`) builds a release binary. Installers (NSIS, AppImage and deb, dmg) are MAC-E6. All the checks are in [TESTING.md](TESTING.md).

## Headless mode

`macos-emulator --headless --data-dir DIR [--token-file PATH] [--port N]` is the command DeviceLab runs (it finds it with `macos-emulator --protocols`). The control token is in `DEVICELAB_EMU_TOKEN` or in the file `--token-file` names, never on the command line. The emulator listens on `127.0.0.1` only, writes one ready line (`{"protocol":"devicelab-emu/1","host":"127.0.0.1","port":N}`) to standard output, and ends, stopping its devices, on `shutdown`, end of standard input or SIGTERM (CTRL_BREAK on Windows). Exit status: 0 a normal end, 1 it could not start (port taken, bad data directory, unreadable token file, QEMU or its firmware missing), 2 a usage error (unknown option, no token or two, a malformed token). Logs go to standard error and to `logs`.

What it serves, against the emulator protocol:

- **Capabilities:** `snapshot_save`, `snapshot_restore`, `snapshot_list`, `snapshot_delete`, `snapshot_live` (not under WHPX, which cannot save a running VM), `set_display`, `input_pointer`, `input_key`, `input_text`, and revision 1.1's `open_url` (the guest agent's `open_url`, over the guest channel on both backends; a device whose guest does not answer gets `failed`). Not served, and so `unsupported`: `input_button` (no model lists a button, so `shake` is not offered either), `input_touch`, `set_rotation`, `set_location_route` and `set_orientation` (they do not apply to a Mac), `clipboard_*` and the other extended controls. The `increased_contrast` flag is not offered: it is a parameter of `set_appearance`, which a Mac does not serve, and `devicelab-guest/1` has no op to set it. `hello` carries no revision number (the protocol keeps revisions off the wire); the capabilities are what is served.
- **Screen:** `rfb`, QEMU's own VNC server on loopback with a password new at every start. The input methods send RFB key and pointer events over the same server.
- **Images:** `macos-26`, `macos-15`, `macos-14`, `macos-13`, all `interactive`: a person (or DeviceLab's automation, over the screen) finishes the macOS installer on the device's screen. **Setup** goes `required`, then `in_progress` at the first `start`, then `done` by itself: the emulator asks the guest agent every few seconds, and when the agent has dialed in (see Guest channel) and answered `health` with the device's token, it takes the `clean` baseline of the running VM and sends the `setup` event. A device that stops before that goes back to `required`. The seam is `SetupFlow` (`cli/src/devicelab_emu/setup.rs`; `QemuSetup` is the real flow) and `Server::finish_setup(device)` remains a hook for any other detector. The OSK key comes from the `MACOS_EMULATOR_OSK` environment variable of the headless process (DeviceLab passes it); without it `start` fails saying the key is needed. Installing the agent needs a person's one command in the installer (`docs/macos-setup.md`); driving it over the screen is not automated, so on a machine with no one at the screen a device stays `in_progress`.
- **Guest channel:** a macOS guest under QEMU has no vsock or virtio-serial driver, so the agent dials out over the guest's own network (vmxnet3) to `10.0.2.100:7070`. QEMU's user-mode network answers for that address (`guestfwd`) and hands the connection to a chardev it serves on a loopback TCP port (`-chardev socket,...,host=127.0.0.1,server=on`); `guest_connect` relays to that port, the same on Windows, Linux and Intel Macs. The agent never speaks first: DeviceLab sends `hello` with the token (bytes written before the guest has dialed wait in QEMU until it does), one connection at a time. The address goes to the guest on the provisioning disk as `guest-dialout` (one line, `10.0.2.100:7070`) next to `guest-token`; the scripts on that disk copy both into `/Library/Application Support/DeviceLab/`. The framing is still `vsock-lines`. On Apple silicon (MAC-E7) the agent listens on vsock as before. One connection to the channel at a time. The guest token DeviceLab gives `create` is kept in `guest-token` (0600) in the device's directory and never sent anywhere.
- **Devices:** DeviceLab chooses the device id. Each device's directory has the core's `device.json` and the protocol layer's `emu.json`. Every device is `stopped` when the process starts. The core's `quarantined` (a failed reset) is reported as `error`, and `deleting` is never shown.

## Plan

| PR | What |
| --- | --- |
| MAC-E1 | The skeleton: the Tauri app, the core crate, the headless command and CI. Orbit is retired. |
| MAC-E2 | The QEMU backend: a q35 machine with an AHCI disk, a vmxnet3 NIC and a VNC display, WHPX/KVM/HVF with a TCG fallback, create/boot/stop/reset/snapshot, resource limits. |
| MAC-E3 | Getting macOS: OpenCore, the recovery download from Apple, the install flow, first-boot provisioning of the guest agent, the OSK key in the keychain. Built: see [docs/macos-setup.md](docs/macos-setup.md). Headless setup finishes when the guest agent reports in; no real macOS install has been run on real hardware yet. |
| MAC-E4 | Headless mode serving `devicelab-emu/1`, passing DeviceLab's conformance vectors. |
| MAC-E5 | The window: the display with scaling and HiDPI, the toolbar, the device manager, the settings. |
| MAC-E6 | Packaging and releases, with the guest agent `.pkg` built in the same release. |
| MAC-E7 | The Virtualization-framework backend for Apple silicon. |

## Contributing

Read [AGENTS.md](AGENTS.md) and [TESTING.md](TESTING.md). The contracts, `devicelab-emu/1` and `devicelab-guest/1`, live in DeviceLab's `docs/api/`. Change them there first.
