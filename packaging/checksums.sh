#!/usr/bin/env bash
# Writes SHA256SUMS for every file in DIR (except SHA256SUMS itself) and checks it.
#
#   packaging/checksums.sh DIR           write SHA256SUMS, then verify it
#   packaging/checksums.sh DIR --verify  verify only
#
# The format is `sha256sum`'s: "<64 hex digits>  <file name>" (two spaces), one line per file, sorted by name, file
# names without a directory. `sha256sum -c SHA256SUMS` and `shasum -a 256 -c SHA256SUMS` both read it.
set -euo pipefail
dir="${1:?usage: checksums.sh DIR [--verify]}"
cd "$dir"
if command -v sha256sum >/dev/null 2>&1; then sum() { sha256sum "$@"; }; else sum() { shasum -a 256 "$@"; }; fi
if [ "${2:-}" != "--verify" ]; then
  files=()
  while IFS= read -r f; do files+=("$f"); done < <(find . -maxdepth 1 -type f ! -name SHA256SUMS -printf '%f\n' 2>/dev/null | LC_ALL=C sort || true)
  [ "${#files[@]}" -gt 0 ] || { echo "no files in $dir" >&2; exit 1; }
  sum "${files[@]}" > SHA256SUMS
fi
[ -s SHA256SUMS ] || { echo "no SHA256SUMS in $dir" >&2; exit 1; }
# Every file is listed, and nothing listed is missing or changed.
listed="$(awk '{print $2}' SHA256SUMS | LC_ALL=C sort)"
present="$(find . -maxdepth 1 -type f ! -name SHA256SUMS -printf '%f\n' | LC_ALL=C sort)"
[ "$listed" = "$present" ] || { echo "SHA256SUMS and the files differ:" >&2; diff <(echo "$listed") <(echo "$present") >&2 || true; exit 1; }
if command -v sha256sum >/dev/null 2>&1; then sha256sum -c SHA256SUMS; else shasum -a 256 -c SHA256SUMS; fi
