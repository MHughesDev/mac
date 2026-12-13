# Workspace backup v2

Use **Settings → Export workspace** for a portable backup. It contains one workspace. No upload or host runtime is involved. Treat exported notes and tasks as private. Any secrets typed into a note are included in the file.

The UTF-8 JSON envelope uses numeric `schema` 2, the source database `revision`, `family` (desktop or mobile), `activeId` and a `workspaces` object keyed by that single UUID. Revision is informational. An import never sets the target database revision to the source value. The format is independent of [client API v1](CONTRACT_V1.md).

Only identity, display name, known profile and matching version, appearance preferences, note selection and content, tasks and drafts, and elapsed timer seconds are portable. An import issues fresh workspace, note and task UUIDs. No running timer, native ID, automation grant, window identifier or other execution state is transferred. A matching profile must exist locally. Unknown schema versions and unrecognized fields are rejected.

Files are limited to 8 MiB and 10,000 notes and 10,000 tasks per workspace. Existing input limits apply to names (32), titles and tasks (140), and note bodies (10,000 UTF-16 code units). Import validates before writing. It appends the new copy, then selects it after the IndexedDB transaction commits. A quota error or stale tab leaves existing records intact.

## Migration and rollback example

1. In the original browser, close older tabs and run the current shell on the original origin. Wait for the local v1 migration to complete.
2. Open **Settings**, export a workspace and keep its file. Import into another browser with the same family and catalog. Verify the note text, task list and active profile. Repeat for other workspaces.
3. To roll back, reopen the original workspace in the source browser. Earlier v2 builds still read the local records. A v1 build can see only its preserved pre-migration snapshot. Keep newer JSON files and the v2 database for a later upgrade. Never clear site data as a rollback step.

The automated `python -m unittest test_backup` fixture runs both client families in Chromium on one origin. It compares all stores after rejected files and a simulated quota failure, verifies remapped IDs and confirms a mobile import leaves desktop records untouched.
