# Determinism contract

Prism's simulation is **bit-for-bit reproducible**: the same seed, the same inputs and the same number of
fixed steps give the same world on every compiler, optimisation level and CPU we test. Replays, rollback
netcode and cross-platform bug reports all rest on this, so it is enforced by tests rather than by convention.

The Rust port keeps the contract of the C++ original (v0.4.1) and goes one step further: it is checked
**against** the original. The golden hashes in `crates/prism-games/tests/golden/runs.txt` are the hashes the C++
build produces, and the per-frame state traces of both builds were compared frame by frame (about 10,100 frames
of both games, including death and retry).

## What is pinned

| Risk | What Prism does | Where |
|---|---|---|
| Fused multiply-add changes rounding | Nothing to configure: rustc/LLVM never contracts `a * b + c`, and the code never calls `mul_add`. (The C++ build needed `-ffp-contract=off`; ARM64 compilers fuse by default.) | the language |
| `-ffast-math` | Does not exist in stable Rust. | the language |
| libm differences (`sin`, `cos`, `exp`, `atan2` differ in the last bit between glibc, musl, UCRT, Apple libm) | Simulation code uses `prism::fm::sin/cos/tan/atan/atan2/exp`, built only from IEEE `+ - * /`, `floor` and bit casts in double precision (about 1e-9 relative accuracy). `sqrt`, `floor`, `ceil`, `round`, `%`, `abs` are exact by IEEE and stay on `core`. A test replays 2000 random inputs per function (`sin`, `cos`, `tan`, `exp`, `atan2`) recorded from the C++ `fm` and demands identical bits. | `fmath.rs`, `tests/fm_reference.rs` |
| `f32::min/max/clamp` differ from `std::min/max` on NaN and signed zero | Physics uses `minf/maxf/clampf`, which copy the C++ `std::min/max` semantics exactly. | `physics.rs`, `types.rs` |
| Unordered containers | Used only for lookup (contact and trigger pairs) with a fixed, non-random hasher; everything that is *iterated* is sorted first (pair keys). The broadphase grid is a flat table whose cell contents are in body-index order, so it does not depend on hashing at all. Dense component order is simulation state. | `physics.rs`, `ecs.rs` |
| Evaluation order | C++ leaves argument evaluation order unspecified (GCC goes right to left), so every call that consumes the RNG in more than one argument was ported in the order GCC evaluates it; the differential tests would catch a slip. | `prism_arena`, `prism_demo` |
| Threads | The job system uses a fixed number of chunks (independent of the thread count) and each chunk writes only its own output. The physics broadphase search is cut into runs of 256 bodies whose pair lists are concatenated in run order (`tests/physics_threads.rs`: hashes and events at 1, 2 and 8 threads equal the baseline tag's). The software rasteriser uses 16 fixed bands and is bit-identical at 1, 2, 3, 4, 8 and 16 threads, with and without the `parallel` feature. | `jobs.rs`, `software_renderer.rs` |
| Wall-clock time, quality level | Never read by the simulation. The quality ladder only changes what is drawn. | `quality.rs`, `engine.rs` |
| Rendering | Not part of the state hash. The software renderer is deterministic anyway and matches the C++ one pixel for pixel (tested against recorded C++ output). | `tests/renderer_reference.rs` |

## State hashing

`Engine::state_hash()` folds a 64-bit hash over the world: every tracked component pool (dense order included),
the RNG state, the physics state (contact history and trigger pairs in sorted order), the tilemaps and the
fixed-step counter. Games add their own state with `world.track::<T>(hash_fn)` and `Scene::on_hash`.

```rust,ignore
engine.world.track::<Health>(|h, v| h.add_i32(v.hp));
```

Anything that influences the simulation and is *not* in the world must be hashed in `on_hash`, otherwise a desync
in it is invisible. (The arena hashes its wave state, score, combo and timers there.)

## Golden hashes

`crates/prism-games/tests/golden/runs.txt` lists headless runs of the examples (seed, frame count, bot input) and
the state hash each must end on. `cargo test -p prism-games` runs every line with `--expect-state-hash`, which makes
the game itself exit with status 4 on a mismatch. Regenerate after an **intentional** change:

```sh
scripts/update_goldens.sh
```

A golden change in a pull request should always come with a sentence saying why. An *unexplained* change is a
determinism bug, not a test to fix.

For a desync hunt, `--state-trace PATH` writes one state hash per frame; diff the traces of two builds and the first
differing line is the first frame where they disagree. CI does this across operating systems.

## What was checked

On x86-64 Linux: Rust dev (opt-level 1), test (opt-level 2) and release builds all produce the same state hashes as the
C++ original built with g++ -O2, and the rasteriser's output is identical at every thread count (tested with the `parallel`
feature on and off). **Not yet checked** (no such machine): Windows,
macOS/Apple Silicon, ARM64, 32-bit targets. The CI workflow in `.github/workflows/ci.yml` runs the cross-platform
per-frame trace comparison; it has been written but not executed.

