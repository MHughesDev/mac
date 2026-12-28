# Tests and checks

CI (`.github/workflows/check.yml`) runs everything below on every PR and on `main`.

## Rust: core, headless command and window

From the repository root (a Cargo workspace: `core`, `cli`, `app/src-tauri`). The window crate embeds the built frontend, so build the frontend first:

```sh
(cd app && bun install --frozen-lockfile && bun run build)
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

On Linux the window crate needs WebKitGTK (`libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev`). Without those packages, check the core and the headless command alone with `cargo test -p macos-emulator-core -p macos-emulator-cli`.

What the tests cover:

- **The state machine** follows DeviceLab's lab FSM, including invalid transitions, quarantine, and the words as they serialize.
- **The device spec** has limits and a stable JSON shape.
- **The store** saves, lists and removes devices atomically, refuses ids that are not UUIDs, and reports corrupt records.
- **The `Emulator` facade** runs the whole lifecycle against a fake backend, handles failures (start goes to `error`, a failed reset to `quarantined`) and keeps nothing after a failed create. 
- **The screen client** (`core/src/rfb.rs`, `core/src/display.rs`): Raw, CopyRect, ZRLE (every tile kind, one zlib stream across rectangles), Tight (fill, copy, palette and gradient on shared zlib streams; JPEG refused) and DesktopSize, the Cursor pseudo-encoding (shape, mask, hot spot, hide), the Extended Clipboard (UTF-8 both ways, Latin-1 when the server does not answer), malformed data as errors, key, pointer and cut-text messages, and a `DisplaySession` against the fake QEMU's VNC server (size, first frame, input reaching QEMU, the guest's clipboard, the guest's cursor and a UTF-8 clipboard round trip, the end of the stream).
- **Editing a device** (`Emulator::update`): stopped only, the image fixed, the disk never smaller.
- **The `vz` backend** (`core/tests/vz_fake`) runs against a fake `vz-helper` (`core/tests/vz_fake/fake_helper.rs`, the same JSON lines as the Swift helper): install, the full lifecycle, frames over the loopback WebSocket, input as key codes, snapshots with and without memory, reset to the baseline, stop escalation and failure messages. The CLI conformance runner (`cli/tests/conformance.rs`) plays the 147 vectors twice, once for the `qemu` profile (RFB screen) and once for the `vz` profile (frames screen, fake helper), and prints every skip with its reason and the played, passed, failed and skipped counts for each profile.
- **The Swift helper** only compiles on macOS: the `vz-helper` CI job builds it on an Apple silicon runner, signs it ad hoc with the virtualization entitlement and checks `--version`. A hosted runner cannot boot a VM, so the helper's VM paths are checked by hand on an Apple-silicon Mac.
- **The QEMU backend, unit by unit:** the machine definition (q35, CPU model per accelerator, AHCI, vmxnet3, USB tablet and keyboard, VGA memory for the display, every drive naming its format, loopback-only listeners, VNC with a password), accelerator choice and the TCG fallback with its reason, finding the QEMU programs and the firmware, snapshot names, and the VNC client (DES known answer).
- **The QEMU backend against a fake QEMU** (`core/tests/qemu_fake/`): the test binary copies itself in as `qemu-system-x86_64` and `qemu-img` and acts as a scripted QMP server, a small VNC server and a qcow2 tool. Through the `Emulator` facade it covers create, start (runtime info, the password set before the VNC port is read, the VNC login), snapshots running and stopped, stop by power button, then `quit`, then kill, a QEMU that fails at start or never opens QMP, QMP over a Unix socket, reset to the `clean` snapshot or to a blank disk, CPUs clamped to the host, a QEMU left by an earlier run, the disk growing but never shrinking, a disk image as a backing file, and QEMU missing. Run it alone with `cargo test -p macos-emulator-core --test qemu_fake`.
- **The setup phase (MAC-E3)**, unit by unit: SMBIOS identity (synthetic, format-valid serials dated before the model's launch, stable per device), the OSK format check and the redacted `Secret`, the OSK store behind a trait with an in-memory mock (the keychain itself is never touched), the board id per macOS version up to 26, the chunklist parser and its RSA signature check, the config.plist edits on OpenCore's own sample, the GPT and FAT32 disk writer, the config drive and the Windows QMP argument building (`plan_qmp_endpoint`, QEMU 7.1 check).
- **Downloads against fakes** (`core/tests/downloads.rs`, helpers in `core/tests/common/`): a fake GitHub (OpenCore and kext zips) and a fake Apple recovery host serve the pinned files; the tests cover sha256 mismatch, resume after an interruption, the Apple session and token exchange, chunklist and signature rejection, and the progress events. The RSA key in the fixtures is a throwaway test key.
- **Setup against the fake QEMU** (`core/tests/qemu_fake/`): required, in_progress and done, with the `clean` snapshot taken at the end; the person completing setup without the agent; reset before setup is done; the OSK required before start; the identity and drives in QEMU's argument list; a failed download keeping no device. Every key in tests is a synthetic 64-character fake; the repository holds no real OSK key and no macOS.
- **Headless setup** (`headless_setup_check` in `cli/tests/conformance.rs`): the real binary on the fake QEMU takes a new device from `required` to `in_progress` at start and to `done` by itself when the fake guest agent answers `health` over the guest channel, with the baseline taken and the stop afterwards keeping it.
- **`macos-emulator`** is run as a built binary (`cli/tests/headless.rs`): `--version`, `--protocols`, and the launch rules that need no QEMU (no token, two tokens, a malformed token, an unreadable token file, a missing backend, an unknown option).
- **`devicelab-emu/1`, unit by unit** (`cli/src/devicelab_emu/`): the framing and the envelope check order, the 4 MiB limit, the log's timestamps and secret scrubbing, the catalog's limits, the key mapping, the guest-channel client and bridge, the device records.
- **`devicelab-emu/1`, conformance** (`cli/tests/conformance.rs`): plays DeviceLab's 174 vectors (protocol revision 1.1) (`cli/conformance/v1/`, pinned to a device_lab commit) against the built binary on the fake QEMU, with the matcher, variable and probe rules of the vectors' README. It first checks the launch and lifetime (ready line first and alone, the token in a file, `--data-dir` over `MACOS_EMULATOR_DATA_DIR`, exit 0 on end of standard input, SIGTERM and `shutdown`, running devices stopped on the way out). The real catalog's images are all `interactive`, so the three vectors that need an `automatic` image run against an in-process server with a stand-in automatic image. Skips (vectors for capabilities this emulator does not declare, the `frames` screen) are counted and printed with their reasons. Run it alone with `cargo test -p macos-emulator-cli --test conformance -- --nocapture`, or one vector with its name after `--`.
- **The vendored vectors** match `cli/conformance/SHA256SUMS` (`cli/scripts/fetch-conformance.sh --verify`, offline). To move to newer vectors: change `cli/conformance/DEVICELAB_SHA`, run `GH_TOKEN=... cli/scripts/fetch-conformance.sh` (device_lab is private, so it needs a token that reads it), run the conformance test, commit.

The `rust` job runs these on ubuntu-latest.

## The QEMU backend against real QEMU

`core/tests/real_qemu.rs` boots the OVMF firmware under real QEMU (no macOS), logs in to the VNC screen with the device's password, waits for a framebuffer the firmware drew at the device's resolution, takes, restores and deletes a snapshot of the running VM, stops it, and resets and deletes the device. It is skipped unless `MACOS_EMULATOR_REAL_QEMU=1`:

```sh
sudo apt-get install qemu-system-x86 qemu-utils ovmf
MACOS_EMULATOR_REAL_QEMU=1 cargo test -p macos-emulator-core --test real_qemu -- --nocapture
```

The `qemu` job runs it on ubuntu-24.04, with KVM when the runner exposes `/dev/kvm` and TCG otherwise; the log names the accelerator. Booting macOS itself needs OpenCore (MAC-E3) and real hardware checks: KVM on Linux, WHPX on Windows, HVF on an Intel Mac. The `rust-check` job runs `cargo check --workspace --all-targets --locked` (and the core's unit tests) on windows-latest and macos-latest, so the window builds on all three platforms.

## The pinned OpenCore assets, for real

`core/tests/real_assets.rs` downloads the pinned OpenCore, Lilu and RestrictEvents releases from GitHub, checks their sha256, builds config.plist and runs the release's own `ocvalidate` on it. Skipped unless `MACOS_EMULATOR_REAL_ASSETS=1`; the `qemu` job runs it.

```sh
MACOS_EMULATOR_REAL_ASSETS=1 cargo test -p macos-emulator-core --test real_assets -- --nocapture
```

Not covered anywhere in CI: Apple's recovery servers, a real macOS install, and the guest agent's install. See `docs/macos-setup.md`, "Not verified here".

## Desktop first boot

Run `bun run test e2e/screen.spec.ts` from `app/` for the display checks. Chromium decodes a generated JPEG, reconnects after invalid image data, and checks the black margins on a wide screen. Confirm on a real host that a static screen stays connected, keyboard and pointer events reach the VM, the margins ignore clicks, and Esc restores windowed scale and releases held keys. Repeat after switching devices. On Apple silicon, also check the recovery message with Screen Recording denied and reconnect after granting access.

Run `cargo test -p macos-emulator-core --lib` for the preparation, rollback, restore catalog and stopped baseline checks. From `app/`, run `bun run test e2e/setup.spec.ts` to exercise the interactive handoff in Chromium. The fake core holds preparation open, then yields the screen for keyboard input and manual confirmation. The Apple silicon case checks that the wizard offers the latest or a local IPSW and hides QEMU-specific settings.

Before shipping, repeat the following checks with the installed desktop app on each supported Mac. Use a fresh data directory and a disposable device. Record the host model, OS and app versions, guest build, backend, time to first usable desktop, and result of each step.

1. On Apple silicon, try a compatible download and a local IPSW separately. Grant the helper Screen Recording access. On an Intel Mac, use the [QEMU setup guide](docs/macos-setup.md).
2. Interrupt a download. Check that retry works without leaving an extra device behind. Verify that preparation finishes before the first boot and that the wizard gives way to the guest screen.
3. Interact with the guest, stop and reopen the device, then finish Setup Assistant. Cancel **Finish setup** once and verify that the VM stays running.
4. Confirm **Stop and save**. Check for a stopped device with a disk-only `clean` snapshot. Restart the app and power on. Create a disposable file, then reset and confirm the desktop returns without that file or the installer.

## Desktop sharing and the DeviceLab guest connection

1. On Apple silicon, stop the desktop VM. In Shared folder, select an ordinary
   test directory containing a disposable text file. Cancel the picker once
   and check that the previous selection stays in place.
2. Boot and open the Shared folder in Finder under My Shared Files. Read the
   file and confirm that a write fails. Stop, select the directory again with
   writes enabled and accept the native confirmation. On the next boot, create
   a file from the guest and verify its contents on the host. The DeviceLab
   provisioning directory must stay read-only throughout.
3. Stop, rename the directory and create another at the old location. Starting
   should report that the grant is stale. Clear the selection, boot and verify
   that the replacement directory is absent. Check that a duplicate and a
   headless VM receive no desktop share. QEMU has no supported macOS shared
   folder driver here and should explain this without opening a picker.
4. With the guest agent provisioned, start a device from DeviceLab. Check that
   setup stays pending on a negative health reply. With a healthy guest, keep
   a DeviceLab connection open while changing the display size and opening a
   URL. Check each reply and the actual guest screen. Disconnect and reconnect
   the client, then stop the device. The old port must no longer accept calls.

## Installers and releases

`.github/workflows/release.yml` runs on every pull request that touches the app, the core, the CLI, the agent, `vz-helper/` or `packaging/`, on a dispatch and on a `v*` tag. Per OS it stages the pinned QEMU (`packaging/qemu/`, checksums in `pins.env`), checks that the staged QEMU runs (version, accelerators, q35, vmxnet3, user networking), builds the headless command and the installer with Tauri's bundler, and then **installs the installer on the runner and starts the installed headless command** (`packaging/smoke_headless.py`: `--protocols` says `devicelab-emu/1` and the version, then `--headless` with no QEMU on `PATH` must print its ready line and exit 0 when standard input closes, which it can only do with the bundled QEMU and firmware). Windows installs silently to `%LOCALAPPDATA%\Programs\macOS Emulator` and uninstalls again; Linux unpacks the `.deb` and the AppImage; macOS copies the app from the dmg to `~/Applications`. On Apple silicon the check uses `--apple-silicon` to compare the installed helper’s `--version` and `probe` replies. When the host reports virtualization support, it runs both authenticated sessions. Otherwise it requires the installed CLI to report unavailable virtualization and exit 1 before emitting a ready line. A real guest still needs a Mac that supports virtualization. The `agent` job builds, checks and smoke-tests the guest agent `.pkg`. The `checksums` job writes `SHA256SUMS` and `packaging/release-assets.sh check` fails unless the release is exactly the documented files and the checksums verify. The update check's tests (`app/src-tauri/src/update.rs`, with a fake HTTP server) and the bundled-QEMU lookup (`core/src/bundled.rs`) are ordinary `cargo test` tests; `app/e2e/update.spec.ts` covers the notice.

On QEMU builds the check removes host QEMU from PATH. It starts the installed command twice with separate empty data directories and fresh tokens. Each session must reject a wrong token, accept two successive authenticated connections to the same process, report the expected product, version, architecture and display transport, and list no devices. The environment-token run must exit cleanly on stdin EOF. The file-token run must exit cleanly on `shutdown` with stdin still open. The Linux QEMU job also exercises this logic with a staged CLI and Python assertions disabled.

To repeat on a supported host, use `python3 packaging/smoke_headless.py /path/to/macos-emulator --version "$(packaging/version.sh)"`. Use the command inside the installed package. With `--no-start`, only the protocol declaration and version are checked. Neither mode creates a guest or proves that macOS boots. Run the regression tests separately with `PYTHONPATH=packaging python3 -O -m unittest discover -s packaging/tests -p test_smoke_headless.py`.

What CI cannot show (needs a real computer): the installers on a clean Windows PC (SmartScreen, the Start menu entry, upgrade over an older version), a Linux desktop (the `.deb` and AppImage launch the window), and a Mac (Gatekeeper, the dmg, running QEMU with HVF). The signed paths need the signing secrets.

## Frontend

```sh
cd app && bun install --frozen-lockfile && bun run typecheck && bun run test:unit && bun run build
```

`bun run test:unit` (Vitest) covers the parts of the window that are plain logic: the host-key to X11-keysym mapping with a Mac keyboard on a PC (Command, Option, Control), the keyboard capture and release chord, how the screen scales (fit, zoom, HiDPI) and where a mouse position lands on the guest, the binary display protocol, the input queue (ordering, pointer-move merging) and the device form's limits.

`bun run test` (Playwright, Chromium) runs the whole UI in a browser against a **fake core** (`app/src/fake/`): outside the Tauri window the page installs `mockIPC`, which answers the same commands as `src-tauri/src/lib.rs` from memory (with the core's limits and rules) and draws a made-up macOS desktop as the guest screen. It covers the display (scaling, capture, typing, Command and Option, the pointer, reconnect, full screen), the toolbar (power, reset, snapshots, screenshot, clipboard both ways, shared folder), the guest's pointer drawn locally, the device manager (list, create, edit, duplicate, delete, the version list and Mac model from the core, the accelerator and the slow warning), the settings and the first-setup wizard. It writes screenshots to `app/e2e-screenshots/`; CI uploads them as the `window-screenshots` artifact. Run it with `bunx playwright install chromium` once; `PLAYWRIGHT_CHROMIUM_PATH` points it at an existing Chromium or Chrome instead. `bun run dev` serves the same fake core: open `http://127.0.0.1:5173/?scenario=first-run` (or `slow`, or `&os=windows`).

