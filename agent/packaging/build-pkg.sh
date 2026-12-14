#!/bin/sh
# Builds the DeviceLab macOS guest agent installer package: the root daemon
# (LaunchDaemon) and the per-user session helper (LaunchAgent).
#
#   agent/packaging/build-pkg.sh [VERSION]      (default: agent/VERSION)
#
# Output (in agent/out/):
#   devicelab-macos-guest-agent-$VERSION.pkg
#   devicelab-macos-guest-agent-$VERSION.pkg.sha256
#
# The release workflow (.github/workflows/agent-release.yml) runs this, checks
# the result with verify-pkg.py and attaches both files to the GitHub release
# agent-v$VERSION. DeviceLab pins the .pkg by url and sha256 in its apple_vz
# components.json.
#
# Signing is optional and parameterised; no secrets live in this repository.
# Identities and the notary profile come from the build machine's keychain:
#   CODESIGN_IDENTITY   "Developer ID Application: ..."  signs both binaries (hardened runtime)
#   INSTALLER_IDENTITY  "Developer ID Installer: ..."    signs the .pkg
#   NOTARY_PROFILE      a `xcrun notarytool store-credentials` profile name; notarizes and staples
#   KEYCHAIN            optional keychain to look the identities up in (CI uses a temporary one)
# Unset, the package is built unsigned (fine for local testing in a VM).
set -eu

if [ "$(uname -s)" != Darwin ]; then
	echo "build-pkg.sh needs macOS (swift, pkgbuild, productbuild)" >&2
	exit 1
fi

HERE="$(cd "$(dirname "$0")" && pwd)"
AGENT="$(cd "$HERE/.." && pwd)"
IDENTIFIER=dev.devicelab.guest-agent
FILE_VERSION="$(tr -d '[:space:]' < "$AGENT/VERSION")"
SOURCE_VERSION="$(sed -n 's/.*static let version = "\(.*\)".*/\1/p' "$AGENT/Sources/DeviceLabGuestAgent/Health.swift")"
VERSION="${1:-${VERSION:-$FILE_VERSION}}"
if [ "$VERSION" != "$FILE_VERSION" ]; then
	echo "version $VERSION but agent/VERSION is $FILE_VERSION; bump agent/VERSION first" >&2
	exit 1
fi
if [ "$SOURCE_VERSION" != "$FILE_VERSION" ]; then
	echo "agent/VERSION is $FILE_VERSION but AgentInfo.version (Health.swift) is $SOURCE_VERSION; bump both" >&2
	exit 1
fi

ARCH=arm64 # DeviceLab macOS VMs run on Apple silicon only
NAME="devicelab-macos-guest-agent-$VERSION"
OUT="$AGENT/out"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

HELPER_IDENTIFIER=dev.devicelab.guest-session
swift build --package-path "$AGENT" -c release --arch "$ARCH" --product devicelab-guest-agent
swift build --package-path "$AGENT" -c release --arch "$ARCH" --product devicelab-guest-session
BIN_DIR="$(swift build --package-path "$AGENT" -c release --arch "$ARCH" --show-bin-path)"

ROOT="$WORK/root"
LIBEXEC="$ROOT/usr/local/libexec/devicelab"
install -d -m 0755 "$LIBEXEC" "$ROOT/Library/LaunchDaemons" "$ROOT/Library/LaunchAgents"
install -m 0755 "$BIN_DIR/devicelab-guest-agent" "$LIBEXEC/devicelab-guest-agent"
install -m 0755 "$BIN_DIR/devicelab-guest-session" "$LIBEXEC/devicelab-guest-session"
install -m 0644 "$HERE/dev.devicelab.guest-agent.plist" "$ROOT/Library/LaunchDaemons/$IDENTIFIER.plist"
install -m 0644 "$HERE/$HELPER_IDENTIFIER.plist" "$ROOT/Library/LaunchAgents/$HELPER_IDENTIFIER.plist"
plutil -lint "$ROOT/Library/LaunchDaemons/$IDENTIFIER.plist" "$ROOT/Library/LaunchAgents/$HELPER_IDENTIFIER.plist"

set --
if [ -n "${KEYCHAIN:-}" ]; then
	set -- --keychain "$KEYCHAIN"
fi
if [ -n "${CODESIGN_IDENTITY:-}" ]; then
	codesign --force --options runtime --timestamp --identifier "$IDENTIFIER" \
		--sign "$CODESIGN_IDENTITY" "$@" "$LIBEXEC/devicelab-guest-agent"
	codesign --force --options runtime --timestamp --identifier "$HELPER_IDENTIFIER" \
		--sign "$CODESIGN_IDENTITY" "$@" "$LIBEXEC/devicelab-guest-session"
fi

pkgbuild --root "$ROOT" --scripts "$HERE/scripts" --identifier "$IDENTIFIER" \
	--version "$VERSION" --install-location / --ownership recommended "$WORK/component.pkg"

mkdir -p "$OUT"
PKG="$OUT/$NAME.pkg"
if [ -n "${INSTALLER_IDENTITY:-}" ]; then
	productbuild --package "$WORK/component.pkg" --sign "$INSTALLER_IDENTITY" "$@" "$PKG"
else
	productbuild --package "$WORK/component.pkg" "$PKG"
fi

if [ -n "${NOTARY_PROFILE:-}" ]; then
	xcrun notarytool submit "$PKG" --keychain-profile "$NOTARY_PROFILE" "$@" --wait
	xcrun stapler staple "$PKG"
fi

rm -f "$PKG.sha256"
(cd "$OUT" && shasum -a 256 "$NAME.pkg" > "$NAME.pkg.sha256")
cat "$OUT/$NAME.pkg.sha256"
