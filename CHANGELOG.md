# Changelog

Versions follow semantic versioning once 1.0 ships; until then a minor version may change APIs.

## [Unreleased]

**Removed**
- `demo/art.rs` and `arena/art.rs` (the code that used to draw the games' pictures). The PNG files in `data/` are the
  source of truth; small tests check their geometry instead.
- The SIMD pixel kernels (`simd.rs`, SSE2/NEON). They missed the 1.3x speed gate (1.1 to 1.3x measured) and were the
  only `unsafe` outside `ecs.rs`. The rasteriser's scalar kernels are the only path again; output and all golden
  hashes are unchanged. Tests that compared SIMD with scalar are replaced by tests against a per-channel definition
  of `over`, alpha fill and additive fill.

**Fixed**
- Clippy 1.100 (`chunks_exact_to_as_chunks`): the audio mixer's stereo loop uses `as_chunks_mut::<2>()` (stable since
  Rust 1.88, the minimum supported version, and already used elsewhere in the repository). Output is unchanged.
- Windows CI: `documented_formats_load` failed on a CRLF checkout (the doc test now reads line endings like the parser
  does, and `.gitattributes` pins text files to LF), and `an_edit_on_disk_shows_up_in_under_a_second` failed when a
  same-size edit landed inside one NTFS clock tick (hot reload now fingerprints the content while a file's timestamp is
  too fresh to trust).
- macOS CI (`prism --lib`, two controller tests): `gilrs-core` gives the left and right `Z` axes the same placeholder code
  on macOS, so a right trigger would have been read as the left. The `Z` axes are now only used where the backend
  tells them apart (Linux); macOS pads report triggers as `LT2` / `RT2`, which were already handled. The tests pick the
  trigger codes of the platform they run on, and a new test pins the rule. The CI test step also keeps its log and, on
  failure, prints the `panicked` / `FAILED` / `signal:` lines in a step of their own.
- `pacing::tests::wait_really_waits_about_one_period` failed on Windows and macOS runners (it assumed the first
  `wait()` returns exactly on time). Replaced by tests of total wait time that hold under any timer jitter.

**Fixed (sound card, from the first Windows run)**
- After a stall of 60 ms or more (a window opening, being dragged, a click held on the close button) the sound card pump
  played the audio the engine had mixed meanwhile, late, and kept that delay for the rest of the run (87 ms queued
  instead of about 48 ms after one 100 ms stall). It now restarts from the newest cushion plus one game frame.
- The exit line "the device ran dry N time(s) and M frame(s) were dropped" was printed after every normal run on
  Windows (N = 2; M = 0, 200, 261). Audio that did not fit while the device was not playing is no longer called dropped
  (it is reported only from half a second of sound, which means the device did not start); dry spells in the first 2 s
  and the last 0.5 s of the stream (window opening and closing) are not reported; the others now say when they happened.
- Four broken intra-doc links (`ecs.rs`, `gamepad.rs`): `cargo doc` with warnings denied is clean.

**Added**
- Sound card output (R2): `prism::audio_device::DeviceSink`, an `AudioSink` that plays through the default output device
  with `cpal`. A lock-free ring (no `unsafe`) joins the game thread to the device callback, which resamples to the
  device's rate, maps stereo onto its channels, converts to its sample format, and rides out slow frames with a 40 ms
  cushion; a device that disappears is looked for again. Feature `sound` (default). Windowed runs open it, headless runs
  never do, so the audio hash and `--audio-dump` are unchanged. `--no-sound` skips it.
- Real controllers (R3): `prism::gamepad_device::GilrsPads` and the `PadSource` trait (`Engine::set_pad_source`),
  reading pads with `gilrs-core` (no controller database, to keep the executables small) into the existing pad state:
  four slots in plug-in order, standard layout, +Y down. Xbox-style pads everywhere, DualShock-4-layout pads on Windows,
  and Linux pads whose kernel driver follows the standard layout (Xbox, PlayStation, Switch Pro, most others). Feature `gamepad` (default). `--no-gamepad` skips it.
- Linux builds with the default features need `libasound2-dev` and `libudev-dev` (the CI jobs install them); the
  headless-only build and `--no-default-features --features window,parallel` need neither.
- Audio, gamepad and touch (M6; `docs/AUDIO.md`, `docs/DATA_FORMATS.md`): `prism::audio` (deterministic software mixer,
  WAV loader, buses, `Audio` bank, `NullSink`/`WavSink`, `--audio-dump`, an `audio` block in `--report`,
  `Content::load_sound`), `prism::gamepad` and pad state in `Input` (4 pads, analog actions, `move_vector`), finger state
  in `Input` (10 fingers, the first one plays the mouse), `prism::touch` (`TouchZone`, `TouchStick`), `FRAME pad ...` and
  `FRAME touch ...` lines for `--input`, `pad:` tokens in `.inputmap`, winit touch events in the window backend. Both
  games make sound and play on a pad; the arena plays by touch. Audio, pads and fingers are not in the state hash, and all
  golden hashes are unchanged. (The sound-card sink and the real controller reader came after, see above.)
