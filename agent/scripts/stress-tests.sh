#!/usr/bin/env bash
# Stress-runs the agent's Swift tests the way the CI `agent` job runs them: in
# swift:6.0-noble, in a container whose PID 1 (`tail`) never reaps children,
# with several `swift test` loops and CPU hogs running at once.
#
#   agent/scripts/stress-tests.sh [runs-per-worker=50] [workers=4] [cpu-hogs=16]
#
# Prints PASS or FAIL per run and exits non-zero if any run failed. Needs Docker.
set -u
runs=${1:-50}; workers=${2:-4}; hogs=${3:-16}
root="$(cd "$(dirname "$0")/../.." && pwd)"
name="dl-agent-stress-$$"
docker run -d --name "$name" -v "$root:/w" -w /w swift:6.0-noble tail -f /dev/null >/dev/null
trap 'docker rm -f "$name" >/dev/null 2>&1' EXIT
docker exec "$name" swift build --build-tests --package-path agent >/dev/null || exit 2
# Each worker gets its own copy of the build, so the loops do not lock each other.
docker exec "$name" sh -c "for w in \$(seq $workers); do cp -r agent/.build /tmp/b\$w; done"
docker exec "$name" sh -c "for i in \$(seq $hogs); do (yes >/dev/null &); done"
results="$(mktemp)"
for w in $(seq "$workers"); do
  (
    for i in $(seq "$runs"); do
      if out=$(docker exec "$name" swift test --skip-build --package-path agent --scratch-path "/tmp/b$w" 2>&1) \
        && grep -q "with 0 failures" <<<"$out"; then
        echo "worker $w run $i PASS"
      else
        echo "worker $w run $i FAIL"; grep -E "error:|failed" <<<"$out" | head -5
      fi
    done
  ) >>"$results" &
done
wait
cat "$results"
! grep -q FAIL "$results"
