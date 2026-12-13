# Orbit Desktop · engineering handoff

Read [agent rules](AGENTS.md), [accepted decisions](DECISIONS.md), [current capability evidence](VISION.md) and the [roadmap](ROADMAP.md). The [six original workstreams](TASKS.md) are useful context for ownership and regression testing. Issues #2–7 have landed.

For embedding, follow [MAC-09 · Offline browser hosts](DECISIONS.md#mac-09--offline-browser-hosts). Verify each device profile independently and keep browser, native and research results separate.

## Before starting

1. Check [open issues](https://github.com/MHughesDev/mac/issues?q=is%3Aissue+is%3Aopen), comments and [active PRs](https://github.com/MHughesDev/mac/pulls). Claim a specific unowned scope before editing. Use a separate branch and worktree for each issue. Coordinate changes to shared entry points with the lead.
2. Run the [fresh checkout checks](TESTING.md#fresh-checkout). For a fast manual demonstration, open Notes beside Tasks, enter a draft, switch workspaces, return and reload. Confirm the windows and draft return. Test the same controls on a narrow viewport.
3. Submit a scoped PR with reproduction, regression checks, observed limits and rollback. Verify the exact head, merge after review and check main. Deployment needs a separate explicit instruction.

## Next work candidates

Confirm scope in GitHub first. These are independent proposals, not existing assignments.

| Focus | Evidence to collect |
| --- | --- |
| Shared client | Compare the [mobile pin](https://github.com/MHughesDev/ios/pull/27) with the tested Mac revision. Verify a recursive checkout with the mobile package checks before updating the gitlink again. |
| Recovery | Exercise [backup](BACKUPS.md) transfer between two fresh browser profiles. Keep the separate failed-save recovery flow intact. |
| Accessibility | Extend the [Chromium dock checks](https://github.com/MHughesDev/mac/issues/6#issuecomment-7682637228) to keyboard movement, editor visibility and screen reader announcements during workspace changes. |
| Performance | Record startup and interaction timings on the reference machine in [Testing](TESTING.md). |
| Local control | Run the [optional Tasks demonstration](CONTROL.md#optional-tasks-demonstration). Require worker admission and isolation evidence before connecting any external agent. Keep ordinary browser builds disconnected. |
| Native research | Review [issue #10](https://github.com/MHughesDev/mac/issues/10) and [the interactive window gate](COMPATIBILITY.md#raster-result-and-interactive-gate) before expanding beyond the isolated counter and raster routines. Keep user-supplied code out of the experiment. |

Mobile consumes the shared shell through an exact commit. Send the mobile lead the verified merge SHA, [v1 contract](CONTRACT_V1.md), migration notes and rollback steps. The desktop build must remain independent of a mobile checkout.
