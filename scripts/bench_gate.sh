#!/usr/bin/env bash
# Benchmark regression gate: builds prism_bench at a base ref and at the working tree on THIS machine,
# runs both, and fails if any benchmark got more than THRESHOLD percent slower.
#
#   usage: scripts/bench_gate.sh <base-ref> [threshold-percent] [repeat]
#   local, quiet machine:  scripts/bench_gate.sh v0.5.0-baseline 5 5      (the roadmap's 5% rule)
#   shared CI runner:      scripts/bench_gate.sh origin/main 25 5         (noise there is 20-40%, so only
#                                                                        gross regressions are caught)
# A baseline file from another machine is meaningless, which is why both sides are built and run here.
set -euo pipefail
base=${1:?usage: bench_gate.sh <base-ref> [threshold-percent] [repeat]}
threshold=${2:-5}
repeat=${3:-5}
root=$(git rev-parse --show-toplevel)
tmp=$(mktemp -d)
trap 'git -C "$root" worktree remove --force "$tmp/base" 2>/dev/null || true; rm -rf "$tmp"' EXIT

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$tmp/target}"
exe=prism_bench; [ "$(uname -o 2>/dev/null)" = Msys ] && exe=prism_bench.exe

git -C "$root" worktree add --detach "$tmp/base" "$base" >/dev/null
echo "== building base ($base)"
(cd "$tmp/base" && cargo build --release --locked -p prism-games --bin prism_bench)
cp "$CARGO_TARGET_DIR/release/$exe" "$tmp/bench_base"
echo "== building head (working tree)"
(cd "$root" && cargo build --release --locked -p prism-games --bin prism_bench)
cp "$CARGO_TARGET_DIR/release/$exe" "$tmp/bench_head"

echo "== base"; "$tmp/bench_base" --repeat "$repeat" --write "$tmp/base.txt" >/dev/null 2>&1
echo "== head vs base, threshold ${threshold}%"
"$tmp/bench_head" --repeat "$repeat" --baseline "$tmp/base.txt" --threshold "$threshold" 2>/dev/null
