#!/bin/sh
# Builds the DeviceLab macOS guest agent installer package: the root daemon
# (LaunchDaemon) and the per-user session helper (LaunchAgent).
#
#   agent/packaging/build-pkg.sh [VERSION]      (default: agent/VERSION)
#
# Output (in agent/out/):
#   devicelab-guest-agent-$VERSION-macos-universal.pkg
#   devicelab-guest-agent-$VERSION-macos-universal.pkg.sha256
#
# The binaries are universal (arm64 + x86_64): Apple-silicon VMs (VZ) run the arm64 slice, and macOS guests
# under QEMU (an Intel Mac model) run the x86_64 slice. The script fails if a binary lacks either slice.
#
# The release workflow (.github/workflows/release.yml) runs this, checks the
# result with verify-pkg.py, bundles the .pkg into every installer (the
# emulator installs it into the guests it creates) and attaches it to the
# GitHub release v<release>.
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

NAME="devicelab-guest-agent-$VERSION-macos-universal"
OUT="$AGENT/out"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

HELPER_IDENTIFIER=dev.devicelab.guest-session
swift build --package-path "$AGENT" -c release --arch arm64 --arch x86_64 --product devicelab-guest-agent
swift build --package-path "$AGENT" -c release --arch arm64 --arch x86_64 --product devicelab-guest-session
BIN_DIR="$(swift build --package-path "$AGENT" -c release --arch arm64 --arch x86_64 --show-bin-path)"

# Both slices must be there: a missing one would only show up as a guest that cannot start the agent.
require_universal() {
	archs="$(lipo -archs "$1")"
	case " $archs " in
	*" arm64 "*) ;;
	*) echo "$1 has no arm64 slice (got: $archs)" >&2; exit 1 ;;
	esac
	case " $archs " in
	*" x86_64 "*) ;;
	*) echo "$1 has no x86_64 slice (got: $archs)" >&2; exit 1 ;;
	esac
	echo "$(basename "$1"): $archs"
}
require_universal "$BIN_DIR/devicelab-guest-agent"
require_universal "$BIN_DIR/devicelab-guest-session"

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

# Still both slices after signing.
require_universal "$LIBEXEC/devicelab-guest-agent"
require_universal "$LIBEXEC/devicelab-guest-session"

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
