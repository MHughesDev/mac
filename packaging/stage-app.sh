#!/usr/bin/env bash
# Builds the headless command and puts it where Tauri's bundler looks for the sidecar, so the installer carries it
# next to the window's program (macos-emulator beside macos-emulator-app: DeviceLab's discovery path).
#
#   packaging/stage-app.sh            (from anywhere; builds in release mode; TARGET=<triple> to cross-build)
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
triple="${TARGET:-$(rustc -vV | sed -n 's/^host: //p')}"
release="target/release"
[ -z "${TARGET:-}" ] || release="target/$TARGET/release"
ext=""
case "$triple" in *windows*) ext=".exe" ;; esac
cargo build --release --locked ${TARGET:+--target "$TARGET"} -p macos-emulator-cli --manifest-path "$ROOT/Cargo.toml"
mkdir -p "$ROOT/app/src-tauri/binaries"
cp "$ROOT/$release/macos-emulator$ext" "$ROOT/app/src-tauri/binaries/macos-emulator-$triple$ext"
echo "sidecar: app/src-tauri/binaries/macos-emulator-$triple$ext"
