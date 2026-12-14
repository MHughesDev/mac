#!/usr/bin/env bash
# Prints the release version and checks that every place that holds it agrees:
# Cargo.toml's [workspace.package] version, app/package.json (which tauri.conf.json reads) and, when given, a tag.
#
#   packaging/version.sh            print the version
#   packaging/version.sh v0.1.0     also require the tag v<version>
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cargo_v="$(sed -n '/^\[workspace.package\]/,/^\[/{s/^version = "\(.*\)"/\1/p}' "$ROOT/Cargo.toml")"
npm_v="$(sed -n 's/^  "version": "\(.*\)",/\1/p' "$ROOT/app/package.json")"
agent_v="$(tr -d '[:space:]' < "$ROOT/agent/VERSION")"
re='^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$'
[[ "$cargo_v" =~ $re ]] || { echo "Cargo.toml version '$cargo_v' is not MAJOR.MINOR.PATCH" >&2; exit 1; }
[ "$cargo_v" = "$npm_v" ] || { echo "Cargo.toml says $cargo_v but app/package.json says $npm_v" >&2; exit 1; }
[[ "$agent_v" =~ $re ]] || { echo "agent/VERSION '$agent_v' is not MAJOR.MINOR.PATCH" >&2; exit 1; }
if [ -n "${1:-}" ] && [ "$1" != "v$cargo_v" ]; then
  echo "the tag is $1 but the version in Cargo.toml is $cargo_v: bump it (Cargo.toml and app/package.json) first" >&2
  exit 1
fi
echo "$cargo_v"
