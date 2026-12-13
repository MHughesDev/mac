# Orbit Desktop · first session

Read [agent rules](AGENTS.md), [decisions](DECISIONS.md) and [assignments](TASKS.md). Check open PRs and issue comments before claiming work. The lead takes #2 and coordinates edits to `orbit/app.js`, HTML, shared CSS and the build manifest. Use a separate branch and worktree for each issue.

**Merge order** is #2 → #3 → #6 → #5 → #4 → #7. Start #2, #3, #6 and #7 immediately. Use isolated fixtures for #5 and #4 until their dependencies land. Include activation and regression tests in each PR. Follow [test gates](TESTING.md), merge after review and green checks, and report the merged SHA, evidence and blockers.

**Mobile handoff** happens immediately after #2. Send the iOS lead the exact merged SHA and [overlay contract](INTEGRATION.md) for a pin-only PR before mobile layout and navigation land. Mac must build without iOS. At #8 publish the fixture-tested contract SHA before waiting for mobile validation.

## Copy one prompt per contributor

### 1 · Extensions

> Take MHughesDev/mac#2. Read AGENTS.md. Own orbit/build.py and orbit/index.html. Implement Orbit.mountClient and optional client.js and client.css. Prove a mobile fixture mounts once and both families work without overlays. Hand off the merged SHA.

### 2 · Persistence

> Take MHughesDev/mac#3. Read AGENTS.md and MAC-03. Own orbit/storage.js and its tests. Migrate v1 into IndexedDB with stable IDs and read-back verification. Prove corrupt JSON, full storage and stale edits preserve recoverable originals.

### 3 · Windows

> Take MHughesDev/mac#4. Read AGENTS.md and MAC-04. Own orbit/windows.js and its tests. After #5, demonstrate Notes beside Tasks, keyboard focus and minimize/restore, workspace isolation and on-screen recovery after resizing.

### 4 · Tools

> Take MHughesDev/mac#5. Read AGENTS.md. Own orbit/tools.js and its tests. Use #3 storage for searchable titled notes, text export, editable tasks and undo. Verify draft recovery, Unicode and literal markup after reload.

### 5 · Visual system

> Take MHughesDev/mac#6. Read AGENTS.md and DESIGN.md. Own orbit/tokens.css and desktop styles. Implement light, dark, high contrast, reduced motion and opaque fallbacks. Capture 1280×720 at normal and 200% zoom with all dock actions reachable.

### 6 · Release checks

> Take MHughesDev/mac#7. Read AGENTS.md. Own tests/browser and the browser CI job. Preserve smoke.py. Add deterministic clock, keyboard, viewport and build allowlist tests. Prove missing controls and unexpected output fail using temporary fixtures. Verify a clean checkout after #4.
