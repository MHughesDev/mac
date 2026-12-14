# Orbit Desktop test and release gates

## Fresh checkout

Run from the repository root with Node 22, Python 3.12 and Chromium. Use an isolated Python environment. On systems without a browser installation use the Playwright-managed Chromium.

```sh
python -m pip install playwright==1.55.0
python -m playwright install chromium
node --test test.js
python -m unittest
python orbit/build.py
python smoke.py
python storage_smoke.py
python tools_smoke.py
python windows_smoke.py
cp LICENSE dist/LICENSE
if test -f NOTICE; then cp NOTICE dist/NOTICE; fi
python tests/browser/release.py
```

The smoke harness serves dist on ephemeral loopback. Keep the default screenshot unchanged unless intentionally refreshing it with UPDATE_PREVIEW=1. Review the rendered page. Record dependency, platform and skipped checks in every PR.

## Acceptance matrix

| Scenario | Required observation |
| --- | --- |
| Existing smoke | Create every profile, reject a different major, compare a patch, change settings, reload the original note and completed task. |
| Workspace durability | Legacy fixture, empty state, Unicode, long title, invalid storage and denied writes preserve recovery options. Never overwrite a different workspace. |
| Accessibility | Tab through primary actions, operate with Enter and Escape, restore focus and verify visible text at 200% zoom and reduced motion. |
| Layout | 1280×720, 1440×900 and 360px fallback. Move windows and resize with a draft open. |

The browser job runs these checks on Linux. Add applicable matrix cases with every feature. A reduced viewport models zoom but cannot establish real zoom or screen reader behavior. Before claiming everyday readiness test an offline reload after installation, failed storage and recovery of a real draft. For performance, record median of five cold starts on a reference 8 GB machine, targeting a usable local UI in two seconds. Measure input-to-paint p95 under 100 ms for 100 built-in tool actions. Record the host and any misses. Exclude native boot time and report it separately.

For a shared change run the mobile fixture with the candidate Mac checkout in a temporary worktree. Verify the unmodified pinned client independently. Never move the production pin from the Mac PR.

## Delivery

Submit a scoped PR with issue, checks, supplied evidence, migration impact and rollback. Wait for the browser job to pass on the exact head. The deployment job is intentionally skipped for PRs. Merge after review and check main. A release uses the verified static artifact. Only deploy when requested via manual dispatch on main with Pages configured. Smoke the published URL and revert via PR to the last verified build on regression. No automatic production updates, telemetry or private uploads.

Run `python verify_handoff.py` to check local links, required handoff documents and the six lanes. Pass another checkout path to validate the mobile docs.

The personal tools smoke test exercises literal markup, Unicode search and UTF-8 downloads, draft recovery across tool switches and reloads, edits, scoped undo and a narrow panel. To roll back the tools UI, revert the tools change without clearing IndexedDB. The earlier single-note editor displays only the active note. Reinstall the newer build to reach the other notes and task drafts.

Run `python windows_smoke.py` after packaging for desktop window arrangement, text selection, launcher focus, narrow viewport recovery, reload and workspace isolation. The mobile overlay fixture also covers Escape and Close with keyboard focus restoration.

## Independent release checks

- For browser zoom, use a temporary profile at 1280 × 720. Select 200% under Chromium’s Appearance settings. At device scale 1 the page should now see a 640 × 360 CSS viewport and device pixel ratio 2. Try all five dock actions in light, dark and forced-color modes and use Escape after each. [Recorded results](https://github.com/MHughesDev/mac/issues/6#issuecomment-7682637228) cover Chromium on Linux.
- For [recovery and downgrade](https://github.com/MHughesDev/mac/issues/3#issuecomment-7682636963), serve the legacy build from 16c1562 and the new build on distinct paths under one disposable origin. Restart the browser with the same temporary profile between builds. Verify the old build sees its original note, and the new build still has the recovered draft and both open tools.

## macOS guest agent

The guest agent in `agent/` has its own Swift tests (framing, `hello` and authentication, unknown and unserved methods, `health`, over a fake host on a Unix socket and loopback TCP; the daemon-to-session-helper relay, `exec`, file transfer, and `open_url`, the clipboard and `set_display_size` with a fake desktop, and `ui_tree` with a fixture source, with a real helper over Unix sockets; golden files for the `ui_tree` mapping from a fake AX snapshot to the unified tree; apps: `install_app` of a `.app`, `.pkg` and `.dmg` into a temporary tree with stand-in `installer` and `hdiutil` scripts, `list_apps`, graceful and forced quits of real processes, and `launch_app` / `terminate_app` through the relay with a stand-in for NSWorkspace). They need a Swift 5.9+ toolchain, not a Mac:

```sh
cd agent && swift build && swift test
```

The release package checker, `agent/packaging/verify-pkg.py`, has its own tests on fixture archives built the way `pkgbuild` and `productbuild` lay them out (standard library Python, no Mac), which the `agent` job also runs:

```sh
python3 -m unittest discover -s agent/packaging/tests
```

The **Agent release** workflow (`.github/workflows/agent-release.yml`) builds the real `.pkg` on macOS 15 for every pull request that touches `agent/`, checks it with `verify-pkg.py`, and runs the packaged daemon's `--version` and a `hello` over loopback TCP; on an `agent-v<version>` tag it also publishes the release.

After an intended change to the `ui_tree` mapping, regenerate its golden files with `UPDATE_GOLDEN=1 swift test --filter UITreeTests` (in `agent/`) and review the diff.

The `agent` job runs them in the `swift:6.0-noble` container. The vsock listener, the console-user check, the LaunchAgent, the AppKit and CoreGraphics calls behind `open_url`, the clipboard and `set_display_size` (`MacDesktop.swift`, not compiled on Linux), the AX reader with the Accessibility permission (`AXReader.swift`, likewise), installing the `.pkg` (`agent/packaging/build-pkg.sh`) and the app methods against the real system (NSWorkspace launch and quit, `installer`, `hdiutil`) need macOS; check them inside a DeviceLab macOS VM. A manual pass for apps, with the helper connected (a user logged in):

1. `push_file` a small `.app` (zipped and unpacked with `exec ditto -x -k`, or pushed as a `.dmg`), then `install_app` it; it appears in `/Applications` and `bundle_ids` names it.
2. `install_app` a `.pkg` and a `.dmg` holding an app; after the `.dmg`, `hdiutil info` shows no image left attached.
3. `list_apps` lists Safari and Terminal from `/System/Applications`, with versions.
4. `launch_app` TextEdit: it comes to the front, `pid` is returned, and `list_apps` shows it `running`. `terminate_app` it: `true`, and it is gone; again: `false`. With an unsaved document it is forced after 7 s.
5. `launch_app` an unknown bundle id: `failed`. Log out: `launch_app` and `terminate_app` leave the capabilities and calls get `unsupported`, while `install_app` and `list_apps` still work.

A manual pass for `ui_tree`: without the permission, `hello` leaves it out and `health` returns `ok: false` saying why; after switching on `devicelab-guest-session` in System Settings > Privacy & Security > Accessibility, a new `hello` lists it within a few seconds; with TextEdit in front, its window, toolbar and text view appear with bounds that match the VM's screenshot pixels, and a password field (for example in a Safari login page) has no value.
