# Counter function research

This isolated experiment asks whether Windows x64 can reproduce the counter states and grayscale pixels of two owned ARM64 routines from the same Mach-O executable that ran on a Mac. It does not launch an app, load Apple frameworks, render a GUI or prove general compatibility. The GitHub Windows runner is hosted. Hardware virtualization being disabled is unverified.

## Experiment

1. On a native ARM64 Mac, Clang builds the original C reference and assembly function in this directory. Both routines live in a dedicated `__TEXT,__orbit` section. A deterministic generator selects 1,024 increments and decrements of one or ten. Each trace row is a command byte followed by the observed eight-bit counter and a 16 × 16 grayscale frame. One byte per pixel, left to right from the top row, shows the fill level.
2. The [research workflow](../../.github/workflows/counter.yml) passes the exact executable and binary trace between jobs, with SHA-256 values recorded separately in native job outputs. The Windows job requires both digests to match. No rebuilding on Windows. The evidence artifact expires after one day.
3. A standalone, dependency-free Rust process inspects the section table, accepts exactly the seven reviewed instruction words and interprets addition, subtraction, arithmetic shift, masking and return. The second routine produces a pixel for each of 256 positions after each command. Every result must match the corresponding native output. Unknown instructions, invalid commands, missing inputs, unexpected section layouts and mismatched traces fail the check. The Windows process never maps the executable as code or invokes its libraries.
4. Record run URL, Git revision, digest, OS and compiler versions with any result. Both jobs must pass on the same run. A local parser test or matching source code does not count as native evidence.

## Local verification and limits

From this directory run `cargo test --locked --offline` for synthetic parser and replay tests. Only the workflow verifies native evidence. No path argument, external uploads, user programs, runtime dependencies, network calls, JIT or general loader. The process reads two fixed files, at most 1 MiB of executable and 258 KiB of trace, and interprets at most 1,051,648 instructions. Each CI job has an eight-minute deadline. Remove this directory and the counter workflow to roll back the experiment. No browser assets depend on it.

All fixture code is original Orbit work. Layout references are the public [Mach-O headers](https://github.com/apple-oss-distributions/xnu/blob/main/EXTERNAL_HEADERS/mach-o/loader.h) and the [Arm A64 instruction set](https://developer.arm.com/documentation/ddi0602/latest). The public runners supply Clang, the system C library and Rust. No SDK or framework is copied into the repository.

The broader application gate remains open. It still needs native GUI interactions, text input, rendering and a recorded Windows x64 run with virtualization disabled. Do not generalize a function result to that gate.
