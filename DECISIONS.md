# Orbit Desktop · accepted architecture decisions

Effective 13 December 2026. These are engineering decisions. They do not certify that a feature has shipped. [Vision](VISION.md) describes the starting point and [roadmap](ROADMAP.md) gives the exit criteria. Record any replacement as a new numbered decision with evidence, migration and rollback. Keep old decisions linked.

## MAC-01 · Portable workspace first

Use a local-first browser application on Windows, Linux and macOS. Serve the same static output over loopback or HTTPS. Keep the initial experience independent of Python after packaging. Build a static offline cache only for versioned public assets. Activate updates at a safe restart after edits are saved. Never cache user exports or host replies.

A custom kernel or mandatory VM would exclude low-resource machines before they can open Notes. Revisit a native shell only after measuring a concrete browser limit. A bootable distribution is separate research, outside the release path.

## MAC-02 · One owner per layer

Desktop owns the shared JavaScript UI, CSS design tokens, build tools, Python host discovery and contract tests. Mobile owns phone and tablet layouts, native Simulator operations and mobile catalog. The dependency is one-way. Desktop builds without Mobile, network calls or private packages. Other products integrate through explicit interfaces only.

Use standard browser modules and CSS with a static Python packager. No framework rewrite to deliver window management. Split the current monolith into store, window manager, tool registry, views and a composition root. Views dispatch commands to the store. Only the store persists. The window manager consumes snapshots. Tools cannot directly mutate another workspace. Introduce a framework only with a measured maintenance or performance case and a working migration spike.

## MAC-03 · Durable local documents

Adopt IndexedDB transactions for v2. Use a database per client family, with metadata, workspace, document and preferences stores keyed by stable UUIDs. The v2 record in [Architecture](ARCHITECTURE.md) is the logical export format. Current v1 localStorage stays untouched during migration. In one transaction validate, import all items, preserve the active selection and set a migration marker. Verify by reading back before selecting v2. A missing profile or failure preserves the original for export and retry.

Use per-document revision comparison inside each write transaction. Web Locks coordinate migration, BroadcastChannel announces revisions without contents. On conflict keep both drafts and offer a recovery copy. No last-writer-wins across tabs. No automatic cloud sync. Browser origins are the privacy boundary. Workspaces do not isolate hostile code. Do not place privileged APIs or untrusted tools in the same origin.

## MAC-04 · A real window model

Manage multiple built-in tools with DOM windows, one focused window and an ordered stack per workspace. Stable window IDs reference tool and document IDs. Store normal bounds separately from maximized state. Give a single tool one instance per document. Screen changes clamp windows back into view. Restore a minimized tool from its dock entry. Escape dismisses the topmost transient surface first. Use native accessible elements for text, controls and dialogs. A canvas-only desktop loses text editing, accessibility and keyboard semantics.

On phones and narrow windows present the same tool state in one foreground surface. The mobile overlay owns gestures. Neither tool logic nor data migration branches on OS version.

## MAC-05 · Version capabilities independently

Version the shared interface separately from visual styles, storage format, host runtime and guest ABI. Use semantic versions for public APIs. Preserve prior IDs and make additive changes inside a major. Client-side comparison is advisory. Actual support is keyed by app build, host, CPU, runtime, workflow and test evidence. Update support records at release review. Do not auto-fetch code to follow OS updates.

The executable catalog contract lives in orbit/catalog-contract.cjs. Run it on trusted checked-in catalogs in Node tests, never against uploaded JavaScript. The static builder excludes the test helper. Removing a saved ID requires migration and a new decision. Before breaking a consumer, publish both contracts for a transition release and demonstrate rollback.

## MAC-06 · Runtime boundaries and permissions

Keep native processes outside the browser. Use standard-library Python for Xcode discovery and OS commands with fixed executables, argv arrays, checked exit codes and deadlines. Only permit explicit operations. A public website cannot launch a local helper. Future integration starts with inherited process pipes under a user-launched supervisor. No HTTP daemon or arbitrary command channel.

One independently stoppable worker per native session. Reserve memory and CPU before launch, reject overcommit, report actual usage, and reclaim reservations on all exits. Keep state scoped to session and workspace. Attach requires explicit consent and an ownership check. On disconnect revoke agent control. Do not terminate a user-owned process on reconnect failure. Pause or takeover invalidates the command generation before dropping queued input. Never retry non-idempotent input automatically. The host enforces consent even if the UI is gone.

## MAC-07 · Independent application compatibility research

Use a separate Rust crate and process outside the distributed shell. Begin with an owned ARM64 Mach-O counter fixture, a bounded non-JIT interpreter and software rendering. Work from documented interfaces with provenance records. Limit memory, operations and time. Support only fixture-required operations and reject unknown instructions and dependencies explicitly. No user-supplied programs until an independent isolation review passes.

Prove a native Mac reference run and the same SHA-256 on Windows x64 with virtualization off, with identical state transitions for a randomized sequence of clicks and text input. A separate web implementation cannot satisfy that gate. If feasibility fails, publish missing capabilities and stop scope expansion. Consider acceleration, wider APIs and Linux after this gate. No Apple system image redistribution or assumptions about third-party licensing.

## MAC-08 · Release authority

Keep feature PRs small, ship a fresh static bundle only from reviewed inputs, lock upstream actions and dependencies as part of release hardening and generate a component and license inventory. Deploy manually after checks. Before updating a dependency prove the previous build and data can be restored. No private integration artifacts in public CI. A native installer requires separate signing, scanning and an operating system test matrix. Browser CI authorizes no native compatibility claim.
