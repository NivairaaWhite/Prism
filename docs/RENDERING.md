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

```rust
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

`EngineConfig::adaptive_quality` (on by default in windowed play with the example harness; turn off with
`--no-adaptive`) watches the frame time and steps through five levels of render scale and particle count. It steps
down only after sustained overload, steps up only after a long comfortable stretch, and backs off exponentially if a
step up does not hold. It never touches the simulation.

## Image loading

PNG decoding uses the `png` crate (the C++ build had its own inflate). Loading is bounded: a header that claims more
than 256 MiB of pixels is refused instead of allocated. Decoded images are normalised to RGBA8.

## Not verified here

Windows, macOS and Wayland-specific behaviour of the window backend (it was exercised on X11 under Xvfb only), high-DPI
scaling, real keyboard/mouse hardware, ARM.
