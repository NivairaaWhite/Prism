# Rendering

All drawing goes through the small `Renderer` trait (`crates/prism/src/renderer.rs`). The Rust port has one
rasteriser, the CPU one, and two ways to show it:

| Type | `Backend::` | Use |
|---|---|---|
| `SoftwareRenderer` | `Software` | The CPU rasteriser with no window: headless tests, CI, screenshots. |
| `WindowRenderer` | `Window` | The same rasteriser in a native window (winit), presented through softbuffer. Behind the `window` feature (on by default). |

`Backend::Auto` (the default) opens a window when the `window` feature is compiled in and a display is available,
and otherwise falls back to the headless renderer (with a message). Force one with the environment variable
`PRISM_BACKEND=software|window|auto` (handy for bug reports). The window renderer *wraps* the software one, so
the picture in the window is exactly the headless picture; the window only stretches the finished frame to the
window size (nearest-neighbour, aspect ratio kept, letterboxed) and turns OS events into `Input` state.

**Why no GPU backend?** The C++ original also had an OpenGL 3.3 / GLES 3 backend and an `SDL_Renderer` fallback. They
needed SDL2 and a GL loader, had only ever run on Mesa's software GL (never on a real GPU), and the original's own
roadmap called for deleting the `SDL_Renderer` path. They were not ported (see `MIGRATION.md`). A wgpu backend
behind a feature flag is the natural way to add one, and `Renderer` is already the seam for it.

## The sprite path

`Engine` builds one `Vec<SpriteInstance>` per frame (world + tilemaps, in z order) and submits it with a single
`Renderer::draw_sprites` call.

```rust,ignore
pub struct SpriteInstance {
    pub dst: Rect,          // exact destination corners (neighbouring tiles share edges: no seams)
    pub rotation: f32,      // radians about the centre, clockwise on screen
    pub src: IRect,         // texels; w == 0 means the whole texture
    pub tint: Color,
    pub texture: TextureId, // 0 = flat colour
    pub blend: BlendMode,   // Alpha, Additive (glow), Multiply (shadow)
    pub flip_x: bool,
    pub flip_y: bool,
}
```

In a game, set `Transform::rotation` and `Sprite::blend`; the engine does the rest. Colliders stay axis-aligned
(the rotation is visual until physics rotation lands).

## Software rasteriser

* Premultiplied RGBA8 internally; integer blending.
* Draw calls are recorded as commands, binned into 16 horizontal bands and rasterised by the job system, so the
  picture is identical for any thread count. With the `parallel` feature the bands run on a dedicated rayon pool;
  without it they run in order on the calling thread. Same pixels either way.
* The hot blend loops (`over_row`, `fill_span` alpha blend, additive row blend) use SIMD kernels in `simd.rs`
  (SSE2 on x86-64, NEON on AArch64) with a bit-identical scalar fallback. Output is identical: the renderer test
  replays command scripts recorded from the C++ engine and compares every pixel.
* **Frame skipping:** if a frame's command list (and clear colour, size, textures) hashes the same as the last drawn
  frame, nothing is rasterised and the previous pixels are re-presented (`stats().skipped_unchanged`). Static menus
  and pause screens cost almost nothing.
* **Render scale** (`set_render_scale`, 0.25 to 1): draws at a lower internal resolution and upscales with nearest
  filtering. This is what the quality ladder uses.
* Output differs from C++ v0.3.2 by at most 2/255 per channel (rounding in the premultiplied blend, a v0.4.0 change),
  and from C++ v0.4.1 not at all.

## Text

