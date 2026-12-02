#!/usr/bin/env bash
# Re-record the golden state hashes in crates/prism-games/tests/golden/runs.txt.
#   scripts/update_goldens.sh
# Only do this after an INTENTIONAL change to gameplay, physics or math, and review `git diff`:
# an unexpected change of a golden hash is a determinism bug, not a test to "fix".
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
cargo build --release -p prism-games --bins >&2
FILE=crates/prism-games/tests/golden/runs.txt
ROOT="$PWD/crates/prism-games"
TMP="$(mktemp)"
EXE=""
case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) EXE=".exe" ;; esac
while IFS= read -r line || [ -n "$line" ]; do
  case "$line" in ''|\#*) printf '%s\n' "$line" >> "$TMP"; continue ;; esac
  IFS='|' read -r name exe args _hash <<<"$line"
  name="$(echo "$name" | xargs)"; exe="$(echo "$exe" | xargs)"; args="$(echo "$args" | xargs)"
  args="${args//@ROOT@/$ROOT}"
  args="${args/--verify-determinism/}"          # not needed to read the hash
  out="$("target/release/$exe$EXE" $args 2>&1 | grep -o 'state hash [0-9a-f]\{16\}' | head -1 | awk '{print $3}')"
  if [ -z "$out" ]; then echo "!! $name: could not read a state hash" >&2; exit 1; fi
  echo "$name: $out" >&2
  printf '%s | %s | %s | %s\n' "$name" "$exe" "$(echo "$line" | cut -d'|' -f3 | xargs)" "$out" >> "$TMP"
done < "$FILE"
mv "$TMP" "$FILE"
