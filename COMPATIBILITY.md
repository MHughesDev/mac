# Orbit Desktop compatibility policy

## Three independent decisions

| Decision | Source of truth | Meaning |
| --- | --- | --- |
| Interface | Desktop style 15 or 26 plus immutable revision | Original look and interaction choices |
| Comparison target | Manually supplied numeric version | Compare major, minor and patch, treating missing components as zero |
| Execution | Browser built-ins today, independent runtime research later | Only measured combinations can be advertised |

A target like 18.10 is greater than 18.9. A target of 17.5 does not meet 17.5.1. Reject invalid input. A passing minimum does not establish executable, graphics, service or hardware compatibility. The current form limits targets to the selected style major. Move independent comparison into advanced settings and keep it separate from runtime choice. Never change installed software or rewrite the chosen profile when the user edits a comparison.

## Maintaining one UI across generations

At each release and when a new platform version is announced, check public documentation and inventory supported hosts. Open a tracking issue for new features and deprecated behavior. Do not infer the latest OS from a marketing label. Keep existing workspace IDs pinned. Give new workspaces the latest tested default. Offer upgrades on a copy with a rollback path. A new style requires a new revision, visual and accessibility tests and explicit compatibility notes. A beta stays opt-in. Unknown versions remain unverified.

Treat the shared style catalog as a presentation layer. Keep Apple-specific runtime selection in the mobile client. First desktop research target is Windows 10/11 x64 without hardware virtualization, followed by Linux. Record compiler, architecture, binary digest and comparable user-visible traces. Do not count a web reimplementation as executable compatibility.

## Evidence record

Publish one row per app build and workflow in release notes. Include date, source revision, host OS and CPU, engine and runtime versions, app version or owned fixture hash, steps, expected outcome, observed outcome, limitations and reproducible CI link. Remove private paths and device identifiers.

- **Verified** means the named workflow passed on that exact combination.
- **Partial** lists the steps that worked and failed.
- **Unsupported** requires a known blocker and a useful explanation.
- **Untested** covers every other combination, including missing hardware.

Research uses owned or explicitly licensed fixtures and published interfaces. Keep a provenance record for each dependency. Never bundle proprietary frameworks, system images, account material or protected application binaries. Stop for licensing review before redistributing new third-party material. No claims of universal compatibility.

## Isolated ARM64 experiment

The counter proof in `research/counter/` compares a single three-instruction function from an owned Mac executable against native observations. Its CI results apply only to that exact build and recorded input trace. Desktop app execution, graphics, text entry and the virtualization-off test remain open.
