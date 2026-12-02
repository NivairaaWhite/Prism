#!/usr/bin/env bash
# Writes the machine description that benchmark baselines belong to: bench/MACHINE_<tag>.txt
# usage: scripts/record_machine.sh <tag>      e.g. scripts/record_machine.sh linux_laptop
set -euo pipefail
tag=${1:?usage: record_machine.sh <tag>}
out="$(git rev-parse --show-toplevel)/bench/MACHINE_${tag}.txt"
{
  echo "recorded: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "os: $(uname -srm)"
  if [ -r /proc/cpuinfo ]; then
    echo "cpu: $(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2- | sed 's/^ //')"
    echo "logical_cores: $(nproc)"
  else
    echo "cpu: $(sysctl -n machdep.cpu.brand_string 2>/dev/null || echo unknown)"
    echo "logical_cores: $(sysctl -n hw.ncpu 2>/dev/null || echo unknown)"
  fi
  if [ -r /proc/meminfo ]; then echo "ram_mb: $(awk '/MemTotal/ {print int($2/1024)}' /proc/meminfo)"; fi
  echo "--- rustc -vV"
  rustc -vV
} > "$out"
echo "wrote $out"