## What is outside the state hash

Presentation does not enter the state hash, so none of it can desynchronise a run: `Sprite`, the frame (software
renderer), the **audio mix** (`prism::audio` is deterministic too, and `--report` carries its own hash, but the sound a
game plays is a consequence of the simulation, not part of it) and the **touch and gamepad plumbing** (`TouchStick` and
`TouchZone` state, the emulated mouse). What a pad or finger *does* to the simulation arrives through input like keys do,
so it is replayable: `--input` scripts carry key, `pad` and `touch` events, and a scripted run is as reproducible as an
autopilot run. A scene that lets input-derived state steer the simulation (the arena's `pad_aim`, `mouse_moved`, `touch`)
keeps it out of `on_hash` only because it is a pure function of the input history; anything not derived from input must
be hashed (rule 4 below).

## Checklist for new simulation code

1. Use `fm::` for trigonometry and `exp`; never `f32::sin` and friends. Use `minf/maxf/clampf`, not `f32::min/max/clamp`.
2. Never iterate a `HashMap`/`HashSet` in code that affects results without sorting by a total order first (add an
   entity id tie-break). Never use `RandomState`.
3. Parallel loops go through `JobSystem` with a fixed chunk count; each chunk owns its output.
4. Do not read clocks, thread ids or addresses.
5. Add the new state to the hash, run `cargo test --workspace`, and run the headless example with `--verify-determinism`.

## Verification record

| Date | Platform | Result |
|---|---|---|
| 2026-11-30 | Windows 11, rustc 1.100.1, x86_64-pc-windows-msvc | Reported by the project owner (not re-run here): `fmt` and `clippy -D warnings` clean, 213 tests passed including all five golden runs and the reference tests, real-window smoke test passed. |
| 2026-12-02 | Linux x86-64 (2 vCPU Xeon sandbox), rustc 1.97.0 | `fmt` and `clippy -D warnings` clean (workspace and `prism --no-default-features`), 219 tests passed (2 ignored), all five goldens equal the C++ values. |
| 2026-12-05 | Linux x86-64 (2 vCPU Xeon sandbox), rustc 1.97.0 | After M3 and M4: `fmt --check` clean, `clippy -D warnings` clean (workspace and `prism --no-default-features`), `cargo test --workspace`: 286 passed, 0 failed, 7 ignored (including doc-tests); `scripts/golden_release.sh` on the release binaries: all five goldens `ok`. |
| 2026-12-12 | Linux x86-64 (2 vCPU Xeon sandbox), rustc 1.97.0 | After M6 (audio, gamepad, touch): `fmt --check` clean, `clippy -D warnings` clean (workspace, `prism --features window`), `cargo test --workspace --no-fail-fast`: 417 passed, 0 failed, 7 ignored (including doc-tests); `scripts/golden_release.sh` on the release binaries: all six `ok`. |
| not run | macOS, Linux ARM64, Windows ARM64 | The CI matrix covers them; it has not executed yet (the repository has not been pushed). |

The per-frame trace comparison across platforms (`cross-platform-traces` in CI) is the check that closes the gap; until it
has run, Windows and Linux agree only because both reproduce the same golden hashes.
