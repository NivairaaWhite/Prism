#!/usr/bin/env bash
# Runs every golden line (crates/prism-games/tests/golden/runs.txt) against the RELEASE executables, which is the
# build users get (release profile: LTO, panic strategy, strip). `cargo test` exercises the test profile instead.
# usage: scripts/golden_release.sh            (after `cargo build --release`)
set -euo pipefail
root=$(git rev-parse --show-toplevel)
bindir="${CARGO_TARGET_DIR:-$root/target}/release"
fail=0
while IFS='|' read -r name bin args hash; do
  name=$(echo "$name" | xargs); bin=$(echo "$bin" | xargs); hash=$(echo "$hash" | xargs)
  case "$name" in ''|'#'*) continue;; esac
  args=${args//@ROOT@/$root/crates/prism-games}
  # shellcheck disable=SC2086
  if "$bindir/$bin" $args --expect-state-hash "$hash" >/dev/null 2>&1; then echo "ok    $name"; else echo "FAIL  $name"; fail=1; fi
done < "$root/crates/prism-games/tests/golden/runs.txt"
exit $fail