To see the window on Linux without the dev server, run `cargo build -p macos-emulator-app --features custom-protocol` and then `target/debug/macos-emulator-app`. Without `custom-protocol`, a debug build loads `http://127.0.0.1:5173` (`bun run dev`). Set `MACOS_EMULATOR_DATA_DIR` to keep it away from your real data directory.

## macOS guest agent

The guest agent in `agent/` has its own Swift tests (framing, `hello` and authentication, unknown and unserved methods, `health`, over a fake host on a Unix socket and loopback TCP; the daemon-to-session-helper relay, `exec`, file transfer, and `open_url`, the clipboard and `set_display_size` with a fake desktop, and `ui_tree` with a fixture source, with a real helper over Unix sockets; golden files for the `ui_tree` mapping from a fake AX snapshot to the unified tree; apps: `install_app` of a `.app`, `.pkg` and `.dmg` into a temporary tree with stand-in `installer` and `hdiutil` scripts, `list_apps`, graceful and forced quits of real processes, and `launch_app` / `terminate_app` through the relay with a stand-in for NSWorkspace). They need a Swift 5.9+ toolchain, not a Mac:

```sh
cd agent && swift build && swift test
```

After an intended change to the `ui_tree` mapping, regenerate its golden files with `UPDATE_GOLDEN=1 swift test --filter UITreeTests` (in `agent/`) and review the diff.

