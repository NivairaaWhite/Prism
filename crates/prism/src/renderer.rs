//! [`Renderer`]: the engine's drawing + window abstraction. All coordinates are screen-space pixels
//! (origin top-left). The world->screen transform is done by the engine and camera.
//!
//! Backends:
//! * [`SoftwareRenderer`](crate::software_renderer::SoftwareRenderer): the CPU rasteriser. Headless
//!   (tests, CI, servers) and the *reference*: pixel output is the same on every machine and at
//!   every thread count.
//! * `WindowRenderer` (feature `window`): the same rasteriser presented in a native window.
//!
//! Two ways to draw:
//! * immediate primitives: [`fill_rect`](Renderer::fill_rect), [`draw_line`](Renderer::draw_line),
//!   [`fill_circle`](Renderer::fill_circle), [`draw_texture`](Renderer::draw_texture) and the text helpers;
//! * [`draw_sprites`](Renderer::draw_sprites): a whole slice of [`SpriteInstance`] (rotation +
//!   blend modes) in one call. The engine builds its world pass from this.
//!
//! Drawing order is submission order (painter's algorithm); a backend may defer execution until
//! `flush` / `end_frame` / `capture`, but the result is always as if every call ran immediately.

use std::fmt;

use crate::font::{FONT_CELL_H, FONT_CELL_W, font_glyph_rect, make_font_atlas};
use crate::image::Image;
use crate::input::Input;
use crate::types::{BlendMode, Color, IRect, Rect, TAU, TextureId, Vec2, maxf, vec2};

/// Which renderer [`create_renderer`] builds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backend {
    /// A window when the `window` feature is compiled in, otherwise headless.
    #[default]
    Auto,
    /// Headless CPU rasteriser (no window).
    Software,
    /// The CPU rasteriser presented in a native window.
    Window,
}

/// One textured quad for [`Renderer::draw_sprites`]. Screen-space pixels, origin top-left, +Y down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteInstance {
    /// Destination rectangle (exact corners: neighbouring tiles share edges).
    pub dst: Rect,
    /// Radians about the rectangle's centre; positive turns clockwise on screen.
    pub rotation: f32,
    /// Texel rectangle; `w == 0` means the whole texture.
    pub src: IRect,
    pub tint: Color,
    /// `0` = untextured: a flat `tint`-coloured quad.
    pub texture: TextureId,
    pub blend: BlendMode,
    pub flip_x: bool,
    pub flip_y: bool,
}

