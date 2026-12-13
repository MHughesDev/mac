# Orbit Desktop delivery roadmap

Milestones are ordered by evidence, with no promised dates. Read [current evidence](VISION.md) alongside the exit criteria below. Check [open issues](https://github.com/MHughesDev/mac/issues) for remaining work.

## [M1 · Everyday desktop](https://github.com/MHughesDev/mac/milestone/1)

**Exit demonstration.** Resume a workspace after a restart, use two tools together and recover from a failed save.

- [Extract the shared workspace extension points](https://github.com/MHughesDev/mac/issues/2) — Build both the unmodified mobile catalog and desktop catalog. Show an overlay renders once and an absent overlay leaves the old UI intact.
- [Protect saved workspaces and recover failed writes](https://github.com/MHughesDev/mac/issues/3) — Reload legacy notes, tasks, settings and timers. Simulate corrupt JSON, quota exhaustion and a stale tab without overwriting either copy.
- [Manage desktop windows and focus](https://github.com/MHughesDev/mac/issues/4) — Use Notes beside Tasks, switch workspaces, restore both windows and recover off-screen bounds after a resize.
- [Make notes and tasks useful across restarts](https://github.com/MHughesDev/mac/issues/5) — Recover an unsaved draft after switching tools, undo clear-completed and verify Unicode and markup round-trip as text.
- [Establish the shared visual system](https://github.com/MHughesDev/mac/issues/6) — Capture light, dark and high contrast desktop views at 1280×720 and 200% zoom. All dock actions remain reachable.
- [Build the release regression harness](https://github.com/MHughesDev/mac/issues/7) — Run the checks on a fresh clone. Demonstrate the harness catches a missing control and a stray private file in dist using temporary fixtures.

## [M2 · Shared foundations](https://github.com/MHughesDev/mac/milestone/2)

**Exit demonstration.** Ship a versioned client contract, portable backups and accessible controls on both clients.

- [Publish the shared client contract and backup format](https://github.com/MHughesDev/mac/issues/8) — Round-trip a desktop workspace and a mobile fixture without cross-writing. Reject unknown major versions without data loss.

## [M3 · Local integration](https://github.com/MHughesDev/mac/milestone/3)

**Exit demonstration.** Prove consent, isolation and human takeover with two independent sessions.

- [Prototype an opt-in local control adapter](https://github.com/MHughesDev/mac/issues/9) — Prove pause, expiry, revocation and takeover reject queued input across two independent sessions.

## [M4 · Application research](https://github.com/MHughesDev/mac/milestone/4)

**Exit demonstration.** Demonstrate one unchanged owned Mac executable under controlled conditions or publish the precise blocker.

- [Prove an owned Mac binary can run unchanged](https://github.com/MHughesDev/mac/issues/10) — Compare the identical binary on macOS and Windows x64 with virtualization off. Record unsupported operations and stop on them. A documented blocker closes the investigation only.

## Beyond M4

Expand measured application coverage one workflow at a time. Prioritize everyday productivity, document handling and accessibility before specialized graphics and proprietary services. Require a separate decision record for third-party execution, hardware emulation or a bootable distribution. Continue delivering the usable browser environment even if the runtime research fails. A negative result must be preserved with its reproducer and cannot be advertised as support.
