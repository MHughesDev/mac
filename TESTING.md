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
- **The `Emulator` facade** runs the whole lifecycle against a fake backend, handles failures (start goes to `error`, a failed reset to `quarantined`) and keeps nothing after a failed create. The stub backends change nothing.
- **The backend stubs** answer `not implemented`, and exactly one backend is available on each host.
- **`macos-emulator`** is run as a built binary: `--version`, and `--headless` printing the version and exiting with status 3 because `devicelab-emu/1` is not implemented yet.

The `rust` job runs these on ubuntu-latest. The `rust-check` job runs `cargo check --workspace --all-targets --locked` on windows-latest and macos-latest, so the window builds on all three platforms.

## Frontend

```sh
cd app && bun install --frozen-lockfile && bun run typecheck && bun run build
```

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
