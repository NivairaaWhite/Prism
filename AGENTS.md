# AGENTS.md: building a game with Prism

Prism is a small 2D game engine in Rust (Cargo workspace, Rust 1.88+, no system libraries). The simulation is
**deterministic**: the same seed, inputs and frame count always give the same world, bit for bit. That is what makes
it easy to work on without a screen: you run the game headless, read a JSON report, look at a world dump and a
screenshot, and repeat.

If this file and the code disagree, the code is right; please fix this file.

## The loop

```sh
cargo build -p prism-games --bins                      # compile (cargo check is faster while editing)
cargo run -q -p prism-games --bin prism_demo -- \
    --headless --autopilot --size 640x360 --frames 600 \
    --report /tmp/report.json --shot 599 /tmp/last.png --dump-state /tmp/world.json
```

The same flags work on every game binary of `prism-games`: `prism_hello` (the smallest scene: two boxes on the
ground, no bot), `prism_demo` (platformer, has `--autopilot`) and `prism_arena` (top-down shooter, has `--autopilot`,
also `--map FILE`). `prism_bench` is the benchmark tool, not a game. `--autopilot` on a game without a bot is accepted
and does nothing, although the report still says `"autopilot": true`. A cold `cargo build` takes about 1.5 minutes and
a cold `cargo test --workspace` about 2.5; that is compiling, not a hang.

* **`/tmp/report.json`** says whether the run passed (`"status": "pass"`), its exit code, both hashes, which
  screenshots were taken and every problem found (`"problems": []` when there are none). Read this first.
* **`/tmp/world.json`** is every live entity with its components (position, velocity, collider, sprite, ...) and the
  scene's own facts, after the last frame (or `--dump-at FRAME`). Use it to *see* what the simulation did.
* **`/tmp/last.png`** is the picture at frame 599, if you can look at images.
* The command prints one result line: `[game] N frames, <summary>, frame hash H, state hash S`.

Exit codes: `0` ok, `1` fatal error (for example a file could not be written), `2` the game's own check failed,
`3` not deterministic, `4` state hash differs from `--expect-state-hash`, `64` bad command line, bad input script or
bad map. Errors from the command line, input scripts and maps look like `file:line:column: what is wrong` followed by
`fix: what to do`; do what the fix line says. (A failing `cargo test` assertion is plain Rust: read the line it names.)

### Flags every game has

| flag | what it does |
|---|---|
| `--headless` | software renderer, no window; runs `--frames N` (default depends on the game) and exits |
| `--autopilot` | the game's bot plays, through the same input a person uses (if the game has one) |
| `--frames N`, `--size WxH`, `--seed N` | length, resolution, RNG seed |
| `--shot F PATH` | PNG of frame F (repeatable) |
| `--press F KEY` | tap KEY at frame F (down for 3 frames); repeatable |
| `--input FILE` | replay input: one event per line, `FRAME KEY ACTION` (ACTION is `down`, `up` or `tap`), a gamepad line such as `FRAME pad south tap` / `FRAME pad leftx 0.5`, or a finger such as `FRAME touch 1 down 100 200` (`docs/DATA_FORMATS.md`); `#` starts a comment |
| `--audio-dump PATH` | headless: write everything the game plays to PATH as a WAV; the report always has an `audio` hash (`docs/AUDIO.md`) |
| `--no-sound`, `--no-gamepad` | windowed only: do not open the sound card / do not read real controllers (headless runs never do) |
| `--report PATH` | write the outcome of the run as JSON (also written when the command line itself was wrong) |
| `--dump-state PATH` `--dump-at FRAME` | JSON snapshot of the world after FRAME's step (default: the last frame) |
| `--state-trace PATH` | one state hash per frame; diff two traces to find the first frame two runs disagree |
| `--verify-determinism` | run twice from scratch; exit 3 unless identical |
| `--expect-state-hash HEX` | exit 4 unless the final state hash equals HEX (a golden test in one flag) |
| `--frame-report` | wall-clock frame times (p50/p99/max); adds a `timing` object to the report |

Example input script (`run.txt`), replayed with `--input run.txt`:

