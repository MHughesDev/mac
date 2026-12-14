#!/bin/sh
# Runs once as root at the installed macOS's first boot (launched by dev.devicelab.firstboot): installs the
# DeviceLab guest agent, puts the token in place and removes the staged files and the launch daemon.
set -eu

STAGE=/Library/DeviceLab
DIR="/Library/Application Support/DeviceLab"

installer -pkg "$STAGE/DeviceLabGuestAgent.pkg" -target /
install -d -m 0700 -o root -g wheel "$DIR"
install -m 0600 -o root -g wheel "$STAGE/guest-token" "$DIR/guest-token"
if [ -f "$STAGE/guest-dialout" ]; then
	install -m 0644 -o root -g wheel "$STAGE/guest-dialout" "$DIR/guest-dialout"
fi
rm -rf "$STAGE"
rm -f /Library/LaunchDaemons/dev.devicelab.firstboot.plist
launchctl bootout system/dev.devicelab.firstboot 2>/dev/null || true
