#!/usr/bin/env bash
# The release's asset names, in one place (the README documents them; DeviceLab pins them by URL and sha256).
#
#   packaging/release-assets.sh names VERSION AGENT_VERSION   print the expected names, one per line
#   packaging/release-assets.sh check DIR VERSION AGENT_VERSION
#                                    fail unless DIR holds exactly those files and SHA256SUMS, and SHA256SUMS verifies
#
# The installers are named  macOS-Emulator-<version>-<os>-<arch>.<ext>:
#   windows-x64-setup.exe, linux-x64.AppImage, linux-x64.deb, macos-x64.dmg (Intel, with QEMU), macos-arm64.dmg
# and the guest agent  devicelab-guest-agent-<agent version>-macos-universal.pkg  (its version is agent/VERSION).
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

names() {
  local v="$1" a="$2"
  printf '%s\n' \
    "macOS-Emulator-$v-windows-x64-setup.exe" \
    "macOS-Emulator-$v-linux-x64.AppImage" \
    "macOS-Emulator-$v-linux-x64.deb" \
    "macOS-Emulator-$v-macos-x64.dmg" \
    "macOS-Emulator-$v-macos-arm64.dmg" \
    "devicelab-guest-agent-$a-macos-universal.pkg"
}

case "${1:-}" in
  names) names "${2:?VERSION}" "${3:?AGENT_VERSION}" ;;
  check)
    dir="${2:?DIR}"; v="${3:?VERSION}"; a="${4:?AGENT_VERSION}"
    want="$( (names "$v" "$a"; echo SHA256SUMS) | LC_ALL=C sort)"
    have="$(cd "$dir" && find . -maxdepth 1 -type f -printf '%f\n' | LC_ALL=C sort)"
    if [ "$want" != "$have" ]; then
      echo "the release files are not the expected set:" >&2
      diff <(echo "$want") <(echo "$have") >&2 || true
      exit 1
    fi
    for f in $(names "$v" "$a"); do
      [ -s "$dir/$f" ] || { echo "$f is empty" >&2; exit 1; }
    done
    "$HERE/checksums.sh" "$dir" --verify
    ;;
  *) echo "usage: release-assets.sh names|check ..." >&2; exit 2 ;;
esac
