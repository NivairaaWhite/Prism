#!/usr/bin/env bash
# Builds the release executables and packs them into dist/prism-<version>-<os>-<arch>.zip with a SHA-256 file.
# usage: scripts/package.sh            (Windows users: scripts/package.ps1)
set -euo pipefail
root=$(git rev-parse --show-toplevel); cd "$root"
version=$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)"/\1/')
os=$(uname -s | tr 'A-Z' 'a-z'); arch=$(uname -m)
name="prism-${version}-${os}-${arch}"
cargo build --release --locked -p prism-games
bindir="${CARGO_TARGET_DIR:-target}/release"
rm -rf "dist/$name" "dist/$name.zip" "dist/$name.zip.sha256"; mkdir -p "dist/$name"
for b in prism_hello prism_demo prism_arena; do cp "$bindir/$b" "dist/$name/"; done
if [ -f LICENSE ]; then cp LICENSE "dist/$name/"; else echo "warning: no LICENSE file in the repository; the package ships without one" >&2; fi
cat > "dist/$name/README.txt" <<TXT
Prism ${version} - a small deterministic 2D game engine, example games.

  prism_hello   the smallest possible game
  prism_demo    platformer          (--help lists every option)
  prism_arena   top-down arena game (--help lists every option)

Nothing needs installing. Run an executable from a terminal or double-click it.
Headless check (no window):  prism_demo --headless --autopilot --frames 600
Unsigned executable: Windows SmartScreen may warn on first run ("More info", then "Run anyway").
TXT
(cd dist && python3 - "$name" <<'PY'
import sys, zipfile, os
name = sys.argv[1]
with zipfile.ZipFile(name + ".zip", "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for f in sorted(os.listdir(name)):
        p = os.path.join(name, f)
        info = zipfile.ZipInfo(os.path.join(name, f), date_time=(2026, 1, 1, 0, 0, 0))  # reproducible archive
        info.external_attr = (0o755 if os.access(p, os.X_OK) else 0o644) << 16
        info.compress_type = zipfile.ZIP_DEFLATED
        z.writestr(info, open(p, "rb").read())
PY
sha256sum "$name.zip" > "$name.zip.sha256")
ls -l "dist/$name.zip"; cat "dist/$name.zip.sha256"
