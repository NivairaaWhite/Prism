# From C++ (v0.4.1) to Rust (v0.5.0)

This is the porting record: how the C++ concepts map onto Rust, what was deliberately **removed**, what was
**fixed** while reading the original, and the few places where behaviour is **not** identical.

The yardstick for "the same" is bit-for-bit: the golden state hashes, the per-frame `--state-trace` and the
rendered frames of the C++ build and the Rust build are equal for every run in the test matrix (see "How equivalence
was checked" below).

## Concept map

| C++ (0.4.1) | Rust (0.5.0) |
|---|---|
| CMake + Makefile + `scripts/build_msys2.sh` | `cargo build` (workspace, edition 2024, MSRV 1.88) |
| SDL2 window, input, `SDL_main` workarounds (`platform.hpp`) | `winit` + `softbuffer` behind the `window` feature; plain `fn main` |
| `world.view<A, B>().each(...)` | `world.each::<(&mut A, &B)>(\|entity, (a, b)\| ...)`, `each_ref`, `count::<&T>()` |
| `world.add<T>(e, v)` / `get<T>(e)` returns pointer | `world.insert(e, v)` / `get::<T>(e)` returns `Option<&T>` (`get_mut` for `&mut`) |
| `EventBus` + `subscribe` lambdas that capture `this` | `Scene::on_physics_event(&mut Engine, &PhysicsEvent)`; no subscriptions, nothing can dangle |
| `Engine& e` accessors (`e.world()`, `e.input()`) | public fields (`e.world`, `e.input`, `e.physics`, ...) so disjoint borrows just work |
| `std::unique_ptr<Scene>` + `dynamic_cast` | `Box<dyn Scene>` + `engine.scene::<T>()` (a scene is detached from the engine while one of its callbacks runs; `set_scene` is queued) |
| `harness::GameSpec` with `std::function` | `harness::Game` trait (`Options`, `make_scene`, `summary`, `check`) |
| exceptions (`std::invalid_argument`, `length_error`) | `Result` (`EngineError`, `ImageError`, `Cli` errors); no panics on bad input |
| `assert` | `debug_assert!`, plus overflow checks on in every profile |
| own PNG decoder + inflate | the `png` crate (bounded), see below |
| `JobSystem` (own threads) | `JobSystem` over rayon (`parallel` feature), same fixed-chunk contract |
| `-ffp-contract=off -fno-fast-math` + a test that the flags are set | not needed: Rust never fuses and has no fast-math |
| ASan/UBSan/TSan jobs | not needed for safe code; `unsafe` is confined to the ECS query machinery (`#![deny(unsafe_code)]` everywhere else); CI runs fmt, clippy `-D warnings` and the tests instead |

## Removed

* **The SDL2, OpenGL 3.3 / GLES 3 and `SDL_Renderer` backends** (`sdl_renderer.*`, `gl_renderer.*`,
  `sdl_software_renderer.*`, `platform.hpp`, the SDL_main/MinGW link-flag workarounds in CMake and Makefile, the
  MSYS2 script, `SDL2.dll` copying). The window now comes from winit + softbuffer, so a Windows build is `cargo build`.
  The GL backend had only ever run on Mesa's software GL, and the original roadmap already said to delete the
  `SDL_Renderer` path once GL existed. **This is the one real feature loss**: there is no GPU rendering. See
  `RENDERING.md` for the way back (a `wgpu` backend behind `Renderer`).
* **`EventBus`** and everything that existed only to make it safe (`mark()` / `unsubscribe_since()`, per-scene
  subscription cleanup). Physics events are now plain data handed to the active scene.
* **The hand-written PNG decoder, inflate and encoder** (`image.cpp`, about 500 lines) in favour of the `png` crate.
  Both directions are covered by the fixture and corruption tests. A side effect: the C++ encoder wrote uncompressed
  ("stored") deflate blocks, so a 320x180 screenshot was 230 KB; the Rust one is 1.7 KB for the *same pixels*
  (decoded and compared).
* **Compiler-flag plumbing** for floating-point determinism (the language already guarantees it), the
  `PRISM_FP_PINNED` define and the tests for it.
* **Dead fields found by the Rust lints:** `name` on the arena's `EnemyDef` and `PickupDef` was only ever read by
  tests, so it is gone and the tests index by position instead.
* **C++-only guards that Rust makes impossible:** checks for using a view while adding components, null-pointer paths
  in the ECS accessors, and the `(void)argc` style leftovers the 0.3.2 notes already mention.

## Bugs and hazards found in the original

Each was reproduced or read out of the C++ source first; where a test exists it is named.

1. **Crash: destroying a texture while draws that use it are still queued.** The software renderer records commands
   and rasterises at `end_frame`, but `destroy_texture` released the texture storage immediately, so the queued sprite
   sampled freed memory. The Rust renderer flushes first. Test:
   `destroying_a_texture_mid_frame_keeps_earlier_draws_intact`.
2. **Unbounded allocation from a PNG header.** The C++ decoder sized its output from the IHDR dimensions, so a few
   dozen hostile bytes could ask for gigabytes. Loading is now limited to 256 MiB of decoded pixels, with a typed error.
   Test: `absurd_dimensions_are_refused_before_allocating`.
3. **README contradicted itself.** The layout section and the 0.4.0 notes said 120 tests while the Testing section said
   68 tests (~51,000 checks). The Rust README states how the tests are counted and was checked against `cargo test`.
4. **Order of evaluation is a hazard in C++.** Where one call consumes the RNG in several arguments, the C++
   standard leaves the order unspecified, so the simulation (and its golden hashes) would in principle depend on the
   compiler. The Rust port spells out the order GCC uses (which is what the goldens were recorded with), and Rust
   defines argument order as left to right, so it can no longer vary by compiler.

## Behaviour that is not identical

* **Non-ASCII text:** `draw_text` walks Unicode characters in Rust and bytes in C++, so `é` is one `?` instead of two.
  ASCII text is identical.
* **PNG leniency:** the `png` crate and the C++ decoder disagree on some malformed files (which of them errors and
  with what message). Every valid file, and every one in the fixtures, decodes to the same pixels.
* **`prism_hello`:** its no-window fallback message is worded differently.
* **Command line:** `--help` output and the usage-error text are byte-identical to C++ (checked).
* **Screenshot files:** same pixels, very different file bytes and size (see "Removed", PNG).
* **Performance:** see the README table. Physics is faster, the software rasteriser slower (no SIMD kernels yet).

## How equivalence was checked

* **Golden state hashes**: the five in `crates/prism-games/tests/golden/runs.txt` are the C++ values, unchanged.
* **Differential matrix**: 26 headless runs (both games, several sizes, seeds, maps, difficulties, key presses)
  executed with the C++ and the Rust binaries; the final result line of each, which carries the framebuffer hash of
  the last frame and the simulation state hash, compared. 0 differences. (A 320x180 screenshot from each build was
  also decoded and compared pixel for pixel.)
* **Per-frame traces**: `--state-trace` of both builds over about 10,100 frames, including player death and retry,
  compared line by line.
* **Reference tests** replaying data recorded from the C++ engine: physics scenarios, atlas layouts, `fm` bit patterns,
  renderer command scripts at 1 to 16 threads, PNG hashes.
* **Mutation sensitivity**: the golden tests were run against deliberately perturbed physics and gameplay to prove they
  fail when behaviour changes.

## Porting notes for game code

* Replace `world.add(e, T{...})` with `world.insert(e, T{...})`.
* A query closure cannot create or destroy entities (the world is borrowed): collect first, then act. The C++
  "deferred destroy inside a view" no longer exists.
* Take the scene out of the engine to call back into it: inside a scene callback, use `self`, not
  `engine.scene::<Self>()`.
* Physics callbacks: move the body of the `bus.subscribe<CollisionEvent>` lambda into
  `on_physics_event`, matching on `PhysicsEvent::{Collision, Trigger, Fault}`. The order is the C++ publish order.
* Use `fm::sin/cos/...` and `minf/maxf/clampf` in simulation code (see `DETERMINISM.md`).
