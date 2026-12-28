#!/usr/bin/env python3
"""Runs an installed `macos-emulator` the way DeviceLab does and checks that it starts.

    smoke_headless.py PATH_TO_macos-emulator --version X.Y.Z [--no-start]

1. `--protocols` prints one JSON line naming devicelab-emu/1 and the expected version.
2. Unless --no-start: `--headless` with a token in the environment, a scratch data directory, and a PATH with no
   QEMU on it and MACOS_EMULATOR_QEMU_DIR unset. It can only start if it found the QEMU (and firmware) that
   came with the installation. It must print its ready line, then exit 0 when its standard input closes.
   --no-start is for builds that carry no QEMU (Apple silicon uses the Virtualization framework instead).
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
from pathlib import Path


def check_windows_runtime(exe: str) -> None:
    """The CI runner has Visual Studio, so startup alone can hide a missing DLL on a clean PC."""
    vswhere = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio/Installer/vswhere.exe"
    tools = subprocess.check_output(
        [vswhere, "-latest", "-products", "*", "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
         "-find", r"VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe"],
        text=True,
    ).splitlines()
    if not tools:
        raise SystemExit("Cannot verify the Windows sidecar: dumpbin.exe was not found")
    output = subprocess.check_output([tools[0], "/nologo", "/dependents", exe], text=True)
    imports = re.findall(r"(?m)^\s*([\w.-]+\.dll)\s*$", output.lower())
    if "kernel32.dll" not in imports:
        raise SystemExit("Cannot verify the Windows sidecar: no recognizable PE import table")
    runtime = [dll for dll in imports if re.match(r"(vcruntime|msvcp|concrt|vcomp)\d", dll)]
    if runtime:
        raise SystemExit(f"Windows sidecar needs the Visual C++ Redistributable: {', '.join(runtime)}")
    print("Windows sidecar PE imports OK")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("exe")
    ap.add_argument("--version", required=True)
    ap.add_argument("--no-start", action="store_true")
    args = ap.parse_args()

    if os.name == "nt" and os.environ.get("GITHUB_ACTIONS") == "true":
        check_windows_runtime(args.exe)

    out = subprocess.run([args.exe, "--protocols"], capture_output=True, text=True, timeout=60)
    print(out.stdout.strip())
    assert out.returncode == 0, f"--protocols exited {out.returncode}: {out.stderr}"
    info = json.loads(out.stdout.strip().splitlines()[-1])
    assert info["name"] == "macos-emulator", info
    assert info["protocols"] == ["devicelab-emu/1"], info
    assert info["version"] == args.version, f"version {info['version']} != {args.version}"
    if args.no_start:
        return 0

    env = {k: v for k, v in os.environ.items() if not k.startswith("MACOS_EMULATOR_")}
    env["DEVICELAB_EMU_TOKEN"] = "smoke-test-token-0123456789abcdef"
    # No QEMU from the PATH: only the bundled one can satisfy the start.
    keep = os.pathsep.join(
        d for d in env.get("PATH", "").split(os.pathsep)
        if d and not os.path.isfile(os.path.join(d, "qemu-system-x86_64" + (".exe" if os.name == "nt" else "")))
    )
    env["PATH"] = keep
    if shutil.which("qemu-system-x86_64", path=keep):
        print("warning: a QEMU is still on PATH", file=sys.stderr)
    data = tempfile.mkdtemp(prefix="macos-emulator-smoke-")
    proc = subprocess.Popen(
        [args.exe, "--headless", "--data-dir", data],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env, text=True,
    )
    errors: list[str] = []
    threading.Thread(target=lambda: errors.extend(proc.stderr), daemon=True).start()
    timer = threading.Timer(90, proc.kill)
    timer.start()
    try:
        line = proc.stdout.readline()
        print("ready line:", line.strip())
        if not line:
            proc.wait(timeout=10)
            raise SystemExit(f"no ready line; exit {proc.returncode}; stderr:\n{''.join(errors)}")
        ready = json.loads(line)
        assert ready["protocol"] == "devicelab-emu/1" and ready["host"] == "127.0.0.1" and ready["port"] > 0, ready
        proc.stdin.close()
        code = proc.wait(timeout=60)
        assert code == 0, f"exit {code} after standard input closed; stderr:\n{''.join(errors)}"
    finally:
        timer.cancel()
        if proc.poll() is None:
            proc.kill()
        shutil.rmtree(data, ignore_errors=True)
    print("headless start OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
