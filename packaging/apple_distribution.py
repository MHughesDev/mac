#!/usr/bin/env python3
"""Fail closed on requested Apple distribution checks. No credentials are printed."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys

SIGN = ("MACOS_SIGNING_P12", "MACOS_SIGNING_P12_PASSWORD",
        "MACOS_CODESIGN_IDENTITY", "MACOS_INSTALLER_IDENTITY")
NOTARY = ("APPLE_NOTARY_APPLE_ID", "APPLE_NOTARY_TEAM_ID", "APPLE_NOTARY_PASSWORD")


class VerificationError(Exception):
    pass


def distribution_mode(env, require_notarization=False):
    def complete(names):
        present = [name for name in names if env.get(name)]
        if present and len(present) != len(names):
            missing = [name for name in names if name not in present]
            raise VerificationError("Incomplete credential configuration: missing " + ", ".join(missing))
        return bool(present)

    signing = complete(SIGN)
    notarizing = complete(NOTARY)
    if notarizing and not signing:
        raise VerificationError("Notarization requires both Developer ID signing identities.")
    if require_notarization and not notarizing:
        raise VerificationError("Production distribution requires complete signing and notarization credentials.")
    return "notarized" if notarizing else "signed" if signing else "development"


def checked(*args):
    """Check return status and inspect output without publishing raw diagnostics."""
    try:
        result = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                text=True, timeout=120, check=False,
                                env={**os.environ, "LC_ALL": "C"})
    except (OSError, subprocess.TimeoutExpired) as error:
        raise VerificationError(f"{args[0]} could not complete.") from error
    if result.returncode != 0:
        raise VerificationError(f"{args[0]} verification failed (exit {result.returncode}).")
    return result.stdout


def team_for(path):
    details = checked("codesign", "--display", "--verbose=4", str(path))
    if not any(line.startswith("Authority=Developer ID Application:") for line in details.splitlines()):
        raise VerificationError("The application or embedded executable is not Developer ID Application signed.")
    team = re.search(r"(?m)^TeamIdentifier=([A-Z0-9]+)$", details)
    if not team:
        raise VerificationError("Missing signing team identifier.")
    return team.group(1)


def verify_app(app, mode, expected_team=""):
    checked("codesign", "--verify", "--deep", "--strict", str(app))
    team = team_for(app)
    if expected_team and team != expected_team:
        raise VerificationError("Application signing team does not match the notarization team.")
    for name in ("macos-emulator", "macos-emulator-app", "vz-helper"):
        binary = app / "Contents" / "MacOS" / name
        # The virtualization helper only ships in the Apple-silicon build.
        if name == "vz-helper" and not binary.exists():
            continue
        if not binary.is_file():
            raise VerificationError(f"Missing embedded executable: {name}.")
        checked("codesign", "--verify", "--strict", str(binary))
        if team_for(binary) != team:
            raise VerificationError("Embedded executable signing team does not match the application.")
    if mode == "notarized":
        checked("xcrun", "stapler", "validate", str(app))


def verify_pkg(pkg, mode, expected_team=""):
    details = checked("pkgutil", "--check-signature", str(pkg))
    identities = [line for line in details.splitlines() if "Developer ID Installer:" in line]
    if not identities:
        raise VerificationError("The guest package is not Developer ID Installer signed.")
    if expected_team and not any(line.rstrip().endswith(f"({expected_team})") for line in identities):
        raise VerificationError("Package signing team does not match the notarization team.")
    if mode == "notarized":
        checked("xcrun", "stapler", "validate", str(pkg))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    config = sub.add_parser("mode")
    config.add_argument("--require-notarization", action="store_true")
    for command in ("app", "pkg"):
        verify = sub.add_parser(command)
        verify.add_argument("path", type=Path)
        verify.add_argument("--mode", required=True, choices=("signed", "notarized"))
    args = parser.parse_args()
    try:
        if args.command == "mode":
            print(distribution_mode(os.environ, args.require_notarization))
        else:
            expected = os.environ.get("APPLE_NOTARY_TEAM_ID", "")
            if args.mode == "notarized" and not expected:
                raise VerificationError("Notarized verification requires the expected Apple team ID.")
            (verify_app if args.command == "app" else verify_pkg)(args.path, args.mode, expected)
            print(f"Apple {args.command} distribution checks passed ({args.mode}).")
    except VerificationError as error:
        parser.exit(1, f"Apple distribution verification: {error}\n")


if __name__ == "__main__":
    main()
