#!/usr/bin/env bash
# One-line-per-metric measurements of a release executable, written to bench/MEASURE_<tag>.txt:
# executable size, startup median of 10 (headless, 1 frame), peak memory, CPU use, and the frame-time
# p50 / p99 / max / spread the game prints with --frame-report.
#
#   usage: scripts/measure.sh <tag> <executable> <seconds> [game arguments...]
#
#   5-minute smoothness run (60 fps):  scripts/measure.sh linux_demo target/release/prism_demo 300 --autopilot --frames 18000 --frame-report
#   idle cost of a static scene:       scripts/measure.sh linux_idle target/release/prism_hello 15
#
# The game runs windowed. Without $DISPLAY a private Xvfb is started (1400x900), so this also works on a headless
# Linux box. The run ends when the game exits or after <seconds>, whichever is first (then it is stopped).
set -euo pipefail
tag=${1:?usage: measure.sh <tag> <executable> <seconds> [game arguments...]}
exe=${2:?usage: measure.sh <tag> <executable> <seconds> [game arguments...]}
secs=${3:?usage: measure.sh <tag> <executable> <seconds> [game arguments...]}
shift 3
root=$(git rev-parse --show-toplevel)
out="$root/bench/MEASURE_${tag}.txt"
here=$(cd "$(dirname "$0")" && pwd)

xvfb_pid=""
if [ -z "${DISPLAY:-}" ]; then
  Xvfb :97 -screen 0 1400x900x24 >/dev/null 2>&1 &
  xvfb_pid=$!
  export DISPLAY=:97
  for _ in $(seq 50); do [ -S /tmp/.X11-unix/X97 ] && break; sleep 0.1; done
  [ -S /tmp/.X11-unix/X97 ] || { echo "Xvfb did not start (is it installed?)" >&2; exit 1; }
fi
trap '[ -n "$xvfb_pid" ] && kill "$xvfb_pid" 2>/dev/null || true' EXIT

# Only games built on the harness accept --headless; a hand-written main() (prism_hello) would open a window
# and run forever, so the probe is time-limited and the metric is skipped when it does not return.
if timeout 10 "$exe" --headless --frames 1 >/dev/null 2>&1; then
  startup=$("$here/startup_median.sh" "$exe" 10 | sed 's/^startup_median_ms //; s/ (.*//')
else
  startup="n/a (no --headless support)"
fi
log=$(mktemp)
"$exe" "$@" >"$log" 2>&1 &
pid=$!
read -r peak_kb cpu_pct wall < <(python3 - "$pid" "$secs" <<'PY'
import os, sys, time
pid, limit = int(sys.argv[1]), float(sys.argv[2])
tick = os.sysconf("SC_CLK_TCK")
t0 = time.time(); peak = 0; samples = []
while time.time() - t0 < limit:
    try:
        with open(f"/proc/{pid}/stat") as f:
            fields = f.read().rsplit(")", 1)[1].split()
        with open(f"/proc/{pid}/status") as f:
            for line in f:
                if line.startswith("VmHWM:"):
                    peak = max(peak, int(line.split()[1]))
        samples.append((time.time() - t0, (int(fields[11]) + int(fields[12])) / tick))  # utime + stime
    except (FileNotFoundError, ProcessLookupError, IndexError):
        break
    time.sleep(0.25)
try:
    os.kill(pid, 15)
except ProcessLookupError:
    pass
# steady state: CPU between the first sample after the warm-up (window creation, first frames) and the last one
warm = min(2.0, limit * 0.2)
base = next((s for s in samples if s[0] >= warm), samples[0] if samples else (0.0, 0.0))
end = samples[-1] if samples else (0.0, 0.0)
wall = max(end[0] - base[0], 1e-6)
cpu = end[1] - base[1]
print(peak, f"{100.0 * cpu / wall:.2f}", f"{wall:.1f}")
PY
)
wait "$pid" 2>/dev/null || true

frame_line=$(grep -m1 "frame times:" "$log" || true)
get() { echo "$frame_line" | sed -n "s/.*$1 \([0-9.]*\) ms.*/\1/p"; }
{
  echo "# measured $(date -u +%F) with $(basename "$exe") $*"
  echo "executable_size_bytes $(stat -c %s "$exe")"
  echo "startup_median_ms $startup"
  echo "peak_memory_kb $peak_kb"
  echo "cpu_percent_of_one_core $cpu_pct (steady state, over ${wall} s after warm-up)"
  if [ -n "$frame_line" ]; then
    echo "frame_p50_ms $(get p50)"
    echo "frame_p99_ms $(get p99)"
    echo "frame_max_ms $(get max)"
    echo "frame_spread_p99_over_p50 $(echo "$frame_line" | sed -n 's/.*spread \([0-9.]*\).*/\1/p')"
  else
    echo "# no frame report: pass --frames N --frame-report to a harness game for p50/p99/max"
  fi
} | tee "$out"
rm -f "$log"