A built-in 5x7 bitmap font (`font.rs`) provides `draw_text` for ASCII (lowercase is drawn as uppercase). Anything
outside ASCII draws a `?`. One deliberate difference from C++: Rust walks the string by Unicode character, so `é`
is one `?`; the C++ version walked it byte by byte and drew two. Text that is pure ASCII (all the games') is
identical in both.

## Atlas packer

`AtlasBuilder` (`atlas.rs`) packs named images into power-of-two pages with MaxRects, a deterministic order and 1 px
of extruded padding; the layout does not depend on insertion order. `atlas.apply(&mut sprite, "name", keep_size)` points a
sprite at a region. For a sprite sheet inside an atlas set `Animator::origin_x/origin_y` to the region's `src.x/y`.
The packer is tested against layouts recorded from the C++ one.

## Quality ladder

`EngineConfig::adaptive_quality` (off in the library default; the example harness turns it on for every windowed
run and keeps it off headless so frame hashes stay reproducible; `--no-adaptive` turns it off) watches the frame
time and steps through five levels of render scale and particle count:

| level | render scale | particles |
|---|---|---|
| 0 | 100 % | 100 % |
| 1 | 100 % | 50 % |
| 2 | 75 % | 50 % |
| 3 | 50 % | 25 % |
| 4 | 35 % | 12.5 % |

It steps down only after sustained overload (smoothed frame time above 1.25 x the budget for 20 frames), steps up
only after 240 comfortable frames (below 0.85 x the budget), and doubles the wait when a step up does not hold, so a
scene that is really too heavy settles instead of flapping. It never touches the simulation or the state hash.

**What it measures.** The *work* of a frame: the time inside `Engine::step` minus the time the renderer spent
waiting on purpose (`Renderer::take_pacing_wait_ms`: vsync pacing and the minimised-window sleep). Wall-clock frame time
cannot be used: pacing pads every frame to the refresh interval, so a light scene still reports 16.7 ms and the
ladder would never see headroom. (Found by testing in a real window: before this was fixed the ladder stepped down
fine and then stayed at the floor for ever. `crates/prism/tests/window_ladder.rs` is the regression test.)

**Verified** (Linux, Xvfb, 1280x720 window with vsync pacing): a scene of 400 changing full-screen translucent layers
for 300 frames drives the scale 1.00 to 0.35 in four steps; once the layers stop it climbs back to level 0 within the
test's 2,200 frames. Run it with
`xvfb-run -a -s "-screen 0 1400x900x24" cargo test -p prism --test window_ladder -- --ignored --nocapture`.
**Not verified:** Windows. To check there, run `prism_demo.exe --autopilot --size 3840x2160 --frame-report` and read
the `[Prism] quality level N` lines on stderr.

## Smoothness: frame times, pacing, idle cost

* `Engine::frame_stats()` is a log-scale histogram of wall-clock frame times (no allocation, percentiles within about
  4 %). `--frame-report` prints `frames, mean, p50, p99, max, spread` when a run ends; `spread` is p99 / p50 and the
  target for a paced, windowed run is **1.5 or less**. `--frames N` now also ends a *windowed* run after N frames.
* Measured on Linux (Xvfb, 1280x720, vsync pacing, 900 frames of `prism_demo --autopilot`): mean 16.667 ms, p50 16.743,
  p99 16.743, max 19.6, **spread 1.00**. At 2560x1440, still inside the budget: p99 19.07, spread 1.14.
  Heavy scenes widen it by design while the ladder reacts (3840x2160: spread 2.3).
* Pacing (`pacing.rs`): the deadline advances by exactly one period (no drift), a frame more than one period late
  restarts the schedule instead of bursting to catch up, and the last 250 microseconds of each wait are spent spinning
  because an OS sleep can overshoot. The spin costs about 0.4 % of a core at 60 Hz; `PRISM_PACING_SPIN_US=0` turns it
  off (pure sleep) and larger values trade CPU for steadiness, so it can be tuned on a machine without rebuilding.
  **Windows is not measured**: run `scripts/measure.ps1` with `--frame-report` and compare spreads at
  `PRISM_PACING_SPIN_US` of 0, 250 and 1000.
* Idle cost: an unchanged picture is not rasterised (frame skipping, existing) **and now not copied to the window
  either** (`WindowRenderer::present_count`, tested by `tests/window_idle.rs`), except after the first frame, an
  expose or a resize. A minimised window is held to 30 frames per second even without vsync. Measured with
  `scripts/measure.sh`: the static `prism_hello` scene costs **1.7 to 1.8 % of one core** (1.4 % with the spin off),
  14.8 MB peak memory (Linux, Xvfb; the proposed target is 2 %).

## SIMD (decision pending)

`simd.rs` has SSE2 and NEON kernels behind a bit-identical scalar fallback, the only `unsafe` outside `ecs.rs`
(roadmap decision #2 asked for approval first; it has not been given). It is bit-identical (kernel tests, every thread
count, reference tests and goldens) but misses the roadmap's speed gate: scalar / SIMD time in a same-machine
alternating A/B is **1.22 to 1.33x** for sprites at 720p and **1.12 to 1.19x** for alpha fills (gate: 1.3x on both),
1.4x at 640x360. The scalar reference is already a packed two-lane integer loop, which is why SSE2 adds little.
Raw numbers: `bench/SIMD_AB_linux_sandbox.txt`. The NEON path has never been compiled or run. Nothing was removed;
the code stays until you decide.

## Low-end approximation

One core only (`taskset -c 0`, Linux sandbox): 2,000 sprites at 640x360 take 1.12 ms per frame, `prism_demo` 0.68 ms
median and `prism_arena` 1.76 ms median per headless frame (`bench/LOWEND_linux_sandbox_one_core.txt`). That is
one fast core of a server CPU, not the tier L machine, which still has to be chosen and measured.

## Image loading

PNG decoding uses the `png` crate (the C++ build had its own inflate). Loading is bounded: a header that claims more
than 256 MiB of pixels is refused instead of allocated. Decoded images are normalised to RGBA8.

## Not verified here

Windows, macOS and Wayland-specific behaviour of the window backend (it was exercised on X11 under Xvfb only), high-DPI
scaling, real keyboard/mouse hardware, ARM.
