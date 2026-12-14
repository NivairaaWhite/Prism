# Prism (Rust)

A small, dependency-light **2D game engine in Rust**: an ECS core, a sub-stepped rigid-body physics
engine, a tilemap, sprite animation, particles, a camera, PNG load/save and a CPU rasteriser that
can also be shown in a window. The whole engine runs **headless and bit-for-bit deterministically**,
which is how it is tested.

This is the Rust port of Prism v0.4.1 (C++20). It is not a rough translation: the simulation is
*identical to the last bit* to the C++ original (same golden state hashes, same per-frame hashes over
about 10,000 frames of both games), so replays, tests and bug reports carry over. What changed, what was
removed and what was fixed is in [`docs/MIGRATION.md`](docs/MIGRATION.md) and [`CHANGELOG.md`](CHANGELOG.md).

```text
crates/prism/          the engine library (`unsafe` is confined to `ecs.rs`; the rest is `#![deny(unsafe_code)]`)
crates/prism-games/    prism_demo (platformer), prism_arena (shooter), prism_hello, prism_bench, golden tests
templates/game/        a small game to copy and change; docs/FIRST_GAME.md walks through it in 15 minutes
docs/                  FIRST_GAME.md, DATA_FORMATS.md, DETERMINISM.md (the contract), RENDERING.md, MIGRATION.md, ROADMAP_STATUS.md
scripts/               update_goldens.sh
bench/                 recorded benchmark baseline
.github/workflows/     CI: fmt, clippy, tests on Linux/macOS/Windows, per-frame trace comparison
```

![platformer](docs/img/platformer.png)
![arena](docs/img/arena.png)

(Both screenshots come from `--headless --autopilot` runs: a bot plays through the same `Input` a human uses.)

## Build and run

You need Rust 1.88 or newer ([rustup.rs](https://rustup.rs)). Nothing else on Windows and macOS: no SDL2, no CMake, no
MSYS2. On Linux the sound card and controller support need the ALSA and udev headers once
(`sudo apt install libasound2-dev libudev-dev pkg-config` on Debian and Ubuntu); without them, build with
`--no-default-features --features window,parallel`.

```sh
cargo run --release -p prism-games --bin prism_demo     # platformer (window)
cargo run --release -p prism-games --bin prism_arena    # arena shooter (window)
cargo run --release -p prism-games --bin prism_hello    # the 40-line example

