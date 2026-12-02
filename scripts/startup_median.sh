#!/usr/bin/env bash
# Median wall-clock time (ms) of N headless one-frame starts of a release binary.
# usage: scripts/startup_median.sh [binary] [runs]      default: target/release/prism_demo, 10 runs
set -euo pipefail
bin=${1:-target/release/prism_demo}; runs=${2:-10}
times=()
for _ in $(seq "$runs"); do
  s=$(date +%s%N); "$bin" --headless --frames 1 >/dev/null 2>&1; e=$(date +%s%N)
  times+=($(( (e - s) / 1000 )))
done
sorted=($(printf '%s\n' "${times[@]}" | sort -n))
mid=$(( runs / 2 ))
printf 'startup_median_ms %d.%03d (min %d.%03d, max %d.%03d, %d runs)\n' \
  $((sorted[mid] / 1000)) $((sorted[mid] % 1000)) $((sorted[0] / 1000)) $((sorted[0] % 1000)) \
  $((sorted[runs-1] / 1000)) $((sorted[runs-1] % 1000)) "$runs"
