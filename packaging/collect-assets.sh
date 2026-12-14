#!/usr/bin/env bash
# Copies the installer Tauri built to its release name.
#
#   packaging/collect-assets.sh KIND VERSION OUT_DIR
#
# KIND: windows-x64 | linux-x64 | macos-x64 | macos-arm64. Reads target/release/bundle/ (BUNDLE_DIR overrides it, relative to the repository).
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
kind="${1:?KIND}"; v="${2:?VERSION}"; out="${3:?OUT_DIR}"
b="$ROOT/${BUNDLE_DIR:-target/release/bundle}"
mkdir -p "$out"
one() { # one GLOB DEST: exactly one file must match
  local matches=()
  while IFS= read -r f; do matches+=("$f"); done < <(compgen -G "$1" || true)
  [ "${#matches[@]}" -eq 1 ] || { echo "expected one file matching $1, found ${#matches[@]}: ${matches[*]:-}" >&2; exit 1; }
  cp "${matches[0]}" "$out/$2"
  echo "$2  <-  ${matches[0]}"
}
case "$kind" in
  windows-x64) one "$b/nsis/*-setup.exe" "macOS-Emulator-$v-windows-x64-setup.exe" ;;
  linux-x64)
    one "$b/appimage/*.AppImage" "macOS-Emulator-$v-linux-x64.AppImage"
    one "$b/deb/*.deb" "macOS-Emulator-$v-linux-x64.deb" ;;
  macos-x64) one "$b/dmg/*.dmg" "macOS-Emulator-$v-macos-x64.dmg" ;;
  macos-arm64) one "$b/dmg/*.dmg" "macOS-Emulator-$v-macos-arm64.dmg" ;;
  *) echo "unknown kind $kind" >&2; exit 2 ;;
esac
