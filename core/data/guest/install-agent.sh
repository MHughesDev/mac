#!/bin/sh
# Installs the DeviceLab guest agent from this disk, by hand (the manual fallback).
#
#   sudo sh /Volumes/DEVICELAB/install-agent.sh
#
# It installs the agent package and puts the device's token where the agent reads it.
set -eu

if [ "$(id -u)" -ne 0 ]; then
	echo "Run this as root: sudo sh $0" >&2
	exit 1
fi
HERE="$(cd "$(dirname "$0")" && pwd)"
PKG="$HERE/DeviceLabGuestAgent.pkg"
TOKEN="$HERE/guest-token"
DIR="/Library/Application Support/DeviceLab"

if [ ! -f "$TOKEN" ]; then
	echo "guest-token is missing from $HERE" >&2
	exit 1
fi
if [ -f "$PKG" ]; then
	installer -pkg "$PKG" -target /
else
	echo "DeviceLabGuestAgent.pkg is not on this disk; installing the token only." >&2
fi
install -d -m 0700 -o root -g wheel "$DIR"
install -m 0600 -o root -g wheel "$TOKEN" "$DIR/guest-token"
# Where the agent dials out to (QEMU relays it to DeviceLab); not a secret.
if [ -f "$HERE/guest-dialout" ]; then
	install -m 0644 -o root -g wheel "$HERE/guest-dialout" "$DIR/guest-dialout"
fi
echo "The DeviceLab guest agent is set up."
