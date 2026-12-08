# Roadmap status (0.5.0)

Carried over from the C++ roadmap (`Prism_Engine_Roadmap.docx`, phases 0 to 8), with the Rust port in mind.
"Verified" means run in the Linux x86-64 build sandbox; nothing has run on Windows, macOS, ARM, a real GPU or
GitHub Actions.

| Phase | Item | State |
|---|---|---|
| 0 | Floating-point determinism | Done by the language (no fusing, no fast-math); verified against the C++ goldens |
| 0 | Own `sin/cos/exp/atan2` (`prism::fm`) | Done, bit-identical to C++ on 2000 recorded inputs per function |
| 0 | State hashing + golden hashes per example run | Done, same values as C++ |
| 0 | Benchmarks with baseline compare | Done (`prism_bench`), numbers in README |
| 0 | CI matrix, cross-platform trace compare | Written (`.github/workflows/ci.yml`), **not executed** |
| 1 | Batched sprites, rotation, blend modes | Done, verified |
| 1 | Software rasteriser: premultiplied, banded threads, frame skip, render scale | Done, verified (pixel-identical to C++, bit-identical at 1 to 16 threads) |
| 1 | SIMD kernels (SSE2/NEON) | **Removed by owner decision (Dec 2026).** Missed the 1.3x gate and needed `unsafe`. Scalar kernels only; goldens unchanged. |
| 1 | GPU backend | **Dropped in the port** (C++ GL backend only ever ran on llvmpipe). A `wgpu` backend behind `Renderer` is the way back |
| 1 | Atlas packer, Animator origin offset, quality ladder | Done, verified |
| 2 | Deterministic job system | Done (rasteriser and the physics broadphase) |
| 2 | Per-frame arena, flat-grid physics, zero steady-state allocations | Done for hello, demo and arena (audited, see M3); flat grid in; contact/trigger sets stay hash sets that only allocate when they reach a new high-water mark |
| 3 | Physics rotation, sleeping, joints, 10,000 boxes in 5 ms | Sleeping done (opt-in). Rotation, joints, 10,000 boxes: not done (1000 bodies about 0.9 ms, 3000 bodies about 6.4 ms per step) |
| 4 | Versioned data formats, prefabs/scenes, hot reload, .pak, Tiled | Done except Tiled (M5.1 to M5.5; see the M5 row). Tiled importer (M5.6, optional): not started |
| 5 | Audio | Not done |
| 6 | Gamepad/touch, web, macOS, Android | Not done (winit makes web and mobile more reachable than SDL2 did) |
| 7 | Snapshot/restore, replay, rollback | Not done (state hashing and `Rng::save/restore` are the groundwork; scripted-input replay of a run already works) |
| 8 | Profiler/inspector, docs, sample games, distribution | Partly: README, DETERMINISM, RENDERING, MIGRATION, CHANGELOG, two sample games |

## Rust roadmap (M0 to M8) progress

Tracks `Prism_Rust_Roadmap_and_Owner_Prompt`. "Verified" means run in the Linux x86-64 sandbox (2 vCPU) unless a row
says otherwise. Anything marked UNVERIFIED was written without a machine to run it on and comes with the command to run.

