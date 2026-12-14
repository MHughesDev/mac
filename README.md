# Orbit Desktop

Use Notes beside Tasks, keep a timer running and reopen your last desktop in a browser. Each workspace remembers its own documents, appearance and window arrangement. Choose a style inspired by macOS 15 or 26.

**Orbit runs its own built-in tools.** The browser workspace cannot install or launch Mac applications. See [tested capabilities](VISION.md#what-someone-can-do-today). Real macOS software runs in DeviceLab macOS VMs (`apple_vz`), per [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md). The earlier binary-compatibility research was archived at commit [`46c700d`](https://github.com/MHughesDev/mac/tree/46c700d20cf2e4de3f994ac55c164086a18c03d7/research); see [Compatibility](COMPATIBILITY.md#archived-binary-compatibility-research).

![Desktop workspace](preview.png)

## Run locally

Use Python 3.10+ from the checkout root.

```sh
python orbit/build.py
python -m http.server 8080 --directory dist --bind 127.0.0.1
```

Open http://127.0.0.1:8080. Use **+** to create another workspace. **Versions** compares version numbers. Change the temporary target to compare across generations without changing the workspace style. Each workspace stores unencrypted local data in this browser. Use a single tab, avoid sensitive notes and save a copy before clearing site data.

## Saving and recovery

Keep the same browser and origin (including port). Orbit copies the previous localStorage state to a family-specific IndexedDB database and verifies it before use. It preserves the original. Older builds can read only that older snapshot. Save important edits separately before downgrading.

If storage fails, download the recovery JSON before clearing anything. It contains unencrypted user data for manual recovery. Retry a failed save after freeing space. If another tab has newer edits, keep the recovery copy and reload to see the committed version. Close old tabs before upgrading. This release does not import recovery JSON automatically.

## Personal tools

- **Notes** keeps a title and plain text for each note. Search by title or body, choose a match and use **Save a copy** to download UTF-8 text. Delete is available when you have more than one note.
- **Tasks** saves unfinished additions and edits locally, even when you switch tools. Use **Save** to commit an edit or **Cancel** to return to the previous text.
- Undo restores the most recent deleted note and cleared task group in each workspace until you refresh or close the page. A new deletion replaces the previous undo for that tool. Export anything important before deleting it.
- **Timer** continues counting between visits until you pause or reset it.

## Arrange your desktop

Open Notes and Tasks from the dock to use them side by side. Drag a title bar to move a window or its lower corner to resize it. Keyboard users can focus **Move** and use the arrow keys to reposition the window or Shift plus an arrow key to resize it. Use **Maximize** and **Restore** to change the view without losing the previous size. Minimize keeps the tool open. Choose it in the dock to bring it back.

Each workspace remembers the open windows, stacking order and normal bounds in this browser. Narrow desktops show the front tool, then return to the previous arrangement when widened. Escape closes the foremost window after transient dialogs are dismissed. The mobile overlay keeps its single foreground tool.

## Move a workspace

In **Settings**, choose **Export workspace** to save the current workspace as a plaintext JSON file. Keep the file private. On a second browser running the same Orbit family, choose **Settings → Import workspace** and select the file. Orbit opens a new copy and preserves the original. Duplicate names get a number.

The copy includes notes, tasks, drafts, wallpaper and icon preferences. Running timers arrive paused. Window arrangements, undo history and host permissions stay behind. The separate recovery download from a storage warning is for manual recovery. See [workspace backup v2](BACKUPS.md) for compatibility and rollback.

## macOS guest agent

`agent/` (see `agent/README.md`) holds the **DeviceLab macOS guest agent**, the in-guest code this repository owns under [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md). It is a Swift launchd daemon (`dev.devicelab.guest-agent`, root) that runs inside a DeviceLab macOS VM, listens on vsock port 7070 and speaks DeviceLab's guest protocol, [`devicelab-guest/1`](https://github.com/MHughesDev/device_lab/blob/master/docs/api/guest-protocol.md). It installs to `/usr/local/libexec/devicelab/devicelab-guest-agent` from a `.pkg` and authenticates the host with the per-device token DeviceLab provisions at `/Library/Application Support/DeviceLab/guest-token` (mode 0600). It serves `hello`, `health`, `exec`, `push_file`, `pull_file`, `open_url`, `clipboard_get`, `clipboard_set`, `set_display_size` and `ui_tree`; `exec` runs as the logged-in user, and the URL, clipboard, display and accessibility-tree methods run in that user's GUI session, through a per-user LaunchAgent helper (`dev.devicelab.guest-session`) that connects to the daemon over a local Unix socket. `ui_tree` needs the Accessibility permission granted to that helper, which takes a click in the VM or an MDM profile. Build and test with `swift build` and `swift test` in `agent/` (Linux works too); release packages (`devicelab-macos-guest-agent-<version>.pkg`, version in `agent/VERSION`) are built with `agent/packaging/build-pkg.sh` and published by the **Agent release** workflow on an `agent-v<version>` tag, and DeviceLab pins them by URL and sha256 (see "Releases" in `agent/README.md`). It is separate from Orbit and shares no code with it.

## Contributing

Start with the [engineering handoff](START_HERE.md), [architecture decisions](DECISIONS.md) and [test commands](TESTING.md). The [roadmap](ROADMAP.md) defines the evidence required for each milestone. See the [browser API](CONTRACT_V1.md) and [compatibility policy](COMPATIBILITY.md) before proposing integrations. Host discovery and agent control belong to DeviceLab, per [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md).

The shared shell and build scripts live in `orbit/`. The [mobile client](https://github.com/MHughesDev/ios) pins this repository by commit. Each client supplies its own profiles. Native Simulator support requires a compatible Mac and Xcode. No native helper ships in the static site.

Apache-2.0. No affiliation with Apple.