```text
# walk right for a second, then jump
10  right down
70  right up
72  space tap
```

Key names: letters and digits, `f1` to `f12`, `left right up down`, `space`, `enter`, `escape`, `tab`,
`backspace`, `shift`, `ctrl`. A typo gets a did-you-mean suggestion.

## A complete game in one file

This compiles and runs headless (it is checked by `cargo test`). A game is a `Scene` (what happens) plus a `Game`
(how the harness starts it); `run_game::<YourGame>()` in `main` gives it every flag above.

```rust
use prism::harness::{CommonOptions, Game, run_game_with_args};
use prism::prelude::*;

struct Walker {
    player: Entity,
    steps: i32,
}

impl Scene for Walker {
    fn on_enter(&mut self, e: &mut Engine) {
        e.spawn_static_rect(vec2(0.0, 200.0), vec2(2000.0, 80.0), Color::from_hex(0x3A5A40), 0);
        self.player = e.spawn_dynamic_rect(vec2(0.0, 100.0), vec2(40.0, 40.0), Color::from_hex(0xFFB703), 1.0);
        e.world.insert(self.player, CameraTarget::default());
        e.input.bind("left", &[Key::A, Key::Left]);
        e.input.bind("right", &[Key::D, Key::Right]);
    }

    // Variable-rate update: read input, set velocities. Physics runs later, in fixed 1/60 s steps.
    fn on_update(&mut self, e: &mut Engine, _dt: f32) {
        let dir = e.input.axis("left", "right");
        if let Some(v) = e.world.get_mut::<Velocity>(self.player) {
            v.linear.x = 300.0 * dir;
        }
        if dir != 0.0 {
            self.steps += 1;
        }
    }

    // Plain fields that affect the simulation must be hashed, or a desync in them is invisible.
    fn on_hash(&self, _: &Engine, h: &mut StateHasher) {
        h.add_i32(self.steps);
    }

    // Shows up under "scene" in --dump-state.
    fn on_dump(&self, _: &Engine, w: &mut JsonWriter) {
        w.field_i64("steps", i64::from(self.steps));
    }
}

struct WalkerGame;

impl Game for WalkerGame {
    type Options = ();
    const BINARY: &'static str = "walker";
    const TITLE: &'static str = "Walker";
    const TAG: &'static str = "walker";

    fn make_scene(_: &CommonOptions, _: &()) -> Result<Box<dyn Scene>, String> {
        Ok(Box::new(Walker { player: NULL_ENTITY, steps: 0 }))
    }
    fn summary(e: &Engine, _: &()) -> String {
        format!("steps {}", e.scene::<Walker>().map_or(0, |w| w.steps))
    }
}

// main() is `fn main() -> std::process::ExitCode { prism::harness::run_game::<WalkerGame>() }`.
// A test runs the same game headless, with scripted input, and checks the exit code:
let args = ["--headless", "--size", "160x90", "--frames", "30", "--press", "5", "d"].map(String::from);
assert_eq!(run_game_with_args::<WalkerGame>(&args), 0);
```

To add a binary: a one-line `src/bin/<name>.rs` that calls `run_game`, and a `[[bin]]` entry in
`crates/prism-games/Cargo.toml`.

## Common tasks

**A box.** `engine.spawn_static_rect(pos, size, color, z)` makes a fixed solid (`Transform`, `Collider`, fixed
`RigidBody` with friction 0.6, `Sprite`). `engine.spawn_dynamic_rect(pos, size, color, mass)` makes a body that falls,
collides, can be pushed by another dynamic body and stood on (`Transform`, `Velocity`, `Collider`, dynamic `RigidBody`,
`Sprite` at z 5). Both are already hashed. For anything else (a trigger, a one-way platform, a circle) start from one of
them and change its `Collider` or `RigidBody` fields.

**Test a scene without the harness.** Build an engine with the software renderer, install the scene, step it one fixed
step per call, and look at the world. Scripted keys are the same events `--input` replays.

