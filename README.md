# macOS Emulator

Real macOS in a window on Windows, Linux and macOS, and a headless mode that DeviceLab drives.

**Status: getting macOS (MAC-E3).** The core runs a VM under QEMU (MAC-E2) and now gets macOS onto it: a pinned OpenCore with a per-device Mac identity, the macOS recovery download from Apple (verified, resumable), the install flow with its setup state (`required`, `in_progress`, `done`) and `clean` baseline, the OSK key in your OS keychain, and the guest agent provisioned at first boot. Steps for a person: [docs/macos-setup.md](docs/macos-setup.md). Real installs have not yet been run on real hardware. The window is still a placeholder (MAC-E5). See [the plan](#plan).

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
| `core/` | `macos-emulator-core`, the Rust core. `core/src/macos/` gets macOS onto a device: OpenCore, the recovery download, the OSK key, the Mac identity, the install flow and the guest provisioning. It holds the device spec (CPUs, memory, disk, display, image, model) and the lifecycle state machine, which uses DeviceLab's words (`creating`, `stopped`, `starting`, `running`, `stopping`, `resetting`, `quarantined`, `error`, `deleting`). It also has the `Backend` trait with its two backends, `qemu` (`core/src/backend/qemu/`) and `vz` (a stub until MAC-E7), the device store in a per-user data directory, the `Emulator` facade that both clients call, and a small VNC client for the device's screen (`core/src/rfb.rs`). |
| `cli/` | `macos-emulator`, the headless command. `--headless` prints the version. It will serve `devicelab-emu/1`: `cli/src/devicelab_emu.rs` is the stub, and DeviceLab is specifying the protocol now (DL-E1). |
| `app/` | The desktop window: a Tauri v2 shell (`app/src-tauri`) with a React 19 + Vite + TypeScript frontend (`app/src`). For now it has placeholders for the display, the toolbar and the device manager, wired to the core. |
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

## Plan

| PR | What |
| --- | --- |
| MAC-E1 | The skeleton: the Tauri app, the core crate, the headless command and CI. Orbit is retired. |
| MAC-E2 | The QEMU backend: a q35 machine with an AHCI disk, a vmxnet3 NIC and a VNC display, WHPX/KVM/HVF with a TCG fallback, create/boot/stop/reset/snapshot, resource limits. |
| MAC-E3 | Getting macOS: OpenCore, the recovery download from Apple, the install flow, first-boot provisioning of the guest agent, the OSK key in the keychain. Done: see [docs/macos-setup.md](docs/macos-setup.md). |
| MAC-E4 | Headless mode serving `devicelab-emu/1`, passing DeviceLab's conformance vectors. |
| MAC-E5 | The window: the display with scaling and HiDPI, the toolbar, the device manager, the settings. |
| MAC-E6 | Packaging and releases, with the guest agent `.pkg` built in the same release. |
| MAC-E7 | The Virtualization-framework backend for Apple silicon. |

## Contributing

Read [AGENTS.md](AGENTS.md) and [TESTING.md](TESTING.md). The contracts, `devicelab-emu/1` and `devicelab-guest/1`, live in DeviceLab's `docs/api/`. Change them there first.
