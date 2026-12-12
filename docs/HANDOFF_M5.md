# Hand-off: what was done, what is left (9 Dec 2026)

Repository state: branch with one commit per task, HEAD is the last commit of this list. Everything below was built and
run in a Linux x86-64 sandbox (2 vCPU, no GPU). Nothing has run on Windows, macOS, ARM or a real GPU.

## What was done

**1. Less code for the same effect** (your first request)
| commit | change | net effect |
|---|---|---|
| 712ea7e | one key table (`input.rs`) replaces five hand-copied ones (window, script, input) | 56 lines in, 289 out; same behaviour, goldens unchanged |
| 7b88140 | `impl_dump!` replaces eleven hand-written `Dump` impls | 66 in, 91 out; dump output unchanged |

**2. M5 Data-driven content, one commit per task, each with DONE / EVIDENCE / MISMATCHES / REMOVALS / NEXT in its message**
| commit | task | result |
|---|---|---|
| 7c2429d, c6ad9ef | 5.1 text formats | scene, prefab, clips, inputmap, materials; header `prism <kind> <version>`, comments, `#RRGGBB`; mistakes are reported as `file:line:col`, a reason and a `fix:`; hello runs from data |
| ef7f345 | 5.2 loose files, hot reload | an edit applies in 258 ms measured (gate: under 1 s); a mistake keeps the running game |
| 394df6d | 5.3 `include_bytes!` and `.pak` | `source::embed!`, checksummed `.pak`, `prism_pack` tool; a damaged pak is refused |
| 85cc44a | 5.4 template and tutorial | `templates/game` (own workspace, own CI job), `docs/FIRST_GAME.md` |
| 79a9b6f | 5.5 minimal UI | `Ui`: label, button, panel, row, column; it cannot write simulation state |
| a7a47f4 | gate, platformer | recipes, backdrop, clips, keys, level map and 8 PNGs are files |
| 14f6509, d39befc | gate, arena (two slices) | 18 PNGs, clips, keys, default map, and every enemy / pickup / tuning number (`arena.balance`) are files |
| a351a39 + this | docs | `ROADMAP_STATUS.md`, `CHANGELOG.md`, this file |

**Gate evidence (the data games equal the code games).** For hello, the platformer (2 runs) and the arena (5 runs), frame hash
and state hash are identical to the code-built binary in all three modes (inside the program, `--data DIR`, `--data FILE.pak`);
`--dump-state` is identical (entity names aside); all six golden state hashes are unchanged, in debug and in the release
binaries (`scripts/golden_release.sh`). Tests: 345 passed, 0 failed, 7 ignored (322 at M5.2). `cargo fmt --check`, `clippy -D warnings`
(also `-p prism --no-default-features`) clean. `alloc_free` still reports 0 allocations per steady frame in all three games.
Live edit was shown on the running games (prefab tint, `level.txt`, a PNG, `arena.balance`).

**Mistakes found and fixed on the way** (so you can trust the process): a wrong FNV constant that would have silently changed every
frame hash (goldens pin state hashes only, so I now compare frame hashes against the code-built binary and pinned a test); `*.png`
in `.gitignore` would have dropped the new art and broken a fresh clone (fixed, and a clean-clone build is part of the checks);
template tests that hard-coded three coins; a crate prefab with no `Velocity`; a CI-sensitive latency bound.

## What is left

**Needs you**
1. **Binary size, please re-measure on Windows.** The roadmap's hard stop is 2 MB; you measured 0.96 to 1.22 MB. Linux here: the
   code before M5 was already 3.35 to 3.54 MB, and since M5 hello is 3.64, demo 3.72, arena 3.86 MB (release, stripped). If the data
   layer takes Windows past 2 MB I stop and ask you. No CI size check was added (it would fail on Linux).
2. **The 15-minute gate**: a person with a clock follows `docs/FIRST_GAME.md` from a clean checkout. I cannot do this one.
3. **R1**: may I delete the two art generators (`demo/art.rs`, `arena/art.rs`, ~500 lines each, tests only now)? They are kept so a
   test proves the PNG files are the pictures they drew.
4. **M5.6 Tiled importer** (optional): not started. Say whether you want it.
5. **CI**: you reported the GitHub check green; I cannot see per-job results, so the new `template` job and the MSRV line are
   unconfirmed from my side.

**Proposals (not built, because the roadmap says ideas go here)**: a non-allocating spawn from a prefab handle (so arena enemies
and bullets could be prefabs, not Rust); a time source that is not `std::time::Instant` for WebAssembly; move `script.rs`'s
tokenizer onto `textfmt`; whether to fix `Image::hash`'s non-standard FNV constant (it would change unpinned frame hashes);
`prism new` after the tutorial has been proven by a person.

**Next milestones (not started)**: M6 audio and input (gamepad, touch); M7 snapshot, replay, physics maturity; `prism-mcp`
(deferred by you until after M5 and M6); M8 reach and 1.0 (API review, WebAssembly and Android, licence is already MIT).

## How to check it yourself
```text
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release -p prism-games --bins && scripts/golden_release.sh
cargo run -p prism-games --bin prism_demo -- --data crates/prism-games/data/platformer     # edit a file while it runs
cargo run -p prism-games --bin prism_arena -- --data crates/prism-games/data/arena         # same
cd templates/game && cargo run -- --data data                                               # the tutorial game
```
