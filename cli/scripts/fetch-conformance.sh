#!/usr/bin/env bash
# Fetches DeviceLab's devicelab-emu/1 conformance vectors (docs/api/emulator-protocol-conformance/v1/*.json and
# v1/schemas/) at the commit pinned in cli/conformance/DEVICELAB_SHA into cli/conformance/v1/, checks every
# file against the pinned commit's git blob id, and writes cli/conformance/SHA256SUMS. The fetched files are
# committed, so tests and CI never need the network; moving to newer vectors is: change DEVICELAB_SHA, run this,
# run `cargo test -p macos-emulator-cli --test conformance`, commit.
#
#   cli/scripts/fetch-conformance.sh            fetch the pinned sha and replace cli/conformance/v1/
#   cli/scripts/fetch-conformance.sh --verify   offline: check the committed files against SHA256SUMS
#
# MHughesDev/device_lab is private, so the spec's raw.githubusercontent.com URLs answer 404 without credentials.
# The files come through the GitHub contents API with `gh api`, which needs GH_TOKEN (or GITHUB_TOKEN) with read
# access to that repository. Without one the script stops and says so.
set -euo pipefail

REPO=MHughesDev/device_lab
SRC=docs/api/emulator-protocol-conformance
here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
dest="$here/conformance"

die() { echo "fetch-conformance: $*" >&2; exit 1; }

sha256() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }

if [[ "${1:-}" == "--verify" ]]; then
  [[ -f "$dest/SHA256SUMS" ]] || die "no $dest/SHA256SUMS; run without --verify first"
  (cd "$dest" && if command -v sha256sum >/dev/null; then sha256sum --quiet -c SHA256SUMS; else shasum -a 256 -c SHA256SUMS >/dev/null; fi) \
    || die "the committed vectors differ from SHA256SUMS; re-run cli/scripts/fetch-conformance.sh"
  listed=$(cut -d' ' -f3- "$dest/SHA256SUMS" | sort)
  present=$(cd "$dest" && find v1 -type f | sort)
  [[ "$listed" == "$present" ]] || die "files under $dest/v1 are not exactly those in SHA256SUMS"
  echo "fetch-conformance: $(wc -l <"$dest/SHA256SUMS" | tr -d ' ') files match SHA256SUMS (DeviceLab $(cat "$dest/DEVICELAB_SHA"))"
  exit 0
fi
[[ $# -eq 0 ]] || die "usage: $0 [--verify]"

sha="$(tr -d '[:space:]' <"$dest/DEVICELAB_SHA")"
[[ "$sha" =~ ^[0-9a-f]{40}$ ]] || die "$dest/DEVICELAB_SHA must hold one full 40-character commit sha, not '$sha'"
command -v gh >/dev/null || die "the GitHub CLI (gh) is required"
command -v git >/dev/null || die "git is required (to check blob ids)"
command -v python3 >/dev/null || die "python3 is required (to check the files are vector JSON)"
if [[ -z "${GH_TOKEN:-}${GITHUB_TOKEN:-}" ]]; then
  die "$REPO is private: https://raw.githubusercontent.com/$REPO/$sha/$SRC/... answers 404 without credentials.
Set GH_TOKEN (or GITHUB_TOKEN) to a token that can read $REPO and run this again."
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/v1"

# Lists a directory of the pinned tree as "type<TAB>name<TAB>blob sha" lines.
list() {
  gh api "repos/$REPO/contents/$SRC/$1?ref=$sha" --jq '.[] | [.type, .name, .sha] | @tsv' \
    || die "cannot list $SRC/$1 at $sha in $REPO (does the token read it? is the sha pushed?)"
}

fetch_dir() {  # $1: path under $SRC, e.g. v1 or v1/schemas
  local rel="$1" type name blob out got n=0
  mkdir -p "$tmp/$rel"
  while IFS=$'\t' read -r type name blob; do
    [[ "$type" == file ]] || continue
    case "$rel/$name" in v1/*.json | v1/schemas/*.schema.json) ;; *) continue ;; esac
    out="$tmp/$rel/$name"
    gh api -H "Accept: application/vnd.github.raw" "repos/$REPO/contents/$SRC/$rel/$name?ref=$sha" >"$out" \
      || die "cannot download $SRC/$rel/$name at $sha"
    got="$(git hash-object "$out")"
    [[ "$got" == "$blob" ]] || die "$rel/$name: blob $got is not the pinned tree's $blob"
    n=$((n + 1))
  done < <(list "$rel")
  [[ $n -gt 0 ]] || die "no files under $SRC/$rel at $sha"
}

fetch_dir v1
fetch_dir v1/schemas

python3 -I - "$tmp/v1" <<'PY'
import json, pathlib, sys
root = pathlib.Path(sys.argv[1])
names = set()
for f in sorted(root.glob("*.json")):
    doc = json.loads(f.read_text(encoding="utf-8"))
    assert doc.get("format") == "devicelab-emu-conformance/1", f"{f.name}: format {doc.get('format')!r}"
    assert doc.get("protocol") == "devicelab-emu/1", f"{f.name}: protocol {doc.get('protocol')!r}"
    assert doc.get("area") == f.stem, f"{f.name}: area {doc.get('area')!r}"
    assert isinstance(doc.get("vectors"), list) and doc["vectors"], f"{f.name}: no vectors"
    for v in doc["vectors"]:
        assert v["name"] not in names, f"vector name {v['name']} repeated"
        names.add(v["name"])
for f in sorted((root / "schemas").glob("*.json")):
    json.loads(f.read_text(encoding="utf-8"))
print(f"fetch-conformance: {len(names)} vectors in {len(list(root.glob('*.json')))} files")
PY

rm -rf "$dest/v1"
cp -R "$tmp/v1" "$dest/v1"
(cd "$dest" && find v1 -type f | LC_ALL=C sort | while read -r f; do sha256 "$f"; done) >"$dest/SHA256SUMS"
echo "fetch-conformance: $dest/v1 now holds DeviceLab $sha's vectors"