cargo test --workspace                                   # unit + reference + golden tests
cargo clippy --workspace --all-targets -- -D warnings    # lint-clean
```

Anywhere, including CI and over SSH (no display needed):

```sh
cargo run --release -p prism-games --bin prism_arena -- --headless --autopilot --frames 3600 --shot 1800 shot.png
cargo run --release -p prism-games --bin prism_demo  -- --headless --autopilot --frames 1800 --shot 900  shot.png
```

**Platformer controls:** A/D or arrows move · Space/W/Up jump · S/Down + jump drops through a plank ·
left click spawns a crate, right click a bouncy ball · P pause · R reset · F1 stats · F2 collider/contact
overlay · Esc quit.

**Arena controls:** WASD/arrows move · mouse aims · hold left click to fire · Space/Shift dash (brief
invulnerability) · P pause · Enter/click start and retry · T title (on the game-over screen) · F1/F2
debug · Esc quit. Five enemy types (chasers, tanks, line-of-sight gunners, splitters, telegraphed
chargers), four pickups, endless waves, combo scoring.

**Gamepad** (both games; needs an input source, see "Not included"): left stick or D-pad moves, south button jumps (platformer)
or confirms, right stick aims, right trigger / right bumper / west button fires, east button or left bumper dashes, Start
pauses, Back restarts or returns to the title. **Touch** (arena): left half of the screen is a floating stick, a finger held
on the right half aims there and fires, DASH and pause buttons on the right edge; a tap clicks menus. The keys, pad buttons
and sticks are all data (`data/*/*.inputmap`), and scripts drive them headless (`--input`, `docs/DATA_FORMATS.md`).
Sound: `docs/AUDIO.md`; `--audio-dump out.wav` writes what a headless run played.

**Flags every game accepts** (`crates/prism/src/harness.rs`):

| flag | meaning |
|---|---|
| `--headless` | software renderer, no window; runs `--frames N` frames then exits |
| `--autopilot` | a bot plays through the same `Input` a human uses |
| `--shot F PATH` | save a PNG at frame F (repeatable; warns if F is never reached) |
| `--press F KEY` | tap a key at frame F in headless mode, e.g. `--press 600 p` |
| `--input FILE` | replay keys, gamepad and touch events, one per line (`FRAME KEY down`, `FRAME pad south tap`, `FRAME touch 1 tap 100 50`) |
| `--audio-dump PATH` | headless: write everything the game played to PATH as a 48 kHz stereo WAV; the report always has an audio hash |
| `--size WxH`, `--seed N` | resolution and RNG seed |
| `--hash` | print the frame hash and the state hash |
| `--verify-determinism` | run twice from scratch; exit 3 unless both runs match |
| `--expect-state-hash HEX` | exit 4 unless the final state hash equals `HEX` |
| `--state-trace PATH` | write one state hash per frame (diff two traces to find the first desync) |
| `--colliders`, `--stats`, `--no-adaptive` | start with the F2 / F1 overlays on; disable the quality ladder |
| `--no-sound`, `--no-gamepad` | windowed: do not open the sound card; do not read real controllers (headless runs never do either) |

Arena extras: `--map FILE` (custom arena, see below), `--difficulty PCT` (25 to 400), `--no-title`,
`--expect-wave N`, `--expect-score N`. The platformer adds `--expect-coins N`. Numbers are parsed strictly
(`--frames abc` is an error, not silently 0). Exit codes: 0 ok · 1 fatal · 2 an `--expect-*` check
failed · 3 not deterministic · 4 state-hash mismatch · 64 bad command line.

### Windows

Plain `cargo build --release` in PowerShell or cmd. The window backend is `winit` + `softbuffer`
(pure Rust, no DLLs to ship). To build the headless-only engine, which has no windowing dependencies at all:

```sh
cargo build --release -p prism --no-default-features
```

Cargo features of the `prism` crate, all default: `window` (winit + softbuffer), `parallel` (rayon bands for
the rasteriser), `sound` (plays through the sound card with `cpal`, `docs/AUDIO.md`) and `gamepad` (reads real controllers
with `gilrs-core`, the small layer under `gilrs`, without its 200 KB controller database; see `docs/HANDOFF_R2_R3.md` for which pads that covers). The output of a headless run, frame hashes and audio hashes included, is bit-identical with or without any
of them: the last two are only ever opened by a windowed run. If a build must stay as small as possible, drop them:
`cargo build --release -p prism --no-default-features --features window,parallel` (a game crate lists the same features
on its `prism` dependency with `default-features = false`).

### Shipping a build

```sh
scripts/package.sh        # Linux / macOS  ->  dist/prism-<version>-<os>-<arch>.zip + .sha256
.\scripts\package.ps1     # Windows (PowerShell)
```

The release profile uses thin LTO, one codegen unit, `panic = "abort"` and `strip = "symbols"`; on Windows the C
runtime is linked statically (`.cargo/config.toml`), so the executables need no Visual C++ redistributable and import
only Windows system DLLs. Measured on Linux (x86-64): `panic = "abort"` shrank `prism_hello` from 4.56 MB to 4.09 MB and
`strip` to 3.20 MB, with identical goldens; the benchmark differences between the three builds were inside the machine's
noise (the strip step cannot change generated code). Windows sizes (about 1 MB with symbols in the `.pdb`) are **not
re-measured since the sound card and controller dependencies were added**; check with
`Get-ChildItem target\release\*.exe | Select-Object Name, Length` and `dumpbin /dependents prism_hello.exe`.

The executables are **not code-signed**. Windows SmartScreen may show "Windows protected your PC" the first time one is run
(an unsigned program without download reputation): choose *More info*, then *Run anyway*. Signing needs a paid
certificate and is deliberately not part of this project.

## Hello, Prism

```rust,no_run
use prism::prelude::*;

struct Hello { player: Entity }

impl Scene for Hello {
    fn on_enter(&mut self, e: &mut Engine) {
        e.spawn_static_rect(vec2(0.0, 200.0), vec2(2000.0, 80.0), Color::from_hex(0x3A5A40), 0);
        self.player = e.spawn_dynamic_rect(vec2(0.0, -100.0), vec2(40.0, 40.0), Color::from_hex(0xFFB703), 1.0);
        e.world.insert(self.player, CameraTarget::default());
        e.input.bind("left", &[Key::A, Key::Left]);
        e.input.bind("right", &[Key::D, Key::Right]);
        e.input.bind("jump", &[Key::Space, Key::W, Key::Up]);
    }

    fn on_update(&mut self, e: &mut Engine, _dt: f32) {
        let walk = 300.0 * e.input.axis("left", "right");
        let jump = e.input.action_pressed("jump");
        let on_ground = e.world.get::<RigidBody>(self.player).is_some_and(|b| b.on_ground);
        if let Some(vel) = e.world.get_mut::<Velocity>(self.player) {
            vel.linear.x = walk;
            if on_ground && jump { vel.linear.y = -620.0; }
        }
    }
}

fn main() {
    let mut engine = Engine::new(EngineConfig { title: "Hello Prism".into(), ..Default::default() }).unwrap();
    engine.set_scene(Box::new(Hello { player: NULL_ENTITY }));
    engine.run();
}
```

(`crates/prism-games/src/bin/prism_hello.rs` is this program plus a headless fallback.)

## How it fits together

**Frame loop** (`Engine::step`): poll input → *n* fixed steps at 60 Hz (`Scene::on_fixed_update` → physics →
`Scene::on_physics_event` for each event → lifetimes) → `Scene::on_update(dt)` (input handling lives here) →
animation, particles, camera → render. Sprites are drawn **interpolated** between the last two fixed steps, so
motion is smooth at any refresh rate. `Engine::step(0.0)` advances exactly one fixed step per frame: runs are
bit-for-bit reproducible.

**ECS** (`ecs.rs`): generational `Entity` handles (stale handles are detected), sparse-set component pools
(dense, cache-friendly), closure queries: `world.each::<(&mut Velocity, &RigidBody)>(|e, (v, b)| ...)`.
Structural changes (create, destroy, insert, remove) cannot happen inside a query callback: the world is mutably
borrowed for its duration, so the compiler rejects it. Collect the entities first, then change the world. (The C++
version allowed some of this at run time and documented the pitfalls; here they are compile errors.)

**Physics** (`physics.rs`): boxes and circles (no rotation), static/kinematic/dynamic bodies, uniform-grid
broadphase, sub-stepped sequential impulses with restitution and Coulomb friction, triggers, layers/masks,
one-way platforms, contact flags (`on_ground`, `on_wall_left`, ..., `ground_velocity` for moving platforms),
raycasts and rectangle queries. Collision, trigger and fault events are delivered *after* the step, through
`Scene::on_physics_event`, so handlers can freely create and destroy entities. (This replaces the C++
`EventBus`; see the migration notes.)

**Rendering** (`renderer.rs`, `software_renderer.rs`, details in `docs/RENDERING.md`): `Renderer` is a small
trait (rects, lines, circles, textured quads, batched `draw_sprites` with rotation and blend modes, readback).
Backends: `SoftwareRenderer` (headless) and the same rasteriser in a window (`Backend::Window`, winit +
softbuffer). `Backend::Auto` opens a window and falls back to headless if none is available;
`PRISM_BACKEND=software|window|auto` overrides it. The rasteriser is multithreaded yet bit-identical at any
thread count. A built-in 5x7 bitmap font provides `draw_text`.

**Determinism** (`docs/DETERMINISM.md`): no fused multiply-add and no fast-math (Rust guarantees both), `prism::fm`
maths instead of libm, `Engine::state_hash()`, and golden hashes for every example run.

**Scene lifecycle** (`engine.rs`): `set_scene()` takes effect at the start of the next step. By default each scene
starts from a clean slate: the previous scene's entities, particles, camera state and physics settings (restored
to `EngineConfig::physics`) are discarded, and `time_scale`/`paused` return to normal. Opt out with
`EngineConfig::reset_world_on_scene_change = false`. A scene can restart itself with `engine.reset_world()`.
During a callback the scene itself is detached from the engine, so `engine.scene::<T>()` is `None` there and
`set_scene` is queued.

**Time control:** `engine.time_scale` (slow-motion, hit-stop, fast-forward) and `engine.paused` scale fixed steps,
animation, particles and camera; `Scene::on_update` still runs every frame with the *unscaled* dt, so menus and
unpausing keep working. Both are deterministic.

**Resources:** `engine.cached_texture(key, make)` uploads an image once however often a scene is re-entered.

**Robustness contract:** non-finite values never reach the simulation. A NaN/inf frame time acts like `step(0.0)`;
a NaN position or velocity on a body is repaired by physics (last good position / zero velocity) and reported as a
`PhysicsFault` event plus `physics.faults()`; a collider with non-finite geometry sits the step out; an invalid
`EngineConfig` returns `Err(EngineError)` naming the problem; `Animator` tolerates zero columns and edited clip lists.
Image loading is bounded (a PNG header that claims gigabytes is refused, not allocated).

**Also included:** `Tilemap` (ASCII loader, merged static colliders, culled drawing), `Animator` (sprite-sheet
clips), `ParticleSystem`, `Camera2D` (smooth follow, bounds, trauma shake), action-mapped `Input`, PNG load/save
(`image.rs`, on the `png` crate), `AtlasBuilder` (MaxRects), a quality ladder that keeps the frame rate on slow machines.

## Make your own game

Copy `crates/prism-games/src/arena/` (data-driven) or `src/demo/`, plus the one-line `src/bin/prism_arena.rs`. A game is a `Game` impl plus scenes;
the harness gives it every flag above, headless runs and the determinism check:

```rust,ignore
use prism::harness::{CommonOptions, Game};
use prism::prelude::*;

struct MyGame;
impl Game for MyGame {
    type Options = ();
    const BINARY: &'static str = "my_game";
    const TITLE: &'static str = "My Game";
    const TAG: &'static str = "my_game";
    fn make_scene(common: &CommonOptions, _: &()) -> Result<Box<dyn Scene>, String> {
        Ok(Box::new(MyScene::new(common.autopilot)))
    }
}
fn main() -> std::process::ExitCode { prism::harness::run_game::<MyGame>() }
```

Arena specifics, all plain data in `prism_arena/data.rs`:

- **New enemy:** add an `enemy NAME` block to `crates/prism-games/data/arena/arena.balance` (stats, behaviour
  `chase`/`kite`/`charge`, wave cost, first wave, split rules) and a picture for it, `art/enemyN.png`, 96x24 (four frames
  of 24x24); list the picture in `FILES` (`arena/mod.rs`) so it is built into the program too (`--data DIR` needs only
  the file). Waves, spawning and scoring pick it up; a unit test checks the table and the pictures are consistent.
- **New arena:** write an ASCII file (`#` wall, `.` floor, `P` player start, `S` enemy spawn) and run
  `prism_arena --map my_arena.txt`. It is validated on load with the exact row and column of any mistake: ragged
  rows, unknown tiles, open borders, missing/duplicate `P`, and spawns that cannot be reached from the start. See
  `crates/prism-games/maps/crossroads.txt`.

## Testing

`cargo test --workspace` runs about 215 tests:

- **Unit tests** in every module (ECS against a randomised reference model, rasteriser primitives, atlas packer,
  CLI parser, arena data layer: table consistency, wave planner properties, map validation, pathfinding; platformer
  level geometry).
- **Reference tests against the C++ original** (`crates/prism/tests/`): physics scenarios, the atlas packer, the
  `fm` maths and the renderer replay recorded C++ output; PNG decoding is checked against files from an
  independent encoder (all colour types and all five scanline filters) plus corrupted-stream cases.
- **Engine lifecycle tests** (scene switching, time control, non-finite input, overlays, screenshots).
- **End-to-end golden runs** (`crates/prism-games/tests/golden.rs`): a bot plays each game headlessly and the final
  state hash must equal the value in `tests/golden/runs.txt`, which is the value the C++ build produces. The suite
  also covers the CLI contract: exit codes, screenshots, traces, malformed maps.
- A window smoke test (`xvfb-run -a cargo test -p prism --test window_smoke -- --ignored`) that needs a display server.

Beyond `cargo test`, the port was checked against a **C++ reference build** with a 26-run differential matrix
(the final result line, with its frame hash and state hash, must be identical) and per-frame `--state-trace` comparison over about 10,100 frames
including death and retry. The test suites pass with `--no-default-features`, `--features parallel` and
`--features window` as well.

## Performance

`prism_bench` measures the ECS, the physics engine, the renderer and state hashing:

```sh
cargo run --release -p prism-games --bin prism_bench -- --repeat 5
cargo run --release -p prism-games --bin prism_bench -- --filter render --write mine.txt
cargo run --release -p prism-games --bin prism_bench -- --baseline mine.txt --threshold 5
```

Best-of-N timing; on a shared or laptop machine the noise is bigger than 5%, so gate only on a quiet one.
Same 2-core sandbox, C++ (`g++ -O2`) and Rust (release, thin LTO) built and run back to back, best of 5:

| benchmark | C++ 0.4.1 | Rust 0.5.0 |
|---|---|---|
| ECS iterate, 1M entities (ns/entity) | 2.51 | 2.80 |
| ECS iterate after 200k create/destroy cycles | 2.18 | 2.45 |
| ECS create + destroy a pair (ns) | 107 | 67 |
| physics, 1000 bodies (ms/step) | 1.81 | 1.07 |
| physics, 3000 bodies (ms/step) | 14.6 | 9.7 |
| 5000 sprites, 1280x720 (ms/frame) | 1.75 | 2.84 |
| 5000 sprites, 1920x1080 | 1.97 | 2.61 |
| 2000 alpha rects, 1280x720 | 1.94 | 3.11 |
| idle scene, frame skipping (ms/frame) | 0.74 | 0.64 |
| mixed engine frame, 640x360 | 0.70 | 0.58 |
| state hash, 100k entities (ms) | 10.2 | 10.3 |

**Read this with care:** the sandbox is noisy (successive runs of the *same* binary moved by 20 to 40%, and a
second C++ run gave 1.35 ms / 20 ms for the physics rows), so only differences of about 1.5x or more mean anything.
What holds across runs: physics and the engine frame are as fast or faster in Rust. The initial v0.5.0 baseline
in `bench/baseline_v0.5.0_sandbox.txt` used scalar rasteriser code (1.2 to 1.6x slower at 720p+). SSE2/NEON SIMD
kernels were tried and removed: they gained 1.1 to 1.3x, under the 1.3x gate, and needed `unsafe` outside `ecs.rs`
(see `docs/RENDERING.md` and `bench/SIMD_AB_linux_sandbox.txt`).

## Verified, and not verified

**Verified on Linux** (x86-64, Rust 1.97, 2 cores): all tests, clippy `-D warnings` and `rustfmt` clean in every feature
combination, goldens equal to C++, 26-run differential matrix with 0 differences, per-frame traces equal to C++, the
window backend under Xvfb (opens, draws, polls, presents), and the sound card path against a fake ALSA device (the
stream opens, a 600 ms test tone arrives intact, a missing device only prints a message, `--no-sound` and `--no-gamepad`
skip their layer). The sound pump's behaviour around stalls and late starts is tested on a virtual clock with the real
ring and pump (`audio_device.rs`, tests with `Sim`).

**Verified on Windows** (x86-64, MSVC, PowerShell 5.1, a Realtek sound card; run by the owner on 13 Dec 2026, all four
default features `window`, `parallel`, `sound`, `gamepad`):
- `cargo run --release` of `prism_demo`, `prism_arena` and `prism_hello` builds and runs: a 1280x720 window
  (`backend=software-window`, 60 Hz). The static-CRT configuration in `.cargo/config.toml` builds and links.
- Sound from a real speaker: `cpal` 0.18 opened the default device through WASAPI (48000 Hz, 2 channels, `f32`) and the
  games were heard, clean. Every run also printed "the device ran dry 2 time(s)" at exit, with 0 to 261 frames dropped;
  `docs/AUDIO.md` explains what that was and what was changed because of it.
- `gilrs-core` 0.6 (Windows Gaming Input) compiles, links and starts without a message. **No controller was plugged in**
  (no `controllers:` line was printed), so a physical pad is still unverified.
- `cargo test --workspace`: 437 passed, 0 failed. This includes the tests against the C++ engine (bit-for-bit: `fm`,
  physics, rasteriser, atlas, PNG fixtures), the golden-hash runs, the agent tools and the allocation-free test. Ignored
  on purpose: the real-sound-card beep, the three window tests that need `--ignored`, and four documentation blocks.
- **The same inputs give the same hashes on Windows MSVC and Linux**: `prism_arena --headless --autopilot --frames 3600`
  (frame hash `8d06bfc02a345e57`, state hash `40dfb11255855412`) and `prism_demo --headless --autopilot --frames 1800`
  (`08c8f5c0b998457f`, `099e9e682607b3ec`) are identical on both.
- `prism_bench` runs; its numbers are in `bench/prism_bench_windows_owner_pc.txt` (the CPU was not recorded; run
  `scripts\record_machine.ps1` next to it).

**Not verified**: input from a physical controller on any OS; a touch screen; the Windows executable size with the sound and
controller dependencies against the 2 MB cap (check with `Get-ChildItem target\release\*.exe | Select-Object Name, Length`
or the CI job `executable size`; `docs/HANDOFF_R2_R3.md` says what to switch off if it fails); the three Windows window
tests (`cargo test -p prism --test window_smoke --test window_idle --test window_ladder -- --ignored`) and the real-card
beep (`cargo test -p prism --lib a_beep -- --ignored --nocapture`); the declared minimum Rust version 1.88 (no dependency
in `Cargo.lock` declares a minimum above 1.88, and the CI has a job for it, but only 1.97 was available here) and Clippy
on Rust 1.100 for `prism-games`; macOS and ARM64 (the CI workflow covers them); GitHub Actions on the current code; a real
monitor's behaviour beyond the one window that was opened (high-DPI scaling, multi-monitor). The change to the sound pump
(stale audio after a stall, what the exit line reports) is checked in simulation only; hearing it on the Windows machine
is the open check. Not ported by design: the SDL2 window backend, the OpenGL/GLES backend, SDL_Renderer (see
`docs/MIGRATION.md`). Licence: MIT (see `LICENSE`).

## Not included (yet)

Scripting, physics
rotation / angular dynamics (sprites can rotate, colliders stay axis-aligned), scene serialisation, replay and rollback,
GPU rendering, web/mobile builds, text beyond the built-in bitmap font, networking. See `docs/ROADMAP_STATUS.md`.
