# Orbit Desktop compatibility policy

## Three independent decisions

| Decision | Source of truth | Meaning |
| --- | --- | --- |
| Interface | Desktop style 15 or 26 plus immutable revision | Original look and interaction choices |
| Comparison target | Manually supplied numeric version | Compare major, minor and patch, treating missing components as zero |
| Execution | Browser built-ins only. Real macOS software runs in DeviceLab macOS VMs | Only measured combinations can be advertised |

A target like 18.10 is greater than 18.9. A target of 17.5 does not meet 17.5.1. Reject invalid input. A passing minimum does not establish executable, graphics, service or hardware compatibility. New workspaces use the selected style major. The Versions dialog allows a temporary comparison across any supported version number. Never change installed software or rewrite the chosen profile when the user edits a comparison.

## Maintaining one UI across generations

At each release and when a new platform version is announced, check public documentation and inventory supported hosts. Open a tracking issue for new features and deprecated behavior. Do not infer the latest OS from a marketing label. Keep existing workspace IDs pinned. Give new workspaces the latest tested default. Offer upgrades on a copy with a rollback path. A new style requires a new revision, visual and accessibility tests and explicit compatibility notes. A beta stays opt-in. Unknown versions remain unverified.

Treat the shared style catalog as a presentation layer. Keep Apple-specific runtime selection in the mobile client. Do not count a web reimplementation as executable compatibility. See [archived research](#archived-binary-compatibility-research).

## Evidence record

Publish one row per app build and workflow in release notes. Include date, source revision, host OS and CPU, engine and runtime versions, app version or owned fixture hash, steps, expected outcome, observed outcome, limitations and reproducible CI link. Remove private paths and device identifiers.

- **Verified** means the named workflow passed on that exact combination.
- **Partial** lists the steps that worked and failed.
- **Unsupported** requires a known blocker and a useful explanation.
- **Untested** covers every other combination, including missing hardware.

Research uses owned or explicitly licensed fixtures and published interfaces. Keep a provenance record for each dependency. Never bundle proprietary frameworks, system images, account material or protected application binaries. Stop for licensing review before redistributing new third-party material. No claims of universal compatibility.

## Archived binary-compatibility research

The ARM64 interpreter experiment (`research/counter/` and `research/interactive/`, its AppKit and Win32 reference windows, trace comparators, CI workflows and tests) was a separate emulator project, not desktop or guest-layer work. It was removed from this repository and archived at commit [`46c700d`](https://github.com/MHughesDev/mac/tree/46c700d20cf2e4de3f994ac55c164086a18c03d7/research) (full SHA `46c700d20cf2e4de3f994ac55c164086a18c03d7`). Its results stand only as recorded there: two owned routines interpreted on Windows x64, with no application entry point, GUI or third-party execution.

Running real macOS software is done in DeviceLab macOS VMs (the `apple_vz` engine, Virtualization.framework on an Apple-silicon Mac), per [DeviceLab ADR-0029](https://github.com/MHughesDev/device_lab/blob/master/docs/adr/0029-apple-guest-layers-and-repo-boundaries.md). This repository no longer pursues running unchanged Mac binaries on other hosts.