impl Default for SpriteInstance {
    fn default() -> Self {
        SpriteInstance {
            dst: Rect::default(),
            rotation: 0.0,
            src: IRect::default(),
            tint: Color::WHITE,
            texture: 0,
            blend: BlendMode::Alpha,
            flip_x: false,
            flip_y: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    /// Sprites + rects drawn last frame.
    pub quads: u32,
    /// Runs of commands sharing texture + blend mode.
    pub batches: u32,
    /// Raster jobs issued.
    pub draw_calls: u32,
    /// Software: nothing changed, the previous frame was kept.
    pub skipped_unchanged: bool,
}

/// A renderer could not be created (no display, unsupported backend...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RendererError(pub String);

impl fmt::Display for RendererError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RendererError {}

pub trait Renderer {
    fn name(&self) -> &'static str;
    fn width(&self) -> i32;
    fn height(&self) -> i32;

    fn create_texture(&mut self, img: &Image) -> TextureId;
    fn destroy_texture(&mut self, id: TextureId);
    /// Replaces the pixels (and size) of an existing texture, keeping its id, so sprites that already
    /// use it pick up the new picture: what hot reload needs. `false` if the id is unknown or the
    /// image empty.
    fn update_texture(&mut self, id: TextureId, img: &Image) -> bool;

    fn begin_frame(&mut self, clear: Color);
    /// Finishes the frame (and presents it, for windowed backends).
    fn end_frame(&mut self);

    fn fill_rect(&mut self, r: Rect, c: Color);
    fn draw_line(&mut self, a: Vec2, b: Vec2, c: Color);
    fn fill_circle(&mut self, center: Vec2, radius: f32, c: Color);
    /// `src.w == 0` means the whole texture. `tint` multiplies texel colour and alpha.
    fn draw_texture(&mut self, tex: TextureId, src: IRect, dst: Rect, tint: Color, flip_x: bool, flip_y: bool);

    /// A whole slice of sprites in submission order. The default draws each one with
    /// `draw_texture` / `fill_rect` (no rotation or blend modes); real backends override it.
    fn draw_sprites(&mut self, sprites: &[SpriteInstance]) {
        for q in sprites {
            if q.texture != 0 {
                self.draw_texture(q.texture, q.src, q.dst, q.tint, q.flip_x, q.flip_y);
            } else {
                self.fill_rect(q.dst, q.tint);
            }
        }
    }

    /// Renders at a fraction of the window resolution (0.25 .. 1) and scales up with
    /// nearest-neighbour: the knob the quality ladder turns to hold the frame budget. Coordinates
    /// stay in window pixels.
    fn set_render_scale(&mut self, _scale: f32) {}
    fn render_scale(&self) -> f32 {
        1.0
    }
    /// Worker threads for the rasteriser; `0` = automatic.
    fn set_thread_count(&mut self, _threads: usize) {}
    fn stats(&self) -> RenderStats {
        RenderStats::default()
    }
    /// Milliseconds this renderer spent *waiting* (vsync pacing, a minimised window) inside the frame
    /// since the last call, then resets to zero. The quality ladder subtracts it: a frame padded out to
    /// the refresh interval by a sleep is not a slow frame, and counting the sleep would stop the ladder
    /// from ever seeing headroom. Renderers that never wait keep the default.
    fn take_pacing_wait_ms(&mut self) -> f64 {
        0.0
    }
    /// Executes anything still queued (the rasteriser defers drawing).
    fn flush(&mut self) {}

    /// Reads back the current frame (valid between `begin_frame` and `end_frame`). `None` if unsupported.
    fn capture(&mut self) -> Option<Image>;

    /// Window-system hook: feeds input events to `input`. Returns `false` when the user asked to
    /// close the window.
    fn poll_events(&mut self, _input: &mut Input) -> bool {
        true
    }
    fn set_title(&mut self, _title: &str) {}

    // ---- font plumbing (backends store the id; the helpers below use it) ----

    /// The built-in font atlas texture, or `0` before [`init_font`](Self::init_font).
    fn font_texture(&self) -> TextureId;
    fn set_font_texture(&mut self, id: TextureId);

    // ---- helpers built on the primitives above ----

    /// Uploads the built-in font once. Call after construction ([`create_renderer`] does).
    fn init_font(&mut self) {
        if self.font_texture() == 0 {
            let id = self.create_texture(&make_font_atlas());
            self.set_font_texture(id);
        }
    }

    /// Rectangle outline, `thickness` pixels wide, drawn inside `r`.
    fn draw_rect(&mut self, r: Rect, c: Color, thickness: f32) {
        let t = thickness;
        self.fill_rect(Rect::new(r.min, vec2(r.max.x, r.min.y + t)), c);
        self.fill_rect(Rect::new(vec2(r.min.x, r.max.y - t), r.max), c);
        self.fill_rect(Rect::new(vec2(r.min.x, r.min.y + t), vec2(r.min.x + t, r.max.y - t)), c);
        self.fill_rect(Rect::new(vec2(r.max.x - t, r.min.y + t), vec2(r.max.x, r.max.y - t)), c);
    }

    /// Circle outline made of `segments` line segments.
    fn draw_circle(&mut self, center: Vec2, radius: f32, c: Color, segments: u32) {
        let mut prev = center + vec2(radius, 0.0);
        for i in 1..=segments {
            let p = center + Vec2::from_angle(TAU * i as f32 / segments as f32) * radius;
            self.draw_line(prev, p, c);
            prev = p;
        }
    }

    /// Draws `text` with the built-in 5x7 font; `scale` multiplies the 6x8 pixel cell. `\n` starts a new line.
    fn draw_text(&mut self, text: &str, pos: Vec2, c: Color, scale: f32) {
        let font = self.font_texture();
        if font == 0 {
            return;
        }
        let (cw, ch) = (FONT_CELL_W as f32 * scale, FONT_CELL_H as f32 * scale);
        let mut cursor = pos;
        for chr in text.chars() {
            if chr == '\n' {
                cursor = vec2(pos.x, cursor.y + ch);
                continue;
            }
            if chr != ' ' {
                // a character outside ASCII draws the font's fallback glyph
                self.draw_texture(
                    font,
                    font_glyph_rect(chr),
                    Rect::new(cursor, cursor + vec2(cw, ch)),
                    c,
                    false,
                    false,
                );
            }
            cursor.x += cw;
        }
    }

    /// Size in pixels `draw_text` would cover.
    fn measure_text(&self, text: &str, scale: f32) -> Vec2 {
        let (mut line, mut maxw, mut lines) = (0.0_f32, 0.0_f32, 1u32);
        for chr in text.chars() {
            if chr == '\n' {
                lines += 1;
                line = 0.0;
            } else {
                line += FONT_CELL_W as f32 * scale;
                maxw = maxf(maxw, line);
            }
        }
        vec2(maxw, lines as f32 * FONT_CELL_H as f32 * scale)
    }
}

/// Builds the renderer for `backend`, with the built-in font already uploaded.
///
/// `PRISM_BACKEND=software|window|auto` overrides `Backend::Auto` (useful for bug reports and for
/// forcing the headless path).
///
/// # Errors
/// If the requested backend is unavailable (not compiled in, or no usable display).
pub fn create_renderer(
    backend: Backend,
    title: &str,
    width: i32,
    height: i32,
    vsync: bool,
) -> Result<Box<dyn Renderer>, RendererError> {
    let backend = if backend == Backend::Auto { backend_from_env().unwrap_or(backend) } else { backend };
    let _ = (title, vsync); // used by the windowed backend only
    let mut r: Box<dyn Renderer> = match backend {
        #[cfg(feature = "window")]
        Backend::Auto | Backend::Window => Box::new(crate::window::WindowRenderer::new(title, width, height, vsync)?),
        #[cfg(not(feature = "window"))]
        Backend::Window => {
            return Err(RendererError("Prism was built without the `window` feature".to_owned()));
        }
        #[cfg(not(feature = "window"))]
        Backend::Auto => Box::new(crate::software_renderer::SoftwareRenderer::new(width, height)),
        Backend::Software => Box::new(crate::software_renderer::SoftwareRenderer::new(width, height)),
    };
    r.init_font();
    Ok(r)
}

fn backend_from_env() -> Option<Backend> {
    let v = std::env::var("PRISM_BACKEND").ok()?;
    match v.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => None,
        "software" | "headless" | "cpu" => Some(Backend::Software),
        "window" | "software-window" | "cpu-window" => Some(Backend::Window),
        "gl" | "gles" | "opengl" | "sdl" | "sdl2" => {
            eprintln!("[Prism] PRISM_BACKEND='{v}' is no longer available; using the CPU renderer");
            None
        }
        _ => {
            eprintln!("[Prism] ignoring unknown PRISM_BACKEND='{v}' (use software, window or auto)");
            None
        }
    }
}
