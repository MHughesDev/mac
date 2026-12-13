"""Local host integration for Orbit clients. No network service."""
import platform
import subprocess
from pathlib import Path


class HostError(RuntimeError):
    pass


def run(*argv, timeout=30):
    try:
        return subprocess.run(argv, capture_output=True, text=True,
                              check=True, timeout=timeout).stdout.strip()
    except subprocess.CalledProcessError as exc:
        raise HostError(exc.stderr.strip() or f"{argv[0]} failed") from exc
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise HostError(str(exc)) from exc


def developer_dir():
    if platform.system() != "Darwin":
        raise HostError("Simulator needs a Mac with Xcode. Use the browser workspace on this computer.")
    try:
        simctl = Path(run("/usr/bin/xcrun", "--find", "simctl"))
    except HostError as exc:
        raise HostError("Select a full Xcode installation and finish first launch in Xcode.") from exc
    directory = simctl.parents[2]
    if not (directory / "Applications/Simulator.app").is_dir():
        raise HostError("Simulator is missing from the selected Xcode installation.")
    return directory
