#!/bin/sh
# Stages the DeviceLab guest agent so that the installed macOS installs it by itself at its first boot.
#
# Run it once from the macOS installer, after "Installing macOS" has finished and before the first restart:
# Utilities > Terminal, then
#
#   sh /Volumes/DEVICELAB/stage-for-first-boot.sh
#
# It copies the agent package, the token and a launch daemon onto the new system's data volume. The launch daemon
# installs the package at the first boot, puts the token in place and removes itself.
set -eu

HERE="$(cd "$(dirname "$0")" && pwd)"
for f in DeviceLabGuestAgent.pkg guest-token first-boot.sh dev.devicelab.firstboot.plist; do
	if [ ! -f "$HERE/$f" ]; then
		echo "$f is missing from $HERE" >&2
		exit 1
	fi
done

# The new system's data volume may not be mounted yet. The installer names it "Macintosh HD - Data" unless you
# renamed the disk; if yours has another name, mount it in Disk Utility first.
for name in "Macintosh HD - Data" "macOS - Data"; do
	diskutil mount "$name" >/dev/null 2>&1 || true
done

staged=0
for vol in /Volumes/*; do
	[ -d "$vol/Library/LaunchDaemons" ] || continue
	[ "$vol" = "$(dirname "$HERE")" ] && continue
	[ -w "$vol/Library/LaunchDaemons" ] || continue
	dir="$vol/Library/DeviceLab"
	mkdir -p "$dir"
	chmod 700 "$dir"
	cp "$HERE/DeviceLabGuestAgent.pkg" "$dir/DeviceLabGuestAgent.pkg"
	cp "$HERE/guest-token" "$dir/guest-token"
	chmod 600 "$dir/guest-token"
	[ -f "$HERE/guest-dialout" ] && cp "$HERE/guest-dialout" "$dir/guest-dialout"
	cp "$HERE/first-boot.sh" "$dir/first-boot.sh"
	chmod 700 "$dir/first-boot.sh"
	cp "$HERE/dev.devicelab.firstboot.plist" "$vol/Library/LaunchDaemons/dev.devicelab.firstboot.plist"
	chmod 644 "$vol/Library/LaunchDaemons/dev.devicelab.firstboot.plist"
	echo "Staged the agent on $vol"
	staged=$((staged + 1))
done
if [ "$staged" -eq 0 ]; then
	echo "No installed macOS volume was found. Finish the installation first, or use install-agent.command after the first start." >&2
	exit 1
fi
echo "Done. Close Terminal and restart; the agent installs itself at the first boot."
