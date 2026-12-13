# Orbit Desktop architecture and behavior

Read the [accepted architecture decisions](DECISIONS.md) before changing shared boundaries. They govern implementation direction.


## Boundaries

Own the shared shell, build pipeline, workspace storage, desktop surface, shared host helpers and public client contract. The mobile repository owns mobile-specific behavior, runtime discovery and Simulator lifecycle. The [sibling project](https://github.com/MHughesDev/ios) is the only related public project needed for this design. No proprietary orchestration code, billing, credentials or private fixtures belong here.

## Current execution path

`python orbit/build.py` copies the shared HTML, CSS and JavaScript plus this client’s profiles into dist. The browser loads profiles first and selects its family. The v2 database at `orbit/desktop/2` holds ordered workspace UUIDs, preferences, note documents, tasks and timers. Version-one data is migrated from `orbit/desktop/1` and retained. Metadata tracks the active ID, a pending migration flag and a revision. The browser verifies the imported records against the original before clearing that flag. Background tabs receive revision notices without contents. Any stale write, even for another workspace, fails conservatively and offers recovery. Origin storage is plaintext and shared between tabs. Use one tab today.

The Mac host module resolves simctl using the selected Xcode installation. It does not start a native service or expose a network port.

## Target design for M1 and M2

| Component | Required behavior | Failure policy |
| --- | --- | --- |
| Shell | Render from active workspace ID and capability flags. Each action has a keyboard path. | Unknown profile opens recovery with its original ID visible. |
| Workspace store | Validate changes before commit. Save drafts on edit, flush on switch and expose a saved indicator only after success. | Keep unsaved text in memory and offer export or retry. Never clear data on parse failure. |
| Tool lifecycle | Open, focus, suspend, resume and close by stable tool ID. Scope timers and drafts to one workspace. | Closing a view keeps saved content. Destructive actions provide undo or explicit confirmation. |
| Client overlay | Supply platform-specific presentation via the [shared contract](INTEGRATION.md). | Missing optional assets retain the baseline shell. Incompatible contracts fail before migration. |
| Native adapter | Probe locally on explicit request. Report prerequisites before work starts. | Decline unsupported actions without changing the host or substituting another target. |

### Storage transition owned by Mac

Move to a family-scoped v2 record with schema, revision, activeId and workspaces keyed by generated IDs. Preserve each item's profile, target, note, tasks, night, alt, start and duration. Use a validated copy of v1, write v2 separately, read it back and compare before switching. Never erase v1 automatically. On migration failure leave the original untouched. Refuse writes from stale tabs and offer reload or export. Serialize writers using Web Locks where available and keep single-tab support elsewhere. A downgrade reads its previous store. Warn that later edits require export before rolling back.

### Window manager

Persist normal bounds, maximized state, stacking order and focused tool per workspace. Restore within the visible area after a screen change. Minimize leaves tool state alive. Closing the front window focuses the next visible window or dock. Keep text selection and unsaved edits during rearrangement. Never render imported content as HTML.

## Later isolation boundary

Treat browser workspaces as logical separation only. Before running third-party software, require an audited per-session sandbox, resource limits, explicit filesystem grants, default-deny network and crash cleanup. Keep native execution outside the web process. No public control listener or unrestricted shell. Record design changes affecting storage, public interfaces, permission scope or dependencies in an architecture decision with alternatives, tests and rollback.
