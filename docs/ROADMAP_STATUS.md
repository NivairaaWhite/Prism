# Roadmap status (0.5.0)

Carried over from the C++ roadmap (`Prism_Engine_Roadmap.docx`, phases 0 to 8), with the Rust port in mind.
"Verified" means run in the Linux x86-64 build sandbox. Since 13 Dec 2026 the owner has also built and run the whole
workspace on Windows x86-64 (MSVC): see "Windows" below and the README section "Verified, and not verified". Nothing has
run on macOS, ARM, a real GPU or (on the current code) GitHub Actions.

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
| 4 | Versioned data formats, prefabs/scenes, hot reload, .pak, Tiled | Done except Tiled (M5.1 to M5.5; see the M5 row). Tiled importer (M5.6): **skipped by owner decision (Dec 2026)** |
| 5 | Audio | Done: deterministic software mixer (M6.1), WAV loader, buses, `--audio-dump`, sounds in both games, and **sound-card output through `cpal`** (R2, Dec 2026; feature `sound`; tested against a fake ALSA device, and **heard on a real Windows device (WASAPI, Realtek, clean)**; macOS and Linux devices not heard) |
| 6 | Gamepad/touch, web, macOS, Android | Gamepad and touch done as engine state, scripts, input maps and both games (M6.2, M6.3); touch reaches the window through winit (never run on a touch screen). **Real controllers through `gilrs-core`** (R3, Dec 2026; feature `gamepad`; mapping and slot logic tested; builds and starts on Windows without a message, but **no physical pad has been plugged in**). Web, macOS, Android: not done (winit makes web and mobile more reachable than SDL2 did) |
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
| M5 Data-driven content | **M5.1 to M5.5 and the content half of the gate done, one commit per task (ef7f345 .. d39befc); M5.6 skipped by the owner; two gate items need a person.** 5.1 text format "PTF" (`prism <kind> <version>`, comments, `#RRGGBB`, located errors with `fix:`) for scenes, prefabs, animation clips, input maps and physics materials, with `Load`/`Dump` for your own components (`impl_load!`, `impl_dump!`); 5.2 loose files plus hot reload (a saved edit applies in 258 ms measured; a mistake keeps the running game and prints file:line:col and a fix); 5.3 `include_bytes!` embedding (`source::embed!`) and a checksummed `.pak` with the `prism_pack` tool (a damaged pak is refused); 5.4 `templates/game` (its own workspace, tested in CI) and `docs/FIRST_GAME.md`; 5.5 minimal UI toolkit (`Ui`: label, button, panel, row, column; it can read input and draw but cannot write simulation state). **Gate, content half:** hello, the platformer and the arena run entirely from files (pictures as PNG, recipes, clips, keys, maps, and every balance number) in three modes (inside the program, `--data DIR`, `--data FILE.pak`); frame hash and state hash equal the code-built games for the saved runs, `--dump-state` is identical, all six goldens unchanged, 345 tests pass. **Not met / open:** (1) "FIRST_GAME.md followable in 15 minutes" needs a person with a clock; (2) in the arena, what spawns during play (enemies, bullets, pickups) is still built by Rust, because `spawn_prefab` allocates and the arena may not (M3); (3) `prism new` is deliberately not added (it waits until the template has been proven by a person); (4) Windows, macOS and a real window were not used. |
| M6 Audio and input | **M6.1 audio, M6.2 gamepad and M6.3 touch done, plus R2 sound card and R3 real controllers (Dec 2026).** 6.1 `prism::audio`: dependency-free deterministic mixer (48 kHz stereo, 32 voices, buses, pan through `fm::sin/cos`, no clock or threads), `decode_wav` (PCM 8/16/24/32, float, extensible, located errors), `Audio` bank, `AudioSink` with `NullSink` and `WavSink`, `AudioStats` hash; `--audio-dump` and an `audio` block in the report; `Content::load_sound`; 12 generated sound files (`scripts/make_sfx.py`, seeded, `--check`) used by the platformer and the arena; audio is presentation, **not in the state hash**, and every golden is unchanged. 6.2 `prism::gamepad` and `Input` pads (4 pads, 14 buttons, 6 axes, radial dead zone, analog actions, `move_vector`), `FRAME pad ...` script lines, `pad:` tokens in `.inputmap`, both games playable on a pad. 6.3 `Input` fingers (10), first finger plays the mouse (menus and `Ui::button` work by tap), `FRAME touch ...` script lines, winit `Touch` mapping, `TouchZone` and `TouchStick`, arena touch controls. Tests: 417 passed, 0 failed, 7 ignored; fmt and clippy clean; release goldens `ok`. **Windows (owner, 13 Dec 2026): built, run and heard**, see the section below. **Open:** a physical controller and a touch screen were never used; the Windows executable size with `cpal` and `gilrs-core` is unmeasured (estimated about 2.0 MB against the 2 MB cap, see Findings: the CI job `executable size` or `Get-ChildItem target\release\*.exe` settles it); the GitHub Actions result for R2/R3 is unseen; the sound-pump change of 13 to 14 Dec (see `docs/AUDIO.md`) has been tested in simulation only. |
| M7 Snapshot, replay, physics maturity | **Not started.** (Groundwork exists: state hashing, `Rng::save/restore`, scripted input.) |
| M8 Reach and 1.0 | **Not started.** The API review (M8.4) and the licence decision (#4) wait for you. |

## Windows (x86-64, MSVC), run by the owner on 13 Dec 2026

Default features (`window`, `parallel`, `sound`, `gamepad`), PowerShell 5.1.

| Check | Result |
|---|---|
| `cargo run --release` of `prism_demo`, `prism_arena`, `prism_hello` | Builds (Windows deps in 1 to 2 min) and runs: 1280x720, `backend=software-window`, 60 Hz |
| Sound card | `cpal` 0.18 / WASAPI on a Realtek device, 48000 Hz, 2 channels, `f32`; heard clean |
| Controllers | `gilrs-core` 0.6 builds and starts; **no pad was connected** (no `controllers:` line), so untested with hardware |
| `cargo test --workspace` | 437 passed, 0 failed (C++ reference tests, goldens, agent tools, `alloc_free` included); ignored: real-card beep, 3 window tests (`--ignored`), 4 doc blocks |
| Determinism across OS | `prism_arena --headless --autopilot --frames 3600` and `prism_demo --headless --autopilot --frames 1800` give the **same frame and state hashes as Linux** (`8d06bfc0...`/`40dfb112...`, `08c8f5c0...`/`099e9e68...`) |
| `prism_bench --repeat 5` | Ran; numbers in `bench/prism_bench_windows_owner_pc.txt` (CPU not recorded) |
| Exit line "device ran dry 2 time(s)", 0 to 261 frames dropped | Investigated, see `docs/AUDIO.md` and `docs/HANDOFF_R2_R3.md`, section 9 |

Still to do on that machine: `scripts\record_machine.ps1`, the exe sizes, `cargo test -p prism --test window_smoke --test window_idle --test window_ladder -- --ignored`,
`cargo test -p prism --lib a_beep -- --ignored --nocapture`, a pad, `scripts\package.ps1`, and a second look at the exit line.

## Owner decisions (Dec 2026)

| # | Decision | Effect |
|---|---|---|
| 2 | **SIMD: remove.** | Done. `simd.rs` deleted, scalar kernels only, goldens unchanged. `unsafe` only in `ecs.rs`. |
| 4 | **Licence: MIT.** | Done. `LICENSE`, `license = "MIT"` in the manifests. |
| 3 | **Tier L (low-end baseline): 4-core CPU, 8 GB RAM, integrated GPU (Intel N100 or budget laptop).** | The reference for every "runs well on old hardware" gate from now on. The sandbox has 2 vCPU and no GPU, so tier L timings still need that machine or CI. |
| 5 | **Platforms after desktop: both WebAssembly and Android.** | Plan and build for both; neither exists yet. Constraints this puts on M5 to M7: no filesystem assumptions in the data layer (a `.pak` or an in-memory source must work), no threads assumed (the job system must run with one), a time source that is not `std::time::Instant` on web, and input that is not keyboard-only. |
| 6 | **`prism-mcp`: defer until after M5 and M6.** | Not started. |

## Requests, proposals and open findings (Dec 2026)

**R-requests (need your approval before I add a dependency or `unsafe`).**
- R1 (done, approved Dec 2026): `demo/art.rs` and `arena/art.rs` are deleted; the PNG files are the source of truth and
  small geometry tests replaced the old equality tests.
- R2 (done, approved Dec 2026): **sound-card output** with `cpal` 0.18 (`default-features = false`), optional behind the
  `sound` feature, in `audio_device.rs`; Linux CI installs `libasound2-dev`. See `docs/AUDIO.md`, "The sound card".
- R3 (done, approved Dec 2026): **real controllers** with `gilrs-core` 0.6 (the layer under `gilrs`; `default-features = false`, Windows Gaming Input; no
  controller database, which would have been about 200 KB in every executable),
  optional behind the `gamepad` feature, in `gamepad_device.rs`; Linux CI installs `libudev-dev`. If the Windows size
  check fails, `docs/HANDOFF_R2_R3.md` says what to switch off first.

**Proposals (design ideas I did not build, per the roadmap rules).**
- P1: a spawn from a pre-parsed prefab handle that does not allocate, so the arena's enemies and bullets could be prefabs too.
- P2: `Content::poll` uses `std::time::Instant`; WebAssembly needs another time source (decision 5).
- P3: move `script.rs`'s hand-written tokenizer onto `textfmt` (one reader for every text format).
- P4: `Image::hash` still uses a non-standard FNV start constant (kept because changing it would change frame hashes that
  are not pinned by the goldens); a pinned test documents it. Deciding to change it is yours.
- P5: `prism new` (copy the template, rename) once a person has done FIRST_GAME.md. It would be a new crate; announce first.
- P6: (withdrawn: you skipped the Tiled importer.)
- P7: the arena's touch controls are drawn with plain rectangles and circles; a small sprite sheet for them would look better.
- P8: touch for the platformer (a stick and a jump button through `TouchStick`/`TouchZone`); only the arena has touch controls.

**Findings you should know about.**
- **Binary size.** The roadmap's hard stop is 2 MB for the Windows executables. CI confirmed the gate after M5. M6 added
  the mixer (about 60 KB in every game) and sound files (demo 26 KB, arena 205 KB); R2/R3 (Dec 2026) added the sound card
  (`cpal`, about 86 KB on Linux) and controllers (`gilrs-core`, about 110 KB). Linux release, stripped: hello 3.90 MB,
  demo 4.02 MB, arena 4.35 MB (M6 zip: 3.70, 3.82, 4.15). The full `gilrs` crate would have added another 300 KB, because it
  embeds a 200 KB controller database; that is why Prism reads `gilrs-core`. Windows was **not measured**: the old estimate
  of 1.8 MB for the arena plus about 196 KB is **about 2.0 MB, at the cap**, and the Windows device backends may be bigger.
  If the CI `executable size` job fails, switch off `gamepad`, then `sound` (`docs/HANDOFF_R2_R3.md`, section 4), then the
  music loop (77 KB; tell me before I touch it).
- **Unverified.** The M5 CI run is confirmed (you reported every job but two Windows tests green; those are fixed, see the
  M6 hand-off). M6 has now run on Windows with a real speaker (13 Dec 2026), but not on macOS, ARM or a real GPU, and not with a controller or a touch screen. The 15-minute
  gate (FIRST_GAME.md) needs a person with a clock.
- **One engine addition made while converting the games:** `Content::read_text` (6 lines; the platformer reads its `level.txt` with it).
  The arena needed none.

## What is left, in order
1. M5: your decision on M5.6 (Tiled), R1, and the 15-minute test of FIRST_GAME.md by a person; Windows size re-measurement.
2. M6 Audio and input (done, with R2/R3; real-device checks are yours). 3. M7 Snapshot, replay, physics maturity (not started). 4. `prism-mcp` (M4.7, deferred by
   you until after M5 and M6). 5. M8 Reach and 1.0: API review, WebAssembly and Android (decision 5).
