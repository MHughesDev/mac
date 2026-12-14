# Orbit Desktop · original M1 workstreams

These six assignments are complete. Use them to locate owners and regression evidence. See the [handoff](START_HERE.md) for current work.

## Lane 1 · [Extract the shared workspace extension points](https://github.com/MHughesDev/mac/issues/2)

**Own** orbit/build.py and shared HTML entry.

Define an optional client.js and client.css overlay loaded after the shared shell. Copy only those named inputs if present. Provide a fixture client with a different home layout.

**Prove** Build both the unmodified mobile catalog and desktop catalog. Show an overlay renders once and an absent overlay leaves the old UI intact.

## Lane 2 · [Protect saved workspaces and recover failed writes](https://github.com/MHughesDev/mac/issues/3)

**Own** New orbit/storage.js and storage tests.

Add stable workspace IDs and schema version 2. Import version 1 into a separate key, validate before committing and retain the original. Detect concurrent edits.

**Prove** Reload legacy notes, tasks, settings and timers. Simulate corrupt JSON, quota exhaustion and a stale tab without overwriting either copy.

## Lane 3 · [Manage desktop windows and focus](https://github.com/MHughesDev/mac/issues/4)

**Own** New orbit/windows.js and desktop window tests.

Track per-workspace bounds, focus order and minimized state. Add keyboard accessible move, maximize, restore and close actions.

**Prove** Use Notes beside Tasks, switch workspaces, restore both windows and recover off-screen bounds after a resize.

## Lane 4 · [Make notes and tasks useful across restarts](https://github.com/MHughesDev/mac/issues/5)

**Own** New orbit/tools.js and tool tests.

Add titled notes, search, plain text export, task editing and undo for destructive actions. Keep content local and render as text.

**Prove** Recover an unsaved draft after switching tools, undo clear-completed and verify Unicode and markup round-trip as text.

## Lane 5 · [Establish the shared visual system](https://github.com/MHughesDev/mac/issues/6)

**Own** New orbit/tokens.css and desktop styles.

Implement semantic color, spacing, elevation, reduced motion and high contrast tokens. Supply opaque surfaces without backdrop filtering.

**Prove** Capture light, dark and high contrast desktop views at 1280×720 and 200% zoom. All dock actions remain reachable.

## Lane 6 · [Build the release regression harness](https://github.com/MHughesDev/mac/issues/7)

**Own** New tests/browser and CI browser job.

Add deterministic clock fixtures, screen-size coverage, keyboard navigation checks and a static output allowlist. Retain the existing smoke test.

**Prove** Run the checks on a fresh clone. Demonstrate the harness catches a missing control and a stray private file in dist using temporary fixtures.

## Related milestones

See [the delivery roadmap](ROADMAP.md) for acceptance criteria and [current status](VISION.md) for evidence.

## Cross-project gates

- M1 #2 ships the optional mount, open, home and switch hooks against fixtures without waiting for Mobile. Verify an overlay build followed by a clean plain build in the same output directory. Mobile can immediately adopt that SHA in a pin-only PR.
- M1 #3 owns the IndexedDB migration specified by MAC-03. Test failures before and after transaction commit with the original localStorage record intact.
- M2 #8 requires downstream verification. [Mobile PR #27](https://github.com/MHughesDev/ios/pull/27) pins Mac 38eb6a3. Confirm the exact gitlink, backup round trip and mobile checks from a recursive checkout. Monitor [issue #8](https://github.com/MHughesDev/mac/issues/8) for the result.
- M3 #9 had [built-in Tasks evidence](https://github.com/MHughesDev/mac/issues/9#issuecomment-7682637728) for a local control prototype. The agent control path now lives in DeviceLab, per [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md), and the prototype was removed on 2026-12-14.
