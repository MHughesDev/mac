#!/usr/bin/env bash
# Builds the pinned QEMU from source (Linux and macOS) and stages it for the installer.
#
#   packaging/qemu/stage-unix.sh OUT_DIR
#
# OUT_DIR gets: bin/ (qemu-system-x86_64, qemu-img), lib/ (the libraries they need, found with ldd or otool, so the
# install runs without QEMU or its libraries installed), share/qemu/ (firmware and keymaps), licenses/, SOURCE.txt.
# The core finds the QEMU programs in OUT_DIR/bin and the firmware in OUT_DIR/share/qemu.
#
# Needs (Linux): build-essential ninja-build pkg-config python3 libglib2.0-dev libpixman-1-dev libslirp-dev patchelf
# Needs (macOS): Xcode tools, `brew install dylibbundler`, and ninja, pkg-config, glib, pixman and libslirp (Homebrew, or
# a conda-forge environment whose prefix is in QEMU_DEPS_PREFIX, which is what the release workflow does)
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

OUT="${1:?usage: stage-unix.sh OUT_DIR}"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
HERE="$QEMU_PACKAGING_DIR"
OS="$(uname -s)"
JOBS="$( (nproc || sysctl -n hw.ncpu) 2>/dev/null || echo 2)"

tarball="$(fetch_source)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
untar -xJf "$tarball" -C "$work"
src="$work/qemu-$QEMU_VERSION"
prefix="$work/prefix"

flags=(
  --prefix="$prefix"
  --target-list=x86_64-softmmu
  --enable-system --enable-tools
  --enable-slirp --enable-vnc
  --disable-docs --disable-guest-agent --disable-user
  --disable-gtk --disable-sdl --disable-opengl --disable-curses --disable-cocoa --disable-vnc-sasl
  --disable-xen --disable-werror --disable-download
)
case "$OS" in
  Linux) flags+=(--enable-kvm) ;;
  Darwin) flags+=(--enable-hvf) ;;
esac
# Libraries that are not in the system (macOS CI: a conda-forge environment; see release.yml) are found there, and
# the binaries get an rpath to it so they run from the build tree.
deps="${QEMU_DEPS_PREFIX:-}"
if [ -n "$deps" ]; then
  flags+=(--extra-cflags="-I$deps/include" --extra-ldflags="-L$deps/lib -Wl,-rpath,$deps/lib")
fi

( cd "$src" && mkdir -p build && cd build && ../configure "${flags[@]}" && ninja -j"$JOBS" && ninja install )

rm -rf "$OUT/bin" "$OUT/lib" "$OUT/share" "$OUT/licenses"
mkdir -p "$OUT/bin" "$OUT/lib" "$OUT/share"
cp "$prefix/bin/qemu-system-x86_64" "$prefix/bin/qemu-img" "$OUT/bin/"
cp -R "$prefix/share/qemu" "$OUT/share/qemu"
prune_share "$OUT/share/qemu"
# The UEFI images come from the source tree when `install` did not put them there (they ship compressed).
for f in edk2-x86_64-code.fd edk2-i386-vars.fd; do
  if [ ! -f "$OUT/share/qemu/$f" ]; then
    [ -f "$src/pc-bios/$f.bz2" ] || die "$f is neither installed nor in the source tree"
    bunzip "$src/pc-bios/$f.bz2" "$OUT/share/qemu/$f"
  fi
done
strip "$OUT/bin/"* 2>/dev/null || true

case "$OS" in
  Linux)
    # Copy every shared library that is not part of the C runtime, and make the programs look in ../lib first.
    skip='^(linux-vdso|ld-linux|libc|libm|libdl|libpthread|librt|libutil|libresolv|libnsl|libanl|libgcc_s)[.-]'
    for exe in "$OUT/bin/"*; do
      ldd "$exe" | awk '/=> \//{print $3}' | while read -r lib; do
        name="$(basename "$lib")"
        if ! [[ "$name" =~ $skip ]]; then cp -L -n "$lib" "$OUT/lib/$name"; fi
      done
    done
    # Libraries need each other too.
    for _ in 1 2 3; do
      for lib in "$OUT/lib/"*; do
        ldd "$lib" 2>/dev/null | awk '/=> \//{print $3}' | while read -r dep; do
          name="$(basename "$dep")"
          if ! [[ "$name" =~ $skip ]]; then cp -L -n "$dep" "$OUT/lib/$name"; fi
        done
      done
    done
    for exe in "$OUT/bin/"*; do patchelf --set-rpath '$ORIGIN/../lib' "$exe"; done
    for lib in "$OUT/lib/"*; do patchelf --set-rpath '$ORIGIN' "$lib"; done
    ;;
  Darwin)
    args=()
    for exe in "$OUT/bin/"*; do args+=(-x "$exe"); done
    search=()
    if [ -n "$deps" ]; then search=(-s "$deps/lib"); fi
    dylibbundler -b -cd -of "${args[@]}" ${search[@]+"${search[@]}"} -d "$OUT/lib" -p '@executable_path/../lib'
    # The hypervisor entitlement lets QEMU use HVF. Signed ad hoc here; the release signs it with the Developer ID
    # (packaging/qemu/sign-macos.sh) when the secrets are present.
    for f in "$OUT/lib/"*.dylib; do codesign --force --sign - "$f"; done
    for exe in "$OUT/bin/"*; do
      codesign --force --sign - --entitlements "$HERE/hvf.entitlements" "$exe"
    done
    ;;
  *) die "stage-unix.sh builds on Linux and macOS, not $OS" ;;
esac

write_notices "$OUT"
cat >> "$OUT/SOURCE.txt" <<NOTICE
How this build was made
-----------------------
It was built from that source with packaging/qemu/stage-unix.sh in https://github.com/MHughesDev/mac (the exact
configure options are in that script), on $OS, and its shared libraries (glib, pixman, libslirp, and what they need,
under lib/) were copied in beside it. Their source and licences are their projects': glib, pixman and libslirp are
LGPL or MIT, and your distribution or Homebrew has their source for the same versions.
NOTICE

"$OUT/bin/qemu-system-x86_64" --version | head -1
"$OUT/bin/qemu-img" --version | head -1
