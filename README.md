# macOS Emulator

Real macOS in a window on Windows, Linux and macOS, and a headless mode that DeviceLab drives.

**Status — experimental.** The desktop app and headless command share a VM core. End-to-end installation, startup and restart still need verification on real hardware. See [hardware checks](TESTING.md#desktop-first-boot) before relying on a build.

## What it is

The macOS Emulator runs **real macOS** as a virtual machine on your own computer, like the Android Emulator runs Android:

- **On Windows, Linux and Intel Macs**, macOS runs as an x86_64 guest under **QEMU with OpenCore**. QEMU accelerates it with WHPX on Windows, KVM on Linux and HVF on Intel Macs. x86_64 guests stop at **macOS 26**, the last release for Intel.
- **On Apple-silicon Macs**, macOS runs on Apple's **Virtualization framework** instead (MAC-E7). That gives real ARM macOS, including releases after 26.
- **You download macOS yourself, from Apple.** QEMU uses a verified, resumable recovery download. Apple silicon uses a compatible restore image (IPSW) from Apple or a local IPSW. This repository ships no macOS.
- **It has its own window.** The window shows the display and a toolbar (power, reset, snapshot, screenshot). It also has a device manager for creating, editing, deleting and snapshotting devices, and settings for CPU, memory, disk, resolution and HiDPI, clipboard, shared folder and network (MAC-E5).
- **It has a headless mode for DeviceLab.** `macos-emulator --headless` runs without a window and serves DeviceLab's host contract, `devicelab-emu/1` (MAC-E4). [DeviceLab](https://github.com/MHughesDev/device_lab) then offers macOS as an operating-system choice, shows the screen in its own UI and gives agents access. DeviceLab never shows the emulator's window.
- **One core serves both.** The window and headless mode are clients of the same Rust core, so no VM logic is written twice.
- **The guest agent comes with it.** DeviceLab uses the in-guest agent (`agent/`) through the guest bridge. The standalone app lets you finish setup without an agent. See [QEMU provisioning](docs/macos-setup.md#the-guest-agent) for installation steps.

The design is DeviceLab's [ADR-0030](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0030-apple-emulators-as-standalone-products.md), and the PRs are listed in its [plan](https://github.com/MHughesDev/device_lab/blob/master/docs/roadmap/apple-emulators-plan.md).

## Licence caveat

Apple's macOS licence allows macOS to run only on Apple-branded hardware. Running macOS under QEMU on a PC breaks that licence, and that is your responsibility.

- This repository ships **no macOS**: no installers, no disk images and no recovery images. You start the download from Apple yourself.
- This repository ships **no OSK key**: Apple's SMC key string is never committed. QEMU asks you for it at first setup and stores it in your operating system's keychain. Apple silicon uses the Virtualization framework and skips this step.
- Third-party licences (OpenCore, its kexts, the references used and the ones deliberately not used) are in [NOTICE](NOTICE).

The code is Apache-2.0 (see [LICENSE](LICENSE)). No affiliation with Apple. macOS is a trademark of Apple Inc.

## Desktop first boot

1. Open **Setup**. On Apple silicon, select **macOS latest** for a compatible download from Apple. To use a local restore image, place the original `UniversalMac_<version>_<build>_Restore.ipsw` in the data directory’s `ipsw` folder before launching the app. The optional `MACOS_EMULATOR_IPSW_DIR` setting overrides that folder. On a compatible Intel Mac, follow the [QEMU setup guide](docs/macos-setup.md).
2. Choose **Create device and install**. Apple silicon restores the image before the first start. QEMU prepares the recovery media. When the guest starts, the wizard closes and the device screen accepts keyboard and pointer input.
3. Complete the guest’s installer or Setup Assistant. On Apple silicon, allow Screen Recording for `vz-helper` when macOS prompts you. You can stop and resume the device from the device manager.
4. Once the desktop appears, save your work. Choose **Finish setup** and confirm **Stop and save**. This shuts down the VM and saves its disk as the `clean` reset point. **Reset** discards later changes. Power on to continue.

The standalone app asks for confirmation because the guest agent is optional. DeviceLab’s headless flow uses its own guest readiness check.

### If the app closes during preparation

Open **Setup** again and retry. A new desktop installation appears in the device manager only after the backend finishes preparing its disks. Retrying can reuse the recovery cache. If the device already appears, use **Power on** to continue its setup.

A hard exit can leave unfinished files under `preparing/<id>` in the data directory. These files may contain private guest data and consume disk space. After closing the emulator and confirming that no installation helper is running, move the interrupted folder to another drive if you need to reclaim disk space. Leave `devices/`, `ipsw/` and `cache/` in place. This process leaves older builds’ existing device records unchanged.

### Duplicating a Mac

Stop the source device before making a copy. The new device keeps the source’s setup progress and gets its own reset point and machine identity. QEMU rebuilds OpenCore for that identity and may need to fetch pinned files if the cache was cleared. An unfinished QEMU installation also receives a separate installer disk and a fresh provisioning credential. A duplicate contains a full copy of the guest disk, including any user accounts, files and credentials already stored inside the guest. Treat it as private.

## Using the display

In a restored desktop window, choose **Scale → Size window to guest** to fit the live display and controls on the current monitor. The app keeps the window in place when it fits and respects the desktop’s usable area and the app’s minimum size.

Move the window by its title bar. Choose **Fit** to resize the picture with the window, or a percentage to inspect the guest at a fixed scale. **Full screen** fits the entire picture without stretching it. The unused area stays black. Move the pointer to the top edge to reveal the exit control or press **Esc** to return to your previous scale. Click inside the guest to capture the keyboard. The default release shortcut is **Ctrl+Alt**.

On Apple silicon the desktop receives JPEG frames from the virtualization helper. If the screen disconnects, check Screen Recording access for `vz-helper` and reconnect. The desktop toolbar shares text only with QEMU. In headless mode either backend can read and write text through the signed-in guest agent.

## Layout

| Path | What it is |
| --- | --- |
| `core/` | `macos-emulator-core`, the Rust core. `core/src/macos/` gets macOS onto a QEMU device: OpenCore, the recovery download, the OSK key, the Mac identity, the install flow and the guest provisioning. It holds the device spec (CPUs, memory, disk, display, image, model) and the lifecycle state machine, which uses DeviceLab's words (`creating`, `stopped`, `starting`, `running`, `stopping`, `resetting`, `quarantined`, `error`, `deleting`). It also has the `Backend` trait with its two backends, `qemu` (`core/src/backend/qemu/`) and `vz` (`core/src/backend/vz/`, which drives the Swift `vz-helper/`), the device store in a per-user data directory, the `Emulator` facade that both clients call, a small VNC client for the device's screen (`core/src/rfb.rs`), and the loopback JPEG frames server the `vz` screen uses (`core/src/frames.rs`). |
| `vz-helper/` | A Swift package (Apple silicon, macOS 14+) that runs one VM with Virtualization.framework: IPSW install, window capture, input, the vsock bridge to the guest agent, save and restore of VM state. The core drives it with JSON lines on stdin and stdout; `vz-helper/README.md` has the protocol. Ported from DeviceLab's parked `apple_vz` helper. |
| `cli/` | `macos-emulator`, the headless command. `--headless` serves [`devicelab-emu/1`](https://github.com/MHughesDev/device_lab/blob/master/docs/api/emulator-protocol.md) (`cli/src/devicelab_emu/`); `--protocols` says so in one JSON line. `cli/conformance/` holds DeviceLab's conformance vectors, pinned to a device_lab commit, and `cli/tests/conformance.rs` plays them. See [Headless mode](#headless-mode). |
| `app/` | The Tauri v2 desktop window (`app/src-tauri`) uses React 19, Vite and TypeScript (`app/src`). It displays QEMU VNC updates or Apple virtualization frames on a canvas and provides the toolbar, device manager, settings and setup wizard. In a plain browser it runs against a fake core (`bun run dev`). |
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

`bun run tauri build` (in `app/`) builds a release binary. The installers are built by the release workflow ([Releases](#releases)). All the checks are in [TESTING.md](TESTING.md).

## Headless mode

`macos-emulator --headless --data-dir DIR [--token-file PATH] [--port N]` is the command DeviceLab runs (it finds it with `macos-emulator --protocols`). The control token is in `DEVICELAB_EMU_TOKEN` or in the file `--token-file` names, never on the command line. The emulator listens on `127.0.0.1` only, writes one ready line (`{"protocol":"devicelab-emu/1","host":"127.0.0.1","port":N}`) to standard output, and ends, stopping its devices, on `shutdown`, end of standard input or SIGTERM (CTRL_BREAK on Windows). Exit status: 0 a normal end, 1 it could not start (port taken, bad data directory, unreadable token file, QEMU or its firmware missing), 2 a usage error (unknown option, no token or two, a malformed token). Logs go to standard error and to `logs`.

What it serves, against the emulator protocol:

- **Capabilities:** `snapshot_save`, `snapshot_restore`, `snapshot_list`, `snapshot_delete`, `snapshot_live` (not under WHPX, which cannot save a running VM), `set_display`, `input_pointer`, `input_key`, `input_text`, `clipboard_get`, `clipboard_set` (explicit guest transfers of up to 1 MiB of UTF-8 text per request, subject to the 4 MiB JSON limit), and revision 1.1's `open_url` (the guest agent's `open_url`, over the guest channel on both backends; a device whose guest does not answer gets `failed`). Not served, and so `unsupported`: `input_button` (no model lists a button, so `shake` is not offered either), `input_touch`, `set_rotation`, `set_location_route` and `set_orientation` (they do not apply to a Mac), and the other extended controls. The `increased_contrast` flag is not offered: it is a parameter of `set_appearance`, which a Mac does not serve, and `devicelab-guest/1` has no op to set it. `hello` carries no revision number (the protocol keeps revisions off the wire); the capabilities are what is served.
- **Screen:** `rfb`, QEMU's own VNC server on loopback with a password new at every start. The input methods send RFB key and pointer events over the same server.
- **Images:** `macos-26`, `macos-15`, `macos-14`, `macos-13`, all `interactive`: a person (or DeviceLab's automation, over the screen) finishes the macOS installer on the device's screen. **Setup** goes `required`, then `in_progress` at the first `start`, then `done` by itself: the emulator asks the guest agent every few seconds, and when the agent has dialed in (see Guest channel) and answered `health` with the device's token, it takes the `clean` baseline of the running VM and sends the `setup` event. A device that stops before that goes back to `required`. The seam is `SetupFlow` (`cli/src/devicelab_emu/setup.rs`; `QemuSetup` is the real flow) and `Server::finish_setup(device)` remains a hook for any other detector. The OSK key comes from the `MACOS_EMULATOR_OSK` environment variable of the headless process (DeviceLab passes it); without it `start` fails saying the key is needed. Installing the agent needs a person's one command in the installer (`docs/macos-setup.md`); driving it over the screen is not automated, so on a machine with no one at the screen a device stays `in_progress`.
- **Guest channel:** a macOS guest under QEMU has no vsock or virtio-serial driver, so the agent dials out over the guest's own network (vmxnet3) to `10.0.2.100:7070`. QEMU's user-mode network answers for that address (`guestfwd`) and hands the connection to a chardev it serves on a loopback TCP port (`-chardev socket,...,host=127.0.0.1,server=on`); `guest_connect` relays to that port, the same on Windows, Linux and Intel Macs. The agent never speaks first: DeviceLab sends `hello` with the token (bytes written before the guest has dialed wait in QEMU until it does), one connection at a time. The address goes to the guest on the provisioning disk as `guest-dialout` (one line, `10.0.2.100:7070`) next to `guest-token`; the scripts on that disk copy both into `/Library/Application Support/DeviceLab/`. The framing is still `vsock-lines`. On Apple silicon (MAC-E7) the agent listens on vsock as before. One connection to the channel at a time. The guest token DeviceLab gives `create` is kept in `guest-token` (0600) in the device's directory and never sent anywhere.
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

The Windows, Linux and Intel Mac installers carry QEMU (`qemu-system-x86_64`, `qemu-img`, their libraries and the UEFI firmware), so nothing else needs installing. The emulator uses it unless `MACOS_EMULATOR_QEMU_DIR` names another (the bundled folder is `qemu` beside the program on Windows, `/usr/lib/macOS Emulator/qemu/bin` on Linux, `Contents/Resources/qemu/bin` in the app on macOS). Apple silicon uses the Virtualization framework and carries no QEMU. The Apple-silicon dmg carries `vz-helper` in `Contents/MacOS`, next to `macos-emulator`, signed with `vz-helper/vz-helper.entitlements` (the virtualization entitlement; ad hoc unless a Developer ID is configured), and needs macOS 14 or later. The first time a Mac VM shows its window, macOS asks to let `vz-helper` record the screen: grant **Screen Recording** to `vz-helper` in System Settings, Privacy and Security (the helper captures the VM's window, and it is a separate program from the app, so it is listed on its own). The Apple silicon installer builds on an arm64 runner. CI verifies the installed binaries, the helper’s entitlement and its host probe, and the command’s behavior with the reported virtualization support. Guest boot still needs a supported Mac.

The exact versions and SHA-256 checksums are in `packaging/qemu/pins.env`; every download is checked against them and the build stops on a mismatch. Linux and macOS build QEMU from the pinned source release (`packaging/qemu/stage-unix.sh`); Windows unpacks the pinned QEMU for Windows installer by Stefan Weil (`packaging/qemu/stage-windows.sh`), which is QEMU 7.1 or newer (the core's QMP uses AF_UNIX there). QEMU is GPL-2.0: each installer includes its licence texts in `qemu/licenses/` and `qemu/SOURCE.txt`, which points to the corresponding source (a pinned URL and checksum, and the recipe).

### Checking a download

Pull request installers are for testing. They do not carry the publisher's Windows or macOS signing identity.
For a public installation, use the matching release asset and verify its checksum against the release's
`SHA256SUMS`. Stop if the checksum differs or your system rejects the publisher. Report the version and
the exact warning with any personal paths removed. Keep SmartScreen and Gatekeeper enabled.

- On Windows, check the installer publisher before running it. The installer includes the headless command.
  The packaging test checks its DLL imports because a development PC can hide a missing Visual C++ runtime.
- On a Mac, choose the DMG matching your processor. Drag the app into Applications. The separate guest
  agent package belongs inside a macOS guest. When the agent and app share a version, the file is
  `devicelab-guest-agent-<version>-macos-universal.pkg`. If they differ, use the agent version in the release table.
- On Linux, use `sudo apt install ./macOS-Emulator-<version>-linux-x64.deb` or make the AppImage executable
  and run it.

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
| MAC-E3 | Getting macOS: OpenCore, the recovery download from Apple, the install flow, first-boot provisioning of the guest agent, the OSK key in the keychain. Built: see [docs/macos-setup.md](docs/macos-setup.md). Headless setup finishes when the guest agent reports in; no real macOS install has been run on real hardware yet. |
| MAC-E4 | Headless mode serving `devicelab-emu/1`, passing DeviceLab's conformance vectors. |
| MAC-E5 | The window: the display with scaling and HiDPI, the toolbar, the device manager, the settings. |
| MAC-E6 | Packaging and releases: installers with QEMU bundled, the guest agent `.pkg` in the same release, SHA256SUMS, an update notice. See [Releases](#releases). |
| MAC-E7 | The Virtualization-framework backend for Apple silicon. |

## Contributing

Read [AGENTS.md](AGENTS.md) and [TESTING.md](TESTING.md). The contracts, `devicelab-emu/1` and `devicelab-guest/1`, live in DeviceLab's `docs/api/`. Change them there first.
