# macOS Emulator: agent context

This repository is the **macOS Emulator** (DeviceLab [ADR-0030](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0030-apple-emulators-as-standalone-products.md)). It is a standalone desktop app that runs real macOS: QEMU with OpenCore on Windows, Linux and Intel Macs, and Apple's Virtualization framework on Apple silicon. It also has a headless mode that DeviceLab drives. The PR plan is DeviceLab's [`docs/roadmap/apple-emulators-plan.md`](https://github.com/MHughesDev/device_lab/blob/master/docs/roadmap/apple-emulators-plan.md) (MAC-E1 to MAC-E7). Pick work from it.

## Layout

- `core/` (`macos-emulator-core`): everything about devices, including the spec, the lifecycle, the backends (`qemu`, `vz`), the store and the `Emulator` facade.
- `vz-helper/`: the Swift package the `vz` backend drives (Virtualization.framework). It holds no emulator logic: only what needs Apple frameworks. Protocol in its README.
- `cli/` (`macos-emulator`): the headless command. `src/devicelab_emu/` serves `devicelab-emu/1` (MAC-E4); `conformance/` is DeviceLab's vectors for it, pinned in `conformance/DEVICELAB_SHA` and refreshed with `cli/scripts/fetch-conformance.sh`.
- `app/`: the window. It is a Tauri v2 shell in `app/src-tauri` with a React 19 + Vite + TypeScript frontend in `app/src`.
- `agent/`: the in-guest agent (Swift, `devicelab-guest/1`). It has its own README and CI job.

## Rules

- **One core.** The window and headless mode are thin clients of `macos-emulator-core`. VM logic never goes in `app/` or `cli/`.
- **Lifecycle words are DeviceLab's.** The states and events in `core/src/state.rs` mirror DeviceLab's `apps/api/app/lab/fsm.py`. Change them only together with DeviceLab.
- **Contracts live in DeviceLab** (`docs/api/emulator-protocol.md`, `docs/api/guest-protocol.md`). Change the spec there first, then pin the conformance vectors here.
- **DeviceLab owns resource allocation in headless mode.** The emulator applies what it is asked for and reports what it actually got.
- **No macOS and no OSK key in the repository**, not even in tests or fixtures. The user downloads macOS from Apple. The OSK key is asked for once and kept in the OS keychain.
- **Loopback only.** Nothing the emulator starts listens on anything but 127.0.0.1 (or a Unix socket): QEMU's VNC (always with a password) and QMP. The rules for QEMU's command line are at the top of `core/src/backend/qemu/machine.rs`; its tests check them.
- **Every writable QEMU drive is qcow2**, or `savevm` stops working.
- **Cross-platform.** The core, the CLI and the app must build on Windows, Linux and macOS. Put platform code behind `cfg`. The `vz` backend is Apple-silicon only.
- If ADR-0030 or the plan does not settle a design choice, say so in the PR ("DRIFT:") and do not decide it silently.

## Workflow

Work on a feature branch and open a PR. PRs merge on green CI: run the checks in [TESTING.md](TESTING.md) first. Never push to `main` and never force-push.
