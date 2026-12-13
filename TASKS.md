# Orbit Desktop working queue

Start with [M1 · Everyday desktop](https://github.com/MHughesDev/mac/milestone/1). The session lead owns integration and can take lane 1. Use up to six contributors total when available. One active issue, branch and isolated worktree per contributor. Check issue comments and open PRs for ownership before starting. If working alone, follow the merge order below.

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

## Merge order and coordination

Start lanes 1, 2, 5 and 6 against the baseline. Lanes 3 and 4 can start with isolated fixtures. Land the extension points, storage, visual tokens, tools, windows and final regression coverage in that order. The lead coordinates changes to orbit/app.js, orbit/index.html and shared CSS. Integrate each extracted module in the PR that activates it. Provide the mobile team a merged SHA and migration notes.

Do not postpone tests to lane 6. Each feature ships its own regression test. A lane that needs another repo should link the blocking issue, keep independent tests moving and avoid temporary forks of shared code. Report the issue number, touched paths, tests, PR, merge SHA and any blocker at handoff.

## Next milestones

- [M2 · Shared foundations](https://github.com/MHughesDev/mac/milestone/2) starts with [Publish the shared client contract and backup format](https://github.com/MHughesDev/mac/issues/8).
- [M3 · Local integration](https://github.com/MHughesDev/mac/milestone/3) starts with [Prototype an opt-in local control adapter](https://github.com/MHughesDev/mac/issues/9).
- [M4 · Application research](https://github.com/MHughesDev/mac/milestone/4) starts with [Prove an owned Mac binary can run unchanged](https://github.com/MHughesDev/mac/issues/10).

## Cross-project gates

- M1 #2 ships the optional mount, open, home and switch hooks against fixtures without waiting for Mobile. Verify an overlay build followed by a clean plain build in the same output directory. Mobile can immediately adopt that SHA in a pin-only PR.
- M1 #3 owns the IndexedDB migration specified by MAC-03. Test failures before and after transaction commit with the original localStorage record intact.
- M2 #8 publishes a tested candidate SHA before requiring adoption. Mobile #8 verifies that candidate, then Mac can close the cross-client gate. Do not block the upstream change on its own downstream pin.
- M3 #9 provides the protocol fixture before Mobile #9 integrates. Both clients must report unsupported actions explicitly.