- Data-driven content (M5): text formats for scenes, prefabs, animation clips, input maps and physics materials with located
  errors (`prism::textfmt`, `prism::content`; `docs/DATA_FORMATS.md`); loose files with hot reload; `include_bytes!`
  embedding and a checksummed `.pak` with the `prism_pack` tool (`prism::assets`, `prism::pak`); `templates/game` and
  `docs/FIRST_GAME.md`; a minimal immediate-mode UI toolkit (`prism::ui`). hello, the platformer and the arena now read
  their pictures, recipes, clips, keys, maps and numbers from `crates/prism-games/data/` (`--data DIR|FILE.pak` to read them
  from outside the program); all golden hashes are unchanged.
- MIT licence (`LICENSE`, `license = "MIT"` in the manifests).
- Agent interface (M4): `--report PATH` (JSON outcome of a run), `--input FILE` (scripted key events),
  `--dump-state PATH [--dump-at FRAME]` (readable world snapshot via the opt-in `Dump` trait and `Scene::on_dump`),
  `AGENTS.md` and `llms.txt`. New modules `diag`, `json`, `script`, `dump`. Errors from the command line, input
  scripts and arena maps say file, line, column and how to fix; unknown options suggest the closest one.
  Documentation examples are doc-tests. `prism_hello` has the same command line as the games.
- Allocation-free steady state (M3): zero heap allocations per frame in hello, demo and arena at one render thread;
  flat reusable broadphase grid; broadphase search on the job system (hashes equal at 1, 2 and 8 threads);
  opt-in `PhysicsConfig::sleeping` (off by default, own goldens); `Engine::set_thread_count`.

## 0.5.0 - Rust

Prism is now a Rust workspace (`crates/prism`, `crates/prism-games`). It continues from C++ v0.4.1 and is checked
against it: the five golden state hashes are the C++ values, a 26-run differential matrix and per-frame state traces
over about 10,100 frames of both games match exactly. See `docs/MIGRATION.md` for the full porting record.

**Changed**
- Build: `cargo build` replaces CMake, Makefile and the MSYS2 script. No SDL2, no DLLs. Rust 1.88+, edition 2024.
- Window: `winit` + `softbuffer` (`window` feature) replace SDL2; `Backend` is now `Auto | Software | Window`.
- Events: `Scene::on_physics_event` replaces `EventBus`; delivery order is collisions, triggers, faults, before
  lifetimes expire.
- ECS: closure queries (`each`, `each_ref`, `count`); structural changes inside a query are compile errors.
  `unsafe` exists only in the query machinery and is denied everywhere else.
- Errors are `Result`s (`EngineError`, `ImageError`, CLI errors), not exceptions; overflow checks are on in every profile.
- Games implement the `harness::Game` trait; the command line, headless runner, determinism check, state trace and
  golden-hash check are unchanged.
- PNG files come from the `png` crate: screenshots are about 135x smaller for identical pixels (320x180: 230 KB to 1.7 KB).

**Removed**
- The SDL2, OpenGL 3.3 / GLES 3 and `SDL_Renderer` backends (no GPU rendering for now), `EventBus`, the hand-written
  PNG decoder/inflate/encoder, the floating-point compiler-flag plumbing, the MinGW `SDL_main` workarounds.
- Dead fields (`name` on the arena's `EnemyDef` / `PickupDef`).

**Fixed (found while porting)**
- Destroying a texture while draw commands using it were still queued read freed memory (software renderer).
- A PNG header claiming a huge image could force a huge allocation; decoding is now bounded (256 MiB).
- The C++ README disagreed with itself about the number of tests.
- Evaluation-order dependence of RNG calls in game code is now explicit instead of compiler-defined.

**Added**
- `scripts/update_goldens.sh`, GitHub Actions workflow (fmt, clippy, tests on Linux/macOS/Windows, per-frame trace
  comparison, benchmark artifact), reference tests against recorded C++ output (physics, atlas, `fm`, renderer, PNG),
  end-to-end golden tests with mutation checks, an engine lifecycle suite (about 215 tests in all).

**Known gaps**
- The software rasteriser has no SIMD kernels yet: about 1.2 to 1.6x slower than C++ at 720p and above (physics is faster).
- Non-ASCII text: one placeholder glyph per Unicode character (C++: per byte).
- Windows, macOS and ARM64 are untested here; the CI covers them but has not run.

## 0.4.1 and earlier (C++)

0.4.1: ECS iteration stays sequential after heavy churn (8.0 to 2.3 ns per entity), golden hashes unchanged.
0.4.0: determinism enforced (pinned floats, `fm` maths, state hashing, golden hashes), renderer v2 (batched sprites,
rotation, blend modes, multithreaded SSE2 rasteriser, GL backend, atlas packer, quality ladder).
0.3.x: SDL2/MinGW link fixes, the arena game, scene lifecycle, robustness contract. 0.2: the original. The full C++
history is in the v0.4.1 archive's `README.md` and `CHANGELOG.md`.
