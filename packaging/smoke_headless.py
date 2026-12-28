#!/usr/bin/env python3
"""Check the installed command without creating a guest or using a developer's QEMU.

Use --no-start only for a declaration check on a host that cannot run the backend.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
from pathlib import Path
from typing import BinaryIO

PROTOCOL = "devicelab-emu/1"
TOKEN_ENV = "DEVICELAB_EMU_TOKEN"
MAX_MESSAGE = 4 * 1024 * 1024


class SmokeFailure(Exception):
    """Only static diagnostics go to CI. Never include a reply or the launch token."""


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


def read_message(stream: BinaryIO) -> dict:
    line = stream.readline(MAX_MESSAGE + 2)
    if len(line) > MAX_MESSAGE + 1 or not line.endswith(b"\n"):
        raise SmokeFailure("Missing, incomplete or oversized protocol line")
    try:
        message = json.loads(line.decode("utf-8"))
    except (ValueError, RecursionError):
        raise SmokeFailure("Invalid JSON in protocol line") from None
    if not isinstance(message, dict):
        raise SmokeFailure("Expected a protocol object")
    return message


def ready_port(ready: dict) -> int:
    port = ready.get("port")
    if ready.get("host") != "127.0.0.1" or ready.get("protocol") != PROTOCOL:
        raise SmokeFailure("Wrong protocol or non-loopback ready address")
    if type(port) is not int or not 1 <= port <= 65535:
        raise SmokeFailure("Invalid ready port")
    return port


def request(stream: BinaryIO, number: int, method: str, params: dict, *, refused=False) -> dict:
    payload = {"id": number, "method": method, "params": params}
    stream.write(json.dumps(payload).encode() + b"\n")
    stream.flush()
    reply = read_message(stream)
    if type(reply.get("id")) is not int or reply["id"] != number:
        raise SmokeFailure("Reply has the wrong request ID")
    if refused:
        error = reply.get("error")
        if "result" in reply or not isinstance(error, dict) or error.get("code") != "unauthorized":
            raise SmokeFailure("A wrong token must be rejected as unauthorized")
        if stream.read(1) != b"":
            raise SmokeFailure("The refused connection was not closed")
        return {}
    if "error" in reply or not isinstance(reply.get("result"), dict):
        raise SmokeFailure(f"{method} did not return a successful result")
    return reply["result"]


def check_hello(result: dict, version: str, expected_backend: str | None = None) -> str:
    product = result.get("emulator")
    if (result.get("protocol") != PROTOCOL or not isinstance(product, dict)
            or product.get("name") != "macos-emulator" or product.get("version") != version):
        raise SmokeFailure("Live emulator identity disagrees with --protocols")
    backend = product.get("backend")
    if backend not in ("qemu", "vz") or (expected_backend and backend != expected_backend):
        raise SmokeFailure("Unexpected Mac backend")
    arch, screen = ("arm64", "frames") if backend == "vz" else ("x86_64", "rfb")
    images = result.get("images")
    if not isinstance(images, list) or not images:
        raise SmokeFailure("No macOS images in live catalog")
    for image in images:
        system = image.get("os") if isinstance(image, dict) else None
        if not isinstance(system, dict) or system.get("family") != "macos" or image.get("arch") != arch:
            raise SmokeFailure("Wrong image family or architecture")
    screens = result.get("screens")
    if not isinstance(screens, list) or screen not in screens:
        raise SmokeFailure("Expected display transport is missing")
    return backend


def check_control(port: int, token: str, version: str, *, shutdown: bool, expected_backend: str | None) -> None:
    address = ("127.0.0.1", port)
    # A failed hello must close only its own connection, leaving the server usable.
    with socket.create_connection(address, timeout=10) as conn, conn.makefile("rwb") as stream:
        request(stream, 1, "hello", {"protocol": PROTOCOL, "token": secrets.token_urlsafe(32)}, refused=True)

    backend = None
    for reconnect in (False, True):
        with socket.create_connection(address, timeout=10) as conn, conn.makefile("rwb") as stream:
            hello = request(stream, 1, "hello", {"protocol": PROTOCOL, "token": token})
            current = check_hello(hello, version, expected_backend)
            if reconnect and current != backend:
                raise SmokeFailure("Backend changed on reconnect")
            backend = current
            if request(stream, 2, "list", {}).get("devices") != []:
                raise SmokeFailure("Expected an empty private device list")
            if reconnect and shutdown:
                request(stream, 3, "shutdown", {})


def check_launch(exe: str, version: str, env: dict[str, str], *, token_file: bool,
                 expected_backend: str | None) -> None:
    token = secrets.token_urlsafe(32)
    mode = "token file / shutdown" if token_file else "environment / stdin EOF"
    with tempfile.TemporaryDirectory(prefix="macos-emulator-smoke-") as tmp, tempfile.TemporaryFile() as log:
        root = Path(tmp)
        args = [exe, "--headless", "--data-dir", str(root / "devices")]
        if token_file:
            key = root / "control.token"
            with os.fdopen(os.open(key, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w", encoding="ascii") as f:
                f.write(token)
            args.extend(["--token-file", str(key)])
        else:
            env = {**env, TOKEN_ENV: token}
        with subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log, env=env) as proc:
            timer = threading.Timer(90, proc.kill)
            timer.start()
            try:
                port = ready_port(read_message(proc.stdout))
                if token_file:
                    key.unlink()
                check_control(port, token, version, shutdown=token_file, expected_backend=expected_backend)
                # Keep stdin open for the explicit shutdown so EOF cannot hide a broken method.
                if not token_file:
                    proc.stdin.close()
                if proc.wait(timeout=30) != 0:
                    raise SmokeFailure(f"Nonzero exit after {mode}")
                log.seek(0)
                for stream in (log, proc.stdout):
                    diagnostics = stream.read(MAX_MESSAGE + 1)
                    if len(diagnostics) > MAX_MESSAGE or token.encode() in diagnostics:
                        raise SmokeFailure("Excessive output or control token in child log")
            finally:
                timer.cancel()
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=10)
    print(f"Headless authentication, catalog, empty list and reconnect passed ({mode})")


def check_vz_helper(helper: Path, env: dict[str, str]) -> bool:
    """Use the helper shipped beside the installed CLI, even on runners without virtualization."""
    def invoke(arg: str) -> bytes:
        with tempfile.TemporaryFile() as output:
            result = subprocess.run([str(helper), arg], stdin=subprocess.DEVNULL, stdout=output,
                                    stderr=subprocess.DEVNULL, env=env, timeout=30)
            output.seek(0)
            data = output.read(65537)
            if result.returncode or not data or len(data) > 65536:
                raise SmokeFailure("Installed vz-helper did not respond normally")
            return data

    version = invoke("--version").strip()
    try:
        probe = json.loads(invoke("probe").decode("utf-8"))
    except (ValueError, RecursionError):
        raise SmokeFailure("Invalid vz-helper probe JSON") from None
    if (not version or not isinstance(probe, dict) or not isinstance(probe.get("version"), str)
            or probe["version"].encode("utf-8") != version or probe.get("arm64") is not True
            or type(probe.get("virtualization")) is not bool or type(probe.get("save_restore")) is not bool):
        raise SmokeFailure("Inconsistent or incomplete vz-helper probe")
    return probe["virtualization"]


def check_vz_refusal(exe: str, env: dict[str, str]) -> None:
    """A host without virtualization must fail before emitting a ready line."""
    token = secrets.token_urlsafe(32)
    with tempfile.TemporaryDirectory(prefix="macos-emulator-probe-") as tmp, tempfile.TemporaryFile() as log:
        result = subprocess.run([exe, "--headless", "--data-dir", tmp], stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=log, env={**env, TOKEN_ENV: token}, timeout=45)
        log.seek(0)
        diagnostics = log.read(65537)
        if (result.returncode != 1 or result.stdout or len(diagnostics) > 65536 or token.encode() in diagnostics
                or b"Virtualization framework is not available" not in diagnostics):
            raise SmokeFailure("Expected the installed CLI to report unavailable virtualization before startup")
    print("Host lacks virtualization. Helper probe and CLI refusal passed. No live control session.")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("exe")
    ap.add_argument("--version", required=True)
    mode = ap.add_mutually_exclusive_group()
    mode.add_argument("--no-start", action="store_true")
    mode.add_argument("--apple-silicon", action="store_true",
                      help="Check the adjacent vz-helper, then require a working session or explicit host refusal")
    args = ap.parse_args()
    if os.name == "nt" and os.environ.get("GITHUB_ACTIONS") == "true":
        check_windows_runtime(args.exe)

    env = {k: v for k, v in os.environ.items() if not k.startswith("MACOS_EMULATOR_") and k != TOKEN_ENV}
    # Only the installation's own QEMU should be visible to the headless command.
    binary = "qemu-system-x86_64" + (".exe" if os.name == "nt" else "")
    env["PATH"] = os.pathsep.join(
        d for d in env.get("PATH", "").split(os.pathsep) if d and not os.path.isfile(os.path.join(d, binary))
    )
    if shutil.which(binary, path=env["PATH"]):
        raise SmokeFailure("Cannot isolate the bundled QEMU")
    with tempfile.TemporaryFile() as out:
        probe = subprocess.run([args.exe, "--protocols"], stdin=subprocess.DEVNULL, stdout=out,
                               stderr=subprocess.DEVNULL, env=env, timeout=60)
        if probe.returncode != 0:
            raise SmokeFailure("--protocols failed")
        out.seek(0)
        info = read_message(out)
        if (info.get("name") != "macos-emulator" or info.get("protocols") != [PROTOCOL]
                or info.get("version") != args.version or out.read(1)):
            raise SmokeFailure("Unexpected --protocols declaration")
    if args.apple_silicon and not check_vz_helper(Path(args.exe).absolute().with_name("vz-helper"), env):
        check_vz_refusal(args.exe, env)
        return 0
    if args.no_start:
        print("Declaration checked only. No headless session requested.")
    else:
        for token_file in (False, True):
            check_launch(args.exe, args.version, env, token_file=token_file,
                         expected_backend="vz" if args.apple_silicon else None)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except SmokeFailure as error:
        sys.exit(f"Installed emulator check failed. {error}")
    except (OSError, subprocess.SubprocessError) as error:
        sys.exit(f"Installed emulator check failed during process or socket I/O ({type(error).__name__})")
