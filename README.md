# Orbit Desktop

A personal browser workspace with notes, a checklist, a stopwatch and customizable desktop profiles inspired by macOS 15 and 26.

![Desktop workspace](preview.png)

## Engineering handoff

**[Start your session here](START_HERE.md)** for the lead assignment, merge order and six ready-to-use prompts.

Start with [agent instructions](AGENTS.md) and the [six workstreams](TASKS.md). The [roadmap](ROADMAP.md) links the milestones and acceptance criteria.

[Product vision](VISION.md) · [Architecture](ARCHITECTURE.md) · [Decisions](DECISIONS.md) · [Design](DESIGN.md) · [Integration](INTEGRATION.md) · [Compatibility](COMPATIBILITY.md) · [Testing](TESTING.md)

## Run locally

Use Python 3.10+ from the checkout root.

```sh
python orbit/build.py
python -m http.server 8080 --directory dist --bind 127.0.0.1
```

Open http://127.0.0.1:8080. Use **+** to create another workspace. **Versions** checks a manually entered minimum version only. This browser interface does not run native Mac apps. Each workspace stores unencrypted local data in this browser. Use a single tab, avoid sensitive notes and save a copy before clearing site data.

## Saving and recovery

Keep the same browser and origin (including port). Orbit copies the previous localStorage state to a family-specific IndexedDB database and verifies it before use. It preserves the original. Older builds can read only that older snapshot. Save important edits separately before downgrading.

If storage fails, download the recovery JSON before clearing anything. It contains unencrypted user data for manual recovery. Retry a failed save after freeing space. If another tab has newer edits, keep the recovery copy and reload to see the committed version. Close old tabs before upgrading. This release does not import recovery JSON automatically.

## Development

The shared UI and build tools live in `orbit/`. The [mobile client](https://github.com/MHughesDev/ios) pins a commit of this repository. Its native launcher uses the host module to locate the active Xcode installation on a real Mac. Each client supplies its own profiles. Preserve old profile IDs when adding styles.

Run `node --test test.js`, `python -m unittest`, then build as above and run `python smoke.py` and `python storage_smoke.py` and `python tools_smoke.py` with Playwright and Chromium installed. Set UPDATE_PREVIEW=1 to refresh the screenshot. CI packages only dist. After merge, enable GitHub Pages with GitHub Actions as source and manually run **Verify and package** on main to deploy. PRs never deploy.

Apache-2.0. No affiliation with Apple.

### Personal tools

- **Notes** keeps a title and plain text for each note. Search by title or body, choose a match and use **Save a copy** to download UTF-8 text. Delete is available when you have more than one note.
- **Tasks** saves unfinished additions and edits locally, even when you switch tools. Use **Save** to commit an edit or **Cancel** to return to the previous text.
- Undo restores the most recent deleted note and cleared task group in each workspace until you refresh or close the page. A new deletion replaces the previous undo for that tool. Export anything important before deleting it.
- **Timer** continues counting between visits until you pause or reset it.

### Arrange your desktop

Open Notes and Tasks from the dock to use them side by side. Drag a title bar to move a window or its lower corner to resize it. Keyboard users can focus **Move** and use the arrow keys to reposition the window or Shift plus an arrow key to resize it. Use **Maximize** and **Restore** to change the view without losing the previous size. Minimize keeps the tool open. Choose it in the dock to bring it back.

Each workspace remembers the open windows, stacking order and normal bounds in this browser. Narrow desktops show the front tool, then return to the previous arrangement when widened. Escape closes the foremost window after transient dialogs are dismissed. The mobile overlay keeps its single foreground tool.

### Move a workspace

In **Settings**, choose **Export workspace** to save the current workspace as a plaintext JSON file. Keep the file private. On a second browser running the same Orbit family, choose **Settings → Import workspace** and select the file. Orbit opens a new copy and preserves the original. Duplicate names get a number.

The copy includes notes, tasks, drafts, wallpaper and icon preferences. Running timers arrive paused. Window arrangements, undo history and host permissions stay behind. The separate recovery download from a storage warning is for manual recovery. See [workspace backup v2](BACKUPS.md) for compatibility and rollback.