```rust
use prism::prelude::*;

struct Empty;
impl Scene for Empty {}

let mut e = Engine::new(EngineConfig { backend: Backend::Software, ..EngineConfig::default() }).unwrap();
e.set_scene(Box::new(Empty));
e.spawn_static_rect(vec2(0.0, 200.0), vec2(2000.0, 80.0), Color::from_hex(0x3A5A40), 0);
let b = e.spawn_dynamic_rect(vec2(0.0, 100.0), vec2(40.0, 40.0), Color::from_hex(0xE63946), 1.0);
e.set_input_script(vec![ScriptedKey { frame: 3, key: Key::D, down: true }]);
for _ in 0..120 {
    e.step(0.0); // exactly one fixed step
}
assert!(e.world.get::<RigidBody>(b).unwrap().on_ground);
```

**Put the world in a text file.** Entities, prefabs and scenes can be data instead of Rust (format and every setting:
`docs/DATA_FORMATS.md`). `prism_hello`'s whole world is `crates/prism-games/data/hello.scene`:

```text
prism scene 1
entity ground
  Transform position=0,200
  Collider size=2000,80
  RigidBody type=static friction=0.6
  Sprite size=2000,80 color=#3A5A40
```

Load it with `let mut content = Content::new(); content.load_str("hello.scene", include_str!("hello.scene"))?;`, then
`content.spawn_scene(&mut engine.world, "hello")?` (the scene is named after the file). To edit while the game runs, use
`content.set_source(DirSource::new("data"))`, `load_file(name)` and `content.poll(engine)` in `on_update` (see "Loose
files and hot reload" in the same page; `prism_hello --data DIR` does this). A mistake in the file comes back as
`hello.scene:3:10: unknown setting 'colour' for Sprite` with a `fix:` line. Your own component becomes loadable with
`impl_load!(Pickup { value, spin => "spin_speed" });` and `content.component::<Pickup>("Pickup")`.

**Show a component in dumps.** A component of plain fields needs one line, `impl_dump!(Health { i64 hp, f32 regen });`
(kinds `f32`, `bool`, `i64`, `u64`, `usize`, `vec2`; `f32 regen => "regen_per_s"` renames a field), then
`engine.dump.register::<Health>("Health")` in `Game::register_dump`. A component with enums or nested data implements
`Dump` by hand.

**Draw a menu or HUD.** In `Scene::on_render`: `let mut ui = e.ui(vec2(16.0, 16.0)); ui.label("COINS 3"); if ui.button("Resume") { ... }`,
with `ui.panel(size, |ui| ..)`, `ui.row(|ui| ..)` and `ui.column(|ui| ..)` to lay things out (`crates/prism/src/ui.rs`, doc-tested).
A `Ui` holds only the renderer and `&Input`, so it cannot write the world: the game reacts to the `bool` a button returns,
and nothing the UI draws is in the state hash. A click is the left mouse button released over the button. Do not put UI
logic in `on_fixed_update`.

**Changing an example game.** Besides the goldens, two test files pin the example scenes:
`crates/prism-games/tests/agent_tools.rs` checks facts about the `prism_hello` dump (for example its entity count) and
`crates/prism-games/tests/alloc_free.rs` requires zero heap allocations per frame in hello, demo and arena. If you add
entities on purpose, updating the number in `agent_tools.rs` is correct; if `alloc_free` fails, that is a real
regression: fix the code, not the test.

## Rules that keep it deterministic

Break these and the golden tests fail, or worse, pass on your machine only.

1. Trigonometry and `exp`: use `prism::fm::{sin, cos, tan, atan, atan2, exp}`, never `f32::sin` and friends. Use
   `prism::types::{minf, maxf, clampf}`, not `f32::min/max/clamp`.
2. Never iterate a `HashMap` or `HashSet` in code that affects the simulation without sorting first.
3. Never read the clock, thread ids or addresses in simulation code. Randomness comes from `engine.rng` only.
4. Components of your own that change the simulation: `engine.world.track::<T>(|c, h| h.add_float(c.x))` in
   `on_enter`. Plain scene fields: `Scene::on_hash`. The engine already hashes `Transform`, `Velocity`, `Collider`,
   `RigidBody`, `Lifetime` and `Tilemap`, so anything built from the spawn helpers needs nothing more. `Sprite` is
   presentation and is deliberately not hashed.
5. Do not change the numbers in `crates/prism-games/tests/golden/runs.txt` to make a test pass. It holds five runs,
   all of `prism_demo` and `prism_arena`; `prism_hello` is not in it, so changing the hello scene cannot move a
   golden. A changed golden is either an intended gameplay change (re-record with `scripts/update_goldens.sh` and say why in the commit)
   or a determinism bug.
6. `unsafe` exists only in `crates/prism/src/ecs.rs`. Do not add it elsewhere. Do not add
   dependencies without asking. (Approved, Dec 2026: `cpal` for the sound card and `gilrs-core` for controllers, each behind
   its own default feature, `sound` and `gamepad`. They live in `audio_device.rs` and `gamepad_device.rs`, are opened
   only by windowed runs, and no simulation code may touch them.)

## Things that surprise people

* +Y is **down**. Positions are in pixels. Physics boxes and circles do not rotate (`Transform::rotation` is
  visual only).
* Structural changes (create, destroy, insert, remove) are not allowed inside `world.each(...)`: the compiler
  stops you. Collect entities first, then change the world.
* During a scene callback the scene itself is detached from the engine: `engine.scene::<T>()` is `None` there, and
  `set_scene` takes effect at the next step.
* Collision, trigger and fault events arrive in `Scene::on_physics_event` *after* the step, so handlers may spawn
  and destroy entities.
* `Engine::step(0.0)` advances exactly one fixed step per frame. Headless runs always do that; a window follows the
  wall clock. Only the first is reproducible.
* Screenshots and the frame hash come from the software rasteriser and are not part of the state hash; the *state*
  hash is the one to compare across machines.

## Where things are

| path | what |
|---|---|
| `crates/prism/src/engine.rs` | `Engine`, `Scene`, the frame loop, `state_hash`, `dump_state` |
| `crates/prism/src/harness.rs` | `Game`, the command line, headless runs, `--report` |
| `crates/prism/src/{ecs,components,physics}.rs` | world and queries, built-in components, physics |
| `crates/prism/src/{textfmt,content,assets,pak}.rs` | the text-format reader, the scene/prefab library (`Content`), file sources and change polling, the `.pak` format (tool: `prism_pack`) |
| `crates/prism/src/ui.rs` | the minimal UI toolkit: label, button, panel, row, column (`Engine::ui`) |
| `crates/prism/src/{script,dump,diag,json}.rs` | `--input` parser, world dumps, located errors, JSON writer |
| `crates/prism-games/src/{hello.rs,demo,arena}` | the three example games (smallest first); `demo` (the platformer), `arena` and `hello` take their recipes, levels, pictures, clips and keys from `crates/prism-games/data/`, folder per game (`--data DIR` or `--data FILE.pak` to read them from outside the program; `source.rs` is the three-way switch and the `embed!` macro) |
| `crates/prism-games/tests/golden/runs.txt` | golden hashes, one headless run per line (demo and arena only) |
| `crates/prism-games/tests/{golden,agent_tools,alloc_free}.rs` | the golden runner; end-to-end tests of the command-line tools; the zero-allocation check |
| `templates/game/`, `docs/FIRST_GAME.md` | a standalone game project to copy (its own Cargo workspace: build it with `--manifest-path templates/game/Cargo.toml`; CI job `template`), and the 15-minute walkthrough that uses it |
| `docs/DETERMINISM.md`, `docs/PHYSICS.md`, `docs/RENDERING.md` | the contracts in detail |
| `docs/ROADMAP_STATUS.md` | what is done and what is not (and what is UNVERIFIED) |

## Before you finish

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --no-fail-fast   # includes every golden run; without the flag the first failing test
                                        # binary stops the rest, so a later failure can hide behind an earlier one
```

All three must pass. `rustfmt` does not reflow comments: keep lines within the 120 columns of `rustfmt.toml` by hand.
Say what you ran and what you could not run.
