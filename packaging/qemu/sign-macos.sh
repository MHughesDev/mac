#!/usr/bin/env bash
# Signs the staged QEMU (programs and libraries) with a Developer ID Application identity and the hardened runtime,
# so the dmg that carries it can be notarized. Runs only in the release workflow, when the signing secrets exist.
#
#   packaging/qemu/sign-macos.sh "Developer ID Application: Name (TEAMID)" app/src-tauri/stage/qemu
set -euo pipefail
identity="${1:?identity}"; stage="${2:?stage dir}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
for lib in "$stage"/lib/*.dylib; do
  codesign --force --options runtime --timestamp --sign "$identity" "$lib"
done
for exe in "$stage"/bin/*; do
  codesign --force --options runtime --timestamp --entitlements "$here/hvf.entitlements" --sign "$identity" "$exe"
done
codesign --verify --strict --verbose=2 "$stage"/bin/* "$stage"/lib/*.dylib
