# Owned window experiment · proposed architecture

[Issue #10](https://github.com/MHughesDev/mac/issues/10) remains open. Review the boundary below before implementing a runner. The native reference opens an original AppKit window on an ARM64 Mac. The Windows replay architecture is still a proposal. Neither component accepts external programs.

## Run the native reference

From this directory on an ARM64 Mac with Xcode command line tools, run

```sh
xcrun clang -fobjc-arc -Wall -Werror -framework AppKit window.m -o /tmp/orbit-window
/tmp/orbit-window
```

Click the field and enter up to two digits. Backspace corrects an entry. The plus control increments modulo 100. Close the window to exit.

The [AppKit workflow](../../.github/workflows/window.yml) records a fixed sequence with `--record`. It sends generated input through AppKit’s queue and first responder, captures the client view through AppKit bitmap caching and records window closure. The checker compares the observed main function offset with the linked LC_MAIN command, checks state and focus, validates foreground geometry and requires matching frames after Backspace and redraw. Input comes from the fixture, not physical peripherals. Captures represent the view’s drawing path, not a screenshot of the monitor. The output is a reference for later comparison. It supplies no Windows GUI evidence.

## Current evidence and blocker

[The raster experiment](https://github.com/MHughesDev/mac/actions/runs/49178678046) matched 1,024 transitions and 262,144 pixel values from two original ARM64 functions. Its Windows interpreter reads the named section and invokes the functions with prepared registers. It never enters the executable at `LC_MAIN`. The C harness owns the loop. There is no native window, event source, caller stack, branch handling or drawing surface in that interpreter. A passing pixel comparison cannot fill these gaps.

## One owned application

Build a single original counter window on an ARM64 Mac. Keep the entire event loop, focus state, hit testing, ASCII decimal editing, increment logic, bitmap glyphs and pixel rendering in the guest. Only the guest decides what a click means. Link a deliberately small, documented host bridge. Keep the signed build artifact and hash its exact bytes once. Neither host may rebuild it. Use the approved CI artifact only.

- **Mac recorder.** Run the linked executable normally. AppKit owns a real window, dispatches native events and presents the guest buffer. Record first arrival at the linked entry, each delivered event, resulting state, rendered client area and window destruction.
- **Windows recorder.** A separate, bounded Rust process first verifies the trusted build digest and accepted binary layout. Resolve the executable's declared `LC_MAIN` offset and start interpretation there. Require the first guest instruction to match that address. Record actual execution from entry through return. Restrict direct calls, returns, memory and imports to the reviewed fixture and bridge. Stop on every unsupported operation. No JIT, executable memory, arbitrary paths, uploads or host commands.
- **Bridge.** Both adapters only create one fixed client surface, wait for one native event, present one fixed RGBA buffer and destroy that surface. Windows uses a real Win32 event loop. Adapters cannot generate expected state or substitute a cross-platform application. A successful experiment would cover this bridge only. It would not establish support for arbitrary AppKit programs.

Set initial limits of 1 MiB executable, 4 MiB guest memory, one 192 × 112 RGBA8 surface, 64 native input events, 50 million guest instructions and 30 seconds per run. Reject missing or extra imports, unknown instruction words, out-of-range buffers, exhausted budgets and surviving windows after close. Keep both recorders outside the browser bundle.

## Acceptance

1. Use two controlled interactive desktops. Record source revision, toolchains, OS builds, architecture, executable SHA-256, declared entry offset and observed first PC. Record virtualization disabled on the physical Windows x64 test host independently. A hosted Windows CI job cannot attest this condition.
2. Feed the scripted clicks and keystrokes from `gate.py` through each platform's real input queue. Wait for native dispatch and paint completion between actions. Never call the guest handlers directly. Filter unrelated system messages while retaining raw local diagnostic evidence. Exercise open, field focus, type 42, Backspace, type 3, increment to 44, redraw and close.
3. Capture the presented client area, excluding native window decorations. Require opaque pixels, a fixed scale, original bitmap text and stable caret rendering. Normalize to 192 × 112 RGBA8 in row-major order before hashing. Keep per-event state and frame digests. A forced redraw must reproduce the previous image.
4. Independently review both recorders, their build identity and platform evidence. Pass the trusted build digest and linked entry offset separately to `compare`. Compare the full event sequence and every presented frame. Reject any missing event, divergence, residual frame after close or unsupported operation. Preserve the first failing observation.
5. After the fixed sequence, add reproducible seeded pointer and text traces plus close and reopen. Keep the broader application gate open until real traces and the hardware record exist.

Run `python -m unittest test_interactive_gate` from the root. These synthetic positive and negative cases test the cross-host comparator only. A fabricated log can be internally consistent. Never use these tests as platform evidence. Removing this directory and that test rolls back the proposal without changing any deployed or stored state.

## Source portability control

The Windows control compiles `window_win32.c` and the shared `meter.h` into a new x64 PE. It never executes the Mac file. The two jobs record distinct SHA-256 identities and compare all nine event and focus records and all eight 192 × 112 client captures. Each automated run delivers fixed messages with the native event queue. Windows forces WM_PAINT and captures the client drawing through WM_PRINTCLIENT. The comparison normalizes the opaque Windows BGRX buffer to RGBA8 and checks every byte. A failed comparison blocks the control.

On a Windows x64 developer shell with Clang and the Windows SDK, run

```powershell
clang -std=c11 -D_CRT_SECURE_NO_WARNINGS window_win32.c -o "$env:TEMP/OrbitMeter.exe" -luser32 -lgdi32
& "$env:TEMP/OrbitMeter.exe"
```

The separate Windows program provides a known-good host comparison for later work. It cannot satisfy the identical-binary acceptance gate above. Neither program is in the browser distribution.

## Fixed ARM64 entry experiment

The [entry workflow](../../.github/workflows/guest.yml) builds a separate, tightly bounded original application. The earlier source-portability control remains independent. This experiment never accepts an external program, user-supplied file, launch argument or network client.

1. On an ARM64 Mac, the dependency-free Rust emitter in `guest/` writes the fixed instruction sequence in `guest/src/program.rs`. Clang links the guest main and four native bridge functions into one Mach-O. AppKit receives the fixed input sequence. The native check compares the observed main address with LC_MAIN and captures the client view.
2. On Windows x64 the build verifies the native job’s SHA-256 before embedding the same linked file in a separate Win32 host PE as data. The Rust interpreter starts at the declared entry file offset. It checks the main symbol, recognizes only the exact reviewed instructions and resolves BL calls exclusively to the four expected symbol targets. It rejects any other sequence before calling the host. There is no general loader, executable mapping or JIT.
3. The guest holds field and focus state in registers. It handles pointer hit tests, editing, incrementing, glyph selection and the display list. The adapter creates a window, receives raw client coordinates and digit or editing events, presents bounded literal rectangles, and closes. The host rasterizes the rectangles. This interface replaces the platform-dependent bridge at its four call boundaries. It does not emulate arbitrary system APIs, Objective-C or AppKit on Windows.
4. The candidate must match the exact linked file, entry offset, each delivered event, focus and field state, and all eight client captures. The run stops on unexpected inputs, invalid bridge calls or instruction budget exhaustion. The interpreter uses at most 50,000 steps and accepts nine specific events. Its stack model handles only the four fixed register pairs. The workflow limits the build artifact to one MiB and each recording job step to one minute.

Run `cargo test --locked --offline --manifest-path guest/Cargo.toml` here for host-independent validation. A passing local test does not establish a native result. The controlled host uses scripted input in native windows, not physical peripherals. The broader #10 goal still requires seeded interactions, a physical Windows host with virtualization disabled and further application coverage. The browser product is unchanged. To roll back the experiment revert its PR while retaining the separate portability control.
