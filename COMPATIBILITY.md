# Orbit Desktop compatibility policy

## Three independent decisions

| Decision | Source of truth | Meaning |
| --- | --- | --- |
| Interface | Desktop style 15 or 26 plus immutable revision | Original look and interaction choices |
| Comparison target | Manually supplied numeric version | Compare major, minor and patch, treating missing components as zero |
| Execution | Browser built-ins today, independent runtime research later | Only measured combinations can be advertised |

A target like 18.10 is greater than 18.9. A target of 17.5 does not meet 17.5.1. Reject invalid input. A passing minimum does not establish executable, graphics, service or hardware compatibility. New workspaces use the selected style major. The Versions dialog allows a temporary comparison across any supported version number. Never change installed software or rewrite the chosen profile when the user edits a comparison.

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

The experiment in `research/counter/` compares individual ARM64 routines from one owned executable against native observations. Its CI results apply only to that exact build and recorded input trace. Desktop app execution, graphics, text entry and the virtualization-off test remain open.

On 2026-12-13, [PR #23](https://github.com/MHughesDev/mac/pull/23) built a linked ARM64 Mach-O from the owned fixture on macOS 15.8.3 with Apple Clang 17.0.0. The [native job](https://github.com/MHughesDev/mac/actions/runs/49178268741/job/151284763700) ran that executable. The [Windows Server 2025 x64 job](https://github.com/MHughesDev/mac/actions/runs/49178268741/job/151285086171) checked the same file and trace hashes, extracted the three instruction words from `__TEXT,__orbit` and used Rust 1.100.1 to interpret that function. All 1,024 transitions matched.

| Evidence | SHA-256 |
| --- | --- |
| Executable | `3b41c6a4e5cfb23db78c252985451a3e49a22bbc470f077c8439e1523942b855` |
| Reference trace | `8fdddba409b0e59f0c26ba4a587cd416e0866463dfcc8d07fb63912631035cf5` |

The Windows job did not launch the executable or load its libraries. The [next gates](https://github.com/MHughesDev/mac/issues/10#issuecomment-7682527513) cover rendering, events and application startup.

### Raster result and interactive gate

On 2026-12-13, [PR #26](https://github.com/MHughesDev/mac/pull/26) added a second function for a 16 × 16 software meter. [macOS ARM64](https://github.com/MHughesDev/mac/actions/runs/49178678046/job/151286084834) produced its trace and [Windows x64](https://github.com/MHughesDev/mac/actions/runs/49178678046/job/151286250919) reproduced all 1,024 counter transitions and all 262,144 grayscale values. The [evidence record](https://github.com/MHughesDev/mac/issues/10#issuecomment-7682571782) includes both hashes.

The proposed interactive gate in `research/interactive/README.md` requires execution from the linked entry point, native window events and presented client pixels. The existing interpreter has none of these capabilities. Its automated comparator tests use synthetic observations only.
