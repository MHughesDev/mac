# Orbit Desktop integration contract

## Supported today

The public dependency direction is [ios](https://github.com/MHughesDev/ios) → [mac](https://github.com/MHughesDev/mac). Mobile pins a reviewed Mac commit in the `mac` gitlink. Mac never requires an iOS checkout to build. Both clients run their build from their own repository root. Static output currently includes only index.html, style.css, app.js and profiles.js.

The client supplies a nonempty profiles array for one family and version comparison helpers. Each profile includes a stable id, family, integer major version, name and features text. Current clients initialize new users from the last listed profile. Keep historical IDs and explicitly test ordering. Mac provides `orbit.host.developer_dir()`, `run(*argv, timeout=30)` and `HostError`. Host tools run locally and never ship inside the static site.

## Change sequence

1. Propose shared changes in Mac first. Write contract fixtures for both families. Keep the current mobile checkout working while the new API is optional.
2. Merge the Mac PR after checks. Record its exact main SHA and release notes. The mobile lead reviews the range from the current gitlink.
3. In the mobile repo use `git -C mac fetch origin main`, check out the reviewed SHA detached inside mac, then stage only the gitlink for a pin PR. Verify from a fresh recursive checkout. Never track a moving branch or commit local changes inside the submodule.
4. Merge dependent mobile features only after their required pin lands. To roll back, revert dependent changes before reverting the pin. Test profile recovery at each boundary.

## Proposed contract v1 for the next shared release

Mac’s builder accepts optional client.js and client.css from the client root. Load shared styles first, client styles second, then the profile catalog, shell and client script. Expose a versioned `Orbit.mountClient` registration point with read-only workspace snapshots, change subscription with cleanup and explicit commands for opening tools, returning home and switching workspaces. Route writes through the store. Keep these trusted, reviewed modules in the build. Do not execute downloaded extensions. Missing optional modules use the baseline UI. Reject unsupported contract majors before loading client state.

## Proposed M3 automation contract

Start with inherited local process pipes and a versioned request/reply protocol. No network service or browser URL token. External managers negotiate capabilities. Session IDs are opaque and distinct from OS device IDs. Requests carry a unique request ID, protocol major, session, operation and bounded payload. Replies echo the request ID with a result or a typed error. Reject malformed input and repeated mutations. Return unsupported for undeclared capabilities.

Offer list, describe, observe, input, pause, take over, release and stop only after the corresponding feature passes isolation tests. A trusted human controls grants, scope, expiry, takeover and global pause. Check permission again at dispatch, drop queued input on takeover and keep control with the person until explicit release. Never resume after a crash without consent. Log event type, session and outcome only. Exclude input text, contents, screenshots and credentials. Capability negotiation does not confer permission.

The shared contract must pass two simulated clients and a paused session before external integration. Reserve CPU and memory per worker and reject starts that exceed the configured pool.

CI adds LICENSE and any NOTICE to each distributed static bundle. Preserve these files when repackaging.
