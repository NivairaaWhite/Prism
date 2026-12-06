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
| 4 | Versioned data formats, prefabs/scenes, hot reload, .pak, Tiled | Not done (`update_texture` is in) |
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
| M5 Data-driven content | **Not started.** |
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
