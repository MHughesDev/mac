# Orbit v1 consumer contract

Pin the shared shell by reviewed commit. This contract versions two boundaries together. It is independent of the browser's database schema and a workspace's target OS version.

| Boundary | What a client can rely on | Executable check |
| --- | --- | --- |
| Catalog v1 | One family per build, preserved historical IDs, positive integer major versions, plain names and feature text. Supply the version parser and comparison helper. | `orbit/catalog-contract.cjs` |
| Browser v1 | Register once with `Orbit.mountClient(1, init)`. The shell calls init with the frozen API once storage is ready. A different major raises RangeError before reserving the registration slot. | `tests/fixture/v1/client.js`, `test_client_v1.py` |

"Host v1" (the Python helpers `orbit.host.developer_dir()`, `run()` and `HostError`) was removed on 2026-12-14. Host concerns are DeviceLab's, per [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md). Consumers that still import `orbit.host` must stay on an earlier pinned commit until they drop that import.

Use the [client methods](INTEGRATION.md#shared-client-contract-v1) to navigate. Treat snapshots as historical values. Never write to them. Fields are limited to workspace metadata and tool names. The fixture checks the field list so exposing additional user data requires review. A browser overlay runs as trusted code with access to its origin.

## Upgrade and rollback

1. In the shell checkout run `python -m unittest test_client_v1 test_overlay` with Node, Playwright and Chromium available. The same-origin test creates a second desktop and phone, switches by stable ID and index, reloads and verifies family isolation.
2. For example, migrate an older overlay that switches by array position to `api.switch(api.snapshot().workspaces[0].id)` once all supported shell pins supply IDs. Keep the original index fallback on earlier pins. Keep major 1 for this additive change.
3. For a breaking change introduce a new explicit major and run both consumers against both families before retiring v1. Keep the pinned consumer fixture unchanged. A rejected major must leave stored data intact.
4. Revert dependent overlays first, then restore the reviewed compatible shell gitlink and rebuild. Keep browser data and its origin intact. A code rollback does not downgrade IndexedDB. When storage versions differ use the [recovery guidance](README.md) before changing versions.
