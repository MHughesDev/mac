# Orbit Desktop integration contract

## Supported today

The public dependency direction is [ios](https://github.com/MHughesDev/ios) → [mac](https://github.com/MHughesDev/mac). Mobile pins a reviewed Mac commit in the `mac` gitlink. Mac never requires an iOS checkout to build. Both clients run their build from their own repository root. The baseline static output includes index.html, tokens.css, style.css, tools.css, windows.css, profiles.js, storage.js, tools.js, windows.js and app.js, plus the optional assets described below.

The client supplies a nonempty profiles array for one family and version comparison helpers. Each profile includes a stable id, family, integer major version, name and features text. Current clients initialize new users from the last listed profile. Keep historical IDs and explicitly test ordering. Mac provides no host helpers. Host discovery, Simulator lifecycle and other host concerns are DeviceLab's, per [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md).

Hosts embedding local browser bundles must follow [MAC-09](DECISIONS.md#mac-09--offline-browser-hosts). The per-device Chromium profile belongs to the host. The shared shell owns workspace persistence within that profile.

## Change sequence

1. Propose shared changes in Mac first. Write contract fixtures for both families. Keep the current mobile checkout working while the new API is optional.
2. Merge the Mac PR after checks. Record its exact main SHA and release notes. The mobile lead reviews the range from the current gitlink.
3. In the mobile repo use `git -C mac fetch origin main`, check out the reviewed SHA detached inside mac, then stage only the gitlink for a pin PR. Verify from a fresh recursive checkout. Never track a moving branch or commit local changes inside the submodule.
4. Merge dependent mobile features only after their required pin lands. To roll back, revert dependent changes before reverting the pin. Test profile recovery at each boundary.

## Shared client contract v1

The builder reads optional client.js and client.css from the client root. Use a dedicated dist directory. Builds remove stale optional assets and preserve unrelated files. Shared orbit/tokens.css (if present) loads before style.css. Client CSS loads last. Scripts run in order profiles.js, storage.js, tools.js, windows.js, app.js, client.js. These modules are trusted reviewed assets with full page access. Never load extensions from user uploads or remote URLs.

Register once with `Orbit.mountClient(1, api => { ... })`. The initializer runs after the workspace is ready. Unsupported major versions, duplicate registrations and unknown targets throw before the requested action runs. See `tests/fixture/client.js` for a home screen example.

- `api.snapshot()` returns frozen metadata including family, profile ID, current index, active tool name (null for home), tools and workspaces. Each workspace contains index, name, profile, target and id (null on legacy data). Notes and tasks remain outside this API.
- `api.open("Notes")` opens a named built-in tool. `api.home()` restores the home surface. `api.switch(index)` selects an existing workspace. Prefer `api.switch(id)`.
- `api.subscribe(listener)` returns an unsubscribe function. Read the initial state via snapshot(). After each shell render the listener receives a new snapshot. Reattach client views inside #device because the shell replaces its children. Avoid synchronous navigation in listeners.

Versions allows temporary comparison against a different OS generation. Reopening the dialog restores the workspace comparison target. The stored style and target remain unchanged.

## Agent control (moved to DeviceLab)

The M3 automation contract and its prototype (`orbit/control.py`, the Tasks demonstration and `CONTROL.md`) were removed on 2026-12-14. Agent access (leases, roles, approvals, takeover, pause, MCP and audit) and worker admission are DeviceLab's, per [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md). The prototype remains in this repository's history at commit [`5f415b2`](https://github.com/MHughesDev/mac/tree/5f415b235ee597c93f0754824ba4b573acc54c27/orbit).

CI adds LICENSE and any NOTICE to each distributed static bundle. Preserve these files when repackaging.

## Desktop windows

The shell owns one window per workspace and built-in tool. A note selection stays inside its Notes tool. Stable DOM IDs use `window-<workspace UUID>-<lowercase tool>`. Locate a tool with `.window[data-tool="Notes"]` and the frontmost window with `.window[data-front="true"]`. The dock button's `aria-pressed` indicates focus order. Mobile continues to use one panel. Desktop `api.home()` minimizes all windows and `api.open(tool)` restores the selected tool.

The optional workspace layout contains a back-to-front array of windows with the tool name, x, y, width, height, minimized and maximized flags. Coordinates are CSS pixels relative to the area between the menu bar and dock. Viewport changes only clamp displayed bounds. Legacy records without a layout start with an empty desktop. To roll back the feature, revert this change and retain the workspace records. The previous shell ignores the layout field.
