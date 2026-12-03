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
| 1 | SIMD kernels (SSE2/NEON) | Done. SSE2 on x86-64 (verified), NEON on AArch64, scalar fallback elsewhere; output bit-identical to scalar path at all thread counts. Hot paths: `over_row`, `fill_span` (alpha blend), additive blend row. |
| 1 | GPU backend | **Dropped in the port** (C++ GL backend only ever ran on llvmpipe). A `wgpu` backend behind `Renderer` is the way back |
| 1 | Atlas packer, Animator origin offset, quality ladder | Done, verified |
| 2 | Deterministic job system | Done (rasteriser only; not yet used by physics/ECS) |
| 2 | Per-frame arena, flat-grid physics, zero steady-state allocations | Not done |
| 3 | Physics rotation, sleeping, joints, 10,000 boxes in 5 ms | Not done (1000 bodies about 1.1 ms, 3000 bodies about 10 ms per step) |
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