| Milestone | State |
|---|---|
| M0 Baseline and CI | Repo under git, tagged `v0.5.0-baseline`. Linux baselines, machine record, startup median, build time and dependency list in `bench/`. CI size check and benchmark regression gate written (not executed). **Open:** Windows 11 records (`scripts/*.ps1`, UNVERIFIED), first CI run (needs a push), tier L machine choice. |
| M1 Windows ship build | `.cargo/config.toml` (static CRT), `panic = "abort"` and `strip = "symbols"` measured and kept (Linux: -10 % then -22 % size, goldens identical against the release binaries via `scripts/golden_release.sh`), `scripts/package.sh` verified, README section with the SmartScreen statement. **UNVERIFIED:** `package.ps1`, the static-CRT link, Windows exe sizes, the clean-machine (Windows Sandbox) test. |
| M2 Hardware-friendly renderer | Ladder verified in a real (Xvfb) window and a **bug fixed** (it never recovered under vsync pacing; regression test `window_ladder`). Frame-time histogram, `--frame-report`, windowed `--frames`, `Pacer` (no drift), unchanged frames no longer presented, minimised window held to 30 fps, `scripts/measure.sh` (verified) / `.ps1` (UNVERIFIED), idle 1.7 % of a core, spread 1.00 at 720p. SIMD: **misses the 1.3x gate on fills (1.1 to 1.2x), borderline on sprites; kept, awaiting your decision**. **UNVERIFIED / open:** Windows frame spread and idle numbers, tier L machine, NEON. |
| M3 Allocation-free core | `crates/prism-games/tests/alloc_free.rs` counts every heap allocation (test-only counting allocator) over 600 steady-state frames of hello, demo and arena: **0 per frame at one render thread** (it started at hello 0, demo 8.5 to 16, arena 34 to 36). Fixes: flat reusable broadphase grid, reused physics event/expiry/title buffers, per-thread rasteriser scratch, shared animation `Clips`, reusable HUD strings, in-place flow field and wave plan. With a render thread pool the only allocations left are rayon's own job-queue blocks (about one per 64 frames, third-party, allowed for in the test). ECS after 1,000,000 create/destroy cycles: **2.0 to 2.5 ns/entity** (gate 6), so no defragmentation. Physics broadphase on the job system with an ordered merge: state hash and event stream identical at 1, 2 and 8 threads and equal to the baseline tag's hashes (`tests/physics_threads.rs`). Opt-in `PhysicsConfig::sleeping` (off by default; with it off every golden is unchanged), with its own goldens (`tests/physics_sleeping.rs`); about 30 % cheaper on a settled pile. Gate numbers and the noise caveat: `bench/AB_M3_alloc_free_linux_sandbox.txt`. **Open:** the 5 % benchmark rule needs the quiet tier L machine (this box varies 20 to 40 % between runs of the same binary); Windows not measured. |
| M4 Agent and author interface | `AGENTS.md` and `llms.txt`; `--report PATH` (JSON, hand-written writer, byte-identical for the same run, also written when the command line is wrong); `--input FILE` (`FRAME KEY down\|up\|tap`; a script of taps gives the same state hash as `--press`, tested); `--dump-state PATH [--dump-at FRAME]` through an opt-in `Dump` trait (state hash unchanged, tested against `--state-trace`); located errors (`file:line:column`, a `fix:` line, did-you-mean) for the command line, the input script and arena maps, with tests; every Rust block in AGENTS.md, README, DETERMINISM and RENDERING is a doc-test; `prism_hello` now runs through the harness. All five goldens unchanged. **Gate trial run (Dec 2026): passed with findings**, see `docs/gate_trials/M4.md` (the agent did the task correctly but needed five facts the file lacked; all 11 findings fixed in `AGENTS.md`; same-model-family caveat, fixed text not yet re-trialled). **Not done:** M4.7 `prism-mcp` (owner decision: deferred until after M5 and M6); "config" errors (there is no config file format until M5). |
| M5 Data-driven content | **M5.1 to M5.5 and the content half of the gate done, one commit per task (ef7f345 .. d39befc); M5.6 not started (optional); two gate items need a person.** 5.1 text format "PTF" (`prism <kind> <version>`, comments, `#RRGGBB`, located errors with `fix:`) for scenes, prefabs, animation clips, input maps and physics materials, with `Load`/`Dump` for your own components (`impl_load!`, `impl_dump!`); 5.2 loose files plus hot reload (a saved edit applies in 258 ms measured; a mistake keeps the running game and prints file:line:col and a fix); 5.3 `include_bytes!` embedding (`source::embed!`) and a checksummed `.pak` with the `prism_pack` tool (a damaged pak is refused); 5.4 `templates/game` (its own workspace, tested in CI) and `docs/FIRST_GAME.md`; 5.5 minimal UI toolkit (`Ui`: label, button, panel, row, column; it can read input and draw but cannot write simulation state). **Gate, content half:** hello, the platformer and the arena run entirely from files (pictures as PNG, recipes, clips, keys, maps, and every balance number) in three modes (inside the program, `--data DIR`, `--data FILE.pak`); frame hash and state hash equal the code-built games for the saved runs, `--dump-state` is identical, all six goldens unchanged, 345 tests pass. **Not met / open:** (1) "FIRST_GAME.md followable in 15 minutes" needs a person with a clock; (2) in the arena, what spawns during play (enemies, bullets, pickups) is still built by Rust, because `spawn_prefab` allocates and the arena may not (M3); (3) `prism new` is deliberately not added (it waits until the template has been proven by a person); (4) Windows, macOS and a real window were not used. |
| M6 Audio and input | **Not started.** |
| M7 Snapshot, replay, physics maturity | **Not started.** (Groundwork exists: state hashing, `Rng::save/restore`, scripted input.) |
| M8 Reach and 1.0 | **Not started.** The API review (M8.4) and the licence decision (#4) wait for you. |

## Owner decisions (Dec 2026)

| # | Decision | Effect |
|---|---|---|
| 2 | **SIMD: remove.** | Done. `simd.rs` deleted, scalar kernels only, goldens unchanged. `unsafe` only in `ecs.rs`. |
| 4 | **Licence: MIT.** | Done. `LICENSE`, `license = "MIT"` in the manifests. |
| 3 | **Tier L (low-end baseline): 4-core CPU, 8 GB RAM, integrated GPU (Intel N100 or budget laptop).** | The reference for every "runs well on old hardware" gate from now on. The sandbox has 2 vCPU and no GPU, so tier L timings still need that machine or CI. |
| 5 | **Platforms after desktop: both WebAssembly and Android.** | Plan and build for both; neither exists yet. Constraints this puts on M5 to M7: no filesystem assumptions in the data layer (a `.pak` or an in-memory source must work), no threads assumed (the job system must run with one), a time source that is not `std::time::Instant` on web, and input that is not keyboard-only. |
| 6 | **`prism-mcp`: defer until after M5 and M6.** | Not started. |

## Requests, proposals and open findings (Dec 2026)

**R-requests (need your approval before I remove anything).**
- R1: delete `crates/prism-games/src/demo/art.rs` and `src/arena/art.rs` (about 500 lines each, compiled for tests only now) and
  their equality tests, once you agree that the PNG files in `data/` are the source of truth. I kept them so a test proves the
  files are the pictures the generators used to draw.

**Proposals (design ideas I did not build, per the roadmap rules).**
- P1: a spawn from a pre-parsed prefab handle that does not allocate, so the arena's enemies and bullets could be prefabs too.
- P2: `Content::poll` uses `std::time::Instant`; WebAssembly needs another time source (decision 5).
- P3: move `script.rs`'s hand-written tokenizer onto `textfmt` (one reader for every text format).
- P4: `Image::hash` still uses a non-standard FNV start constant (kept because changing it would change frame hashes that
  are not pinned by the goldens); a pinned test documents it. Deciding to change it is yours.
- P5: `prism new` (copy the template, rename) once a person has done FIRST_GAME.md. It would be a new crate; announce first.
- P6: a Tiled importer (M5.6) as its own small module, if you still want it.

**Findings you should know about.**
- **Binary size.** The roadmap's hard stop is 2 MB. Your Windows measurements were 0.96 to 1.22 MB. On this Linux sandbox the
  same pre-M5 code (b290aa6) already built to 3.35 to 3.54 MB, so the limit cannot be checked here. Since M5 the games that
  load data are bigger: hello 3.64 MB (+285 KB), demo 3.72 MB (+250 KB), arena 3.86 MB (+320 KB; release, stripped, Linux).
  No size check was added to CI (it would fail on Linux). **Please re-measure on Windows**, and tell me which platform the
  2 MB applies to; if the data layer pushes Windows over 2 MB I must stop and ask you.
- **Unverified.** Nothing has run on Windows, macOS, ARM or a real GPU. You reported the GitHub check as successful, but I
  cannot see per-job results; the `template` CI job and the MSRV line I added in M5.4 are therefore unconfirmed. The 15-minute
  gate (FIRST_GAME.md) needs a person with a clock.
- **Engine additions beyond the roadmap text** (small, reported in their commits): `Content::read_text`, `Content::bind_inputs`
  taking `&mut self`, `Engine::ui`, `hash::FNV_START`/`fnv1a`.

## What is left, in order
1. M5: your decision on M5.6 (Tiled), R1, and the 15-minute test of FIRST_GAME.md by a person; Windows size re-measurement.
2. M6 Audio and input (not started). 3. M7 Snapshot, replay, physics maturity (not started). 4. `prism-mcp` (M4.7, deferred by
   you until after M5 and M6). 5. M8 Reach and 1.0: API review, WebAssembly and Android (decision 5).
