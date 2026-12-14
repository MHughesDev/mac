# Orbit Desktop · accepted architecture decisions

Effective 13 December 2026. These are engineering decisions. They do not certify that a feature has shipped. [Vision](VISION.md) describes the starting point and [roadmap](ROADMAP.md) gives the exit criteria. Record any replacement as a new numbered decision with evidence, migration and rollback. Keep old decisions linked.

## MAC-01 · Portable workspace first

Use a local-first browser application on Windows, Linux and macOS. Serve the same static output over loopback or HTTPS. Keep the initial experience independent of Python after packaging. Build a static offline cache only for versioned public assets. Activate updates at a safe restart after edits are saved. Never cache user exports or host replies.

A custom kernel or mandatory VM would exclude low-resource machines before they can open Notes. Revisit a native shell only after measuring a concrete browser limit. A bootable distribution is separate research, outside the release path.

## MAC-02 · One owner per layer

**Superseded 2026-12-14 by [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md).** Host discovery, native Simulator operations and the other host concerns belong to DeviceLab, and the mac and ios repositories no longer depend on each other. Python host discovery was removed from this repository. The original text is kept below for history.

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

**Superseded 2026-12-14 by [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md).** Native processes, host commands, workers, admission, consent and takeover belong to DeviceLab. `orbit/host.py` and `orbit/control.py` were removed. The original text is kept below for history.

Keep native processes outside the browser. Use standard-library Python for Xcode discovery and OS commands with fixed executables, argv arrays, checked exit codes and deadlines. Only permit explicit operations. A public website cannot launch a local helper. Future integration starts with inherited process pipes under a user-launched supervisor. No HTTP daemon or arbitrary command channel.

One independently stoppable worker per native session. Reserve memory and CPU before launch, reject overcommit, report actual usage, and reclaim reservations on all exits. Keep state scoped to session and workspace. Attach requires explicit consent and an ownership check. On disconnect revoke agent control. Do not terminate a user-owned process on reconnect failure. Pause or takeover invalidates the command generation before dropping queued input. Never retry non-idempotent input automatically. The host enforces consent even if the UI is gone.

## MAC-07 · Independent application compatibility research

**Superseded 2026-12-14 by [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md).** The research left this repository and was archived at commit [`46c700d`](https://github.com/MHughesDev/mac/tree/46c700d20cf2e4de3f994ac55c164086a18c03d7/research). Running real macOS software is done in DeviceLab macOS VMs (`apple_vz`). The original text is kept below for history.

Use a separate Rust crate and process outside the distributed shell. Begin with an owned ARM64 Mach-O counter fixture, a bounded non-JIT interpreter and software rendering. Work from documented interfaces with provenance records. Limit memory, operations and time. Support only fixture-required operations and reject unknown instructions and dependencies explicitly. No user-supplied programs until an independent isolation review passes.

Prove a native Mac reference run and the same SHA-256 on Windows x64 with virtualization off, with identical state transitions for a randomized sequence of clicks and text input. A separate web implementation cannot satisfy that gate. If feasibility fails, publish missing capabilities and stop scope expansion. Consider acceleration, wider APIs and Linux after this gate. No Apple system image redistribution or assumptions about third-party licensing.

## MAC-08 · Release authority

Keep feature PRs small, ship a fresh static bundle only from reviewed inputs, lock upstream actions and dependencies as part of release hardening and generate a component and license inventory. Deploy manually after checks. Before updating a dependency prove the previous build and data can be restored. No private integration artifacts in public CI. A native installer requires separate signing, scanning and an operating system test matrix. Browser CI authorizes no native compatibility claim.

## MAC-09 · Offline browser hosts

**Accepted 2026-12-13. Host parts superseded 2026-12-14 by [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md):** the host's lifecycle, admission, per-device grants, audit, takeover and native Simulator integration are DeviceLab's. The sections marked below are kept for history. The web-bundle rules wait on the open decision about the Orbit web shell (ADR-0029, item 8).

This decision defines how a desktop host may embed Orbit. It does not certify a host or change how the standalone site is served.

### User choice

Expose Orbit Desktop (web) and Orbit Mobile (web) as separate browser experiences with stable IDs `orbit-desktop` and `orbit-mobile`. State that they run built-in web tools. Appearance and version comparisons do not imply native app support. A request for a native OS or Simulator must keep its requested target. If unavailable, explain the missing capability and let the person explicitly choose a web experience. Apply the same rule to automated creation.

### Delivery and isolation

*Host parts superseded by [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md).*

- Package the reviewed static output locally. Record the source repository, exact commit, family, bundle digest and notices. Load only the selected bundle's declared files. Reject a missing or damaged bundle with a repair path. No fallback to a public site or a moving branch. Installing Chromium may require an initial download. Once provisioned, the workspace must start without network access.
- Give every device an isolated persistent Chromium profile and stable local origin. Reopen the same device against its own data. Never reuse the person's regular browser or share a writable profile between devices. A workspace inside one device is an organizational choice. Only the device profile separates its data from another device.
- Keep navigation within the selected experience. Permit only exact local asset requests and block popups and service workers. Block navigation to host files and caller-supplied URLs. Reject caller-supplied scripts. Imports and exports require explicit per-device file transfers. The host owns lifecycle, admission, per-device grants, audit and takeover. The web bundle receives no privileged bridge by default. Closing a view preserves saved work. Deleting a device or discarding its profile requires explicit destructive intent.

### Ownership and updates

Desktop owns the shared [client contract](CONTRACT_V1.md). [Mobile](https://github.com/MHughesDev/ios/blob/main/DECISIONS.md#ios-09--offline-mobile-hosts) owns its catalog, layout and Simulator integration and pins a reviewed Desktop revision. Desktop builds independently. A host consuming both must preserve Mobile's exact gitlink. Never silently relink its build against a newer Desktop release.

Follow the [review sequence](INTEGRATION.md#change-sequence). Test the candidate on a copy of a saved profile, keep the last reviewed bundle and take a [workspace backup](BACKUPS.md) before migration. Activate updates after a clean stop. To roll back, restore the verified bundle and compatible profile, preserving newer data separately. Never clear storage or assume a database downgrade is safe.

### Evidence required

*Host integration evidence superseded by [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md).*

[Browser checks](TESTING.md) exercise the shared shell. Host integration still requires a fresh installation, an offline restart, simultaneous editing on two devices of the same family and one of the other family, independent restart and removal, blocked external navigation, denied access after takeover and rollback with drafts intact. Record the host OS, Chromium build, pins and results for each tested combination. A browser preview alone cannot satisfy these checks.

Native Simulator operation requires its own compatible host and runtime. The binary-compatibility research under [MAC-07](#mac-07--independent-application-compatibility-research) is superseded and [archived](COMPATIBILITY.md#archived-binary-compatibility-research). A browser bundle establishes no native compatibility.