The `agent` job runs them in the `swift:6.0-noble` container. The vsock listener, the console-user check, the LaunchAgent, the AppKit and CoreGraphics calls behind `open_url`, the clipboard and `set_display_size` (`MacDesktop.swift`, not compiled on Linux), the AX reader with the Accessibility permission (`AXReader.swift`, likewise), the `.pkg` (`agent/packaging/build-pkg.sh`) and the app methods against the real system (NSWorkspace launch and quit, `installer`, `hdiutil`) need macOS; check them inside a DeviceLab macOS VM. A manual pass for apps, with the helper connected (a user logged in):

1. `push_file` a small `.app` (zipped and unpacked with `exec ditto -x -k`, or pushed as a `.dmg`), then `install_app` it; it appears in `/Applications` and `bundle_ids` names it.
2. `install_app` a `.pkg` and a `.dmg` holding an app; after the `.dmg`, `hdiutil info` shows no image left attached.
3. `list_apps` lists Safari and Terminal from `/System/Applications`, with versions.
4. `launch_app` TextEdit: it comes to the front, `pid` is returned, and `list_apps` shows it `running`. `terminate_app` it: `true`, and it is gone; again: `false`. With an unsaved document it is forced after 7 s.
5. `launch_app` an unknown bundle id: `failed`. Log out: `launch_app` and `terminate_app` leave the capabilities and calls get `unsupported`, while `install_app` and `list_apps` still work.

A manual pass for `ui_tree`: without the permission, `hello` leaves it out and `health` returns `ok: false` saying why; after switching on `devicelab-guest-session` in System Settings > Privacy & Security > Accessibility, a new `hello` lists it within a few seconds; with TextEdit in front, its window, toolbar and text view appear with bounds that match the VM's screenshot pixels, and a password field (for example in a Safari login page) has no value.
