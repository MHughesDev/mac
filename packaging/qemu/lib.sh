#!/usr/bin/env bash
# Shared helpers for the QEMU staging scripts. Sourced, not run.

QEMU_PACKAGING_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=pins.env
. "$QEMU_PACKAGING_DIR/pins.env"

# A path the Windows programs (7-Zip) understand: C:\... in Git Bash, unchanged elsewhere.
native_path() { if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else echo "$1"; fi; }

# bunzip FILE.bz2 DEST: Python's bz2, because Git Bash on Windows may not have bzip2.
bunzip() { python3 -c 'import bz2,sys,shutil; shutil.copyfileobj(bz2.open(sys.argv[1]), open(sys.argv[2], "wb"))' "$1" "$2"; }

# tar that accepts C:/... paths (GNU tar reads "C:" as a remote host unless told otherwise).
untar() { if tar --version 2>/dev/null | grep -q GNU; then tar --force-local "$@"; else tar "$@"; fi; }

die() { echo "error: $*" >&2; exit 1; }

# sha256 of a file, on Linux, macOS and Git Bash alike.
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

# fetch_pinned URL SHA256 DEST: downloads (unless DEST already matches) and refuses a file with another checksum.
fetch_pinned() {
  local url="$1" want="$2" dest="$3"
  if [ -f "$dest" ] && [ "$(sha256_of "$dest")" = "$want" ]; then return 0; fi
  mkdir -p "$(dirname "$dest")"
  echo "fetching $url"
  curl --fail --silent --show-error --location --retry 5 --retry-delay 5 -o "$dest.part" "$url"
  local got
  got="$(sha256_of "$dest.part")"
  if [ "$got" != "$want" ]; then
    rm -f "$dest.part"
    die "checksum mismatch for $url: expected $want, got $got"
  fi
  mv "$dest.part" "$dest"
}

# Where downloads are kept between runs (CI caches it).
download_dir() {
  local d="${MACOS_EMULATOR_DOWNLOADS:-$QEMU_PACKAGING_DIR/../../target/qemu-downloads}"
  mkdir -p "$d"
  (cd "$d" && pwd)
}

# fetch_source: the pinned QEMU source tarball; prints its path.
fetch_source() {
  local dest
  dest="$(download_dir)/qemu-$QEMU_VERSION.tar.xz"
  fetch_pinned "$QEMU_SOURCE_URL" "$QEMU_SOURCE_SHA256" "$dest" >&2
  echo "$dest"
}

# Removes firmware and boards a macOS-on-x86 VM never uses from a QEMU `share` directory (the other
# architectures' UEFI images alone are 64 MiB each). Keeps what q35 + OVMF + vmxnet3 + VGA + VNC need.
prune_share() {
  local share="$1"
  [ -d "$share" ] || return 0
  local f
  for f in "$share"/*; do
    case "$(basename "$f")" in
      # needed
      edk2-x86_64-code.fd|edk2-i386-vars.fd|edk2-licenses.txt|bios*.bin|kvmvapic.bin|linuxboot*.bin|multiboot*.bin|pvh.bin|\
      vgabios-stdvga.bin|vgabios.bin|efi-*.rom|pxe-*.rom|keymaps|firmware|qboot.rom|COPYING*) ;;
      *) rm -rf "$f" ;;
    esac
  done
  # Firmware descriptions of images that were removed.
  if [ -d "$share/firmware" ]; then
    find "$share/firmware" -type f ! -name '*x86_64*' ! -name '*i386*' -delete 2>/dev/null || true
  fi
}

# write_notices OUT_DIR [windows]: licence texts and the source of the shipped binaries.
write_notices() {
  local out="$1" tarball tmp
  local version="$QEMU_VERSION" source_note="The source of these QEMU programs is QEMU $QEMU_VERSION:"
  if [ "${2:-}" = windows ]; then
    version="$QEMU_WINDOWS_VERSION"
    source_note="The Windows programs come from QEMU git commit $QEMU_WINDOWS_SOURCE_COMMIT.
  https://gitlab.com/qemu-project/qemu/-/commit/$QEMU_WINDOWS_SOURCE_COMMIT

The QEMU $QEMU_VERSION release below supplies the licence texts and, if needed, the UEFI variables template."
  fi
  mkdir -p "$out/licenses"
  tarball="$(fetch_source)"
  tmp="$(mktemp -d)"
  untar -xJf "$tarball" -C "$tmp" --strip-components=1 \
    "qemu-$QEMU_VERSION/COPYING" "qemu-$QEMU_VERSION/COPYING.LIB" "qemu-$QEMU_VERSION/LICENSE"
  cp "$tmp/COPYING" "$out/licenses/QEMU-COPYING-GPL-2.0.txt"
  cp "$tmp/COPYING.LIB" "$out/licenses/QEMU-COPYING.LIB-LGPL-2.1.txt"
  cp "$tmp/LICENSE" "$out/licenses/QEMU-LICENSE.txt"
  rm -rf "$tmp"
  cat > "$out/SOURCE.txt" <<NOTICE
QEMU in macOS Emulator
======================

This folder holds QEMU $version (qemu-system-x86_64 and qemu-img), the programs macOS Emulator runs virtual
machines with, and the libraries and firmware they need. QEMU is free software, licensed under the GNU General
Public License, version 2 (see licenses/QEMU-COPYING-GPL-2.0.txt) and, for some parts, the LGPL and other free
licences (see licenses/ and the QEMU source). macOS Emulator starts QEMU as a separate program and does not link
to it.

Corresponding source
--------------------
$source_note

  $QEMU_SOURCE_URL
  sha256 $QEMU_SOURCE_SHA256

NOTICE
}
