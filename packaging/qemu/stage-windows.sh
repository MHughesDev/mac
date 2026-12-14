#!/usr/bin/env bash
# Stages the pinned QEMU for Windows: Stefan Weil's installer, unpacked (never run) and trimmed to the two programs
# macOS Emulator uses, with their DLLs, the firmware, the licences and the source pointer.
#
#   packaging/qemu/stage-windows.sh OUT_DIR
#
# OUT_DIR gets qemu-system-x86_64.exe, qemu-img.exe and their DLLs directly in it, share/, licenses/, SOURCE.txt.
# Run it in Git Bash (the Windows runners have it) with 7-Zip on PATH.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

OUT="${1:?usage: stage-windows.sh OUT_DIR}"
SEVENZIP="${SEVENZIP:-7z}"
command -v "$SEVENZIP" >/dev/null 2>&1 || SEVENZIP="/c/Program Files/7-Zip/7z.exe"
[ -x "$SEVENZIP" ] || command -v "$SEVENZIP" >/dev/null 2>&1 || die "7-Zip not found (set SEVENZIP)"

installer="$(download_dir)/$(basename "$QEMU_WINDOWS_URL")"
fetch_pinned "$QEMU_WINDOWS_URL" "$QEMU_WINDOWS_SHA256" "$installer"

rm -rf "$OUT"
mkdir -p "$OUT"
"$SEVENZIP" x -y -o"$(native_path "$OUT")" "$(native_path "$installer")" >/dev/null
# What the NSIS installer keeps for itself, and the other architectures' programs.
rm -rf "$OUT/\$PLUGINSDIR" "$OUT/\$R0" "$OUT/Uninstall.exe" "$OUT/qemu-uninstall.exe"
find "$OUT" -maxdepth 1 -name 'qemu-system-*.exe' ! -name 'qemu-system-x86_64.exe' -delete
find "$OUT" -maxdepth 1 -name '*.exe' ! -name 'qemu-system-x86_64.exe' ! -name 'qemu-img.exe' -delete
rm -rf "$OUT/share/doc" "$OUT/share/man" "$OUT/share/locale" "$OUT/share/icons" "$OUT/share/applications"
prune_share "$OUT/share"
# Removing GUI-only DLLs is not safe to guess: QEMU's own DLLs are linked at load time. Keep them all.

# This installer ships the x86 UEFI image but not its variables template (edk2-i386-vars.fd, which the core copies
# per device); the pinned source release has it.
if [ ! -f "$OUT/share/edk2-i386-vars.fd" ]; then
  tarball="$(fetch_source)"
  tmp="$(mktemp -d)"
  untar -xJf "$tarball" -C "$tmp" --strip-components=2 "qemu-$QEMU_VERSION/pc-bios/edk2-i386-vars.fd.bz2" \
    || die "edk2-i386-vars.fd.bz2 is not in the QEMU $QEMU_VERSION source"
  bunzip "$tmp/edk2-i386-vars.fd.bz2" "$OUT/share/edk2-i386-vars.fd"
  rm -rf "$tmp"
fi
[ -f "$OUT/share/edk2-x86_64-code.fd" ] || die "the installer has no edk2-x86_64-code.fd"

got="$("$OUT/qemu-img.exe" --version | head -1)"
echo "$got"
case "$got" in
  *"version $QEMU_WINDOWS_VERSION"*) ;;
  *) die "the installer holds a different QEMU than pinned ($QEMU_WINDOWS_VERSION): $got" ;;
esac
# QEMU 7.1 added AF_UNIX on Windows, which the core's QMP channel needs.
major="${QEMU_WINDOWS_VERSION%%.*}"; rest="${QEMU_WINDOWS_VERSION#*.}"; minor="${rest%%.*}"
if [ "$major" -lt 7 ] || { [ "$major" -eq 7 ] && [ "$minor" -lt 1 ]; }; then die "QEMU $QEMU_WINDOWS_VERSION is older than 7.1"; fi

write_notices "$OUT"
cat >> "$OUT/SOURCE.txt" <<NOTICE
How this build was made
-----------------------
These programs are Stefan Weil's QEMU for Windows build ($QEMU_WINDOWS_URL, sha256 $QEMU_WINDOWS_SHA256),
QEMU $QEMU_WINDOWS_VERSION, a development snapshot built from QEMU git commit $QEMU_WINDOWS_SOURCE_COMMIT
(https://gitlab.com/qemu-project/qemu/-/commit/$QEMU_WINDOWS_SOURCE_COMMIT). The licence texts above are those of the
QEMU $QEMU_VERSION release, which this snapshot shares. The installer was unpacked and trimmed by packaging/qemu/stage-windows.sh in https://github.com/MHughesDev/mac. Its build recipe and
the source of its DLLs are at https://qemu.weilnetz.de/ (and https://github.com/stweil/qemu). The DLLs beside the
programs are MinGW-w64 builds of glib, pixman, libslirp and similar libraries under the LGPL, MIT and BSD licences.
NOTICE
