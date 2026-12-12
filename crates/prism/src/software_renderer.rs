//! The CPU rasteriser: the reference backend and the fast path for machines without a GPU.
//!
//! * Premultiplied alpha, exact integer blending: the same bits on every CPU and thread count.
//! * Drawing is deferred into a command list and executed in horizontal bands, one band per job,
//!   so a frame can use every core without locking (each band owns its rows). The band layout is
//!   fixed, so the picture never depends on the thread count.
//! * Fast paths: solid fills write whole rows; opaque 1:1 sprites are row copies; scaled sprites
//!   use a per-row source-column table instead of a divide per pixel.
//! * Rotated sprites, alpha / additive / multiply blending.
//! * Render scale: draw at a fraction of the window size and scale up (the quality ladder's knob).
//! * A frame whose command list is identical to the previous frame's is not redrawn.
//!
//! The finished frame is available through [`SoftwareRenderer::framebuffer`] / [`Renderer::capture`]
//! (RGBA bytes, alpha always 255).

use crate::hash::StateHasher;
use crate::image::Image;
use crate::jobs::JobSystem;
use crate::renderer::{RenderStats, Renderer, SpriteInstance};
use crate::types::{Color, IRect, Rect, TextureId, Vec2, clampf};
use crate::{fmath as fm, types::BlendMode};

// A pixel is a `u32` holding the bytes R, G, B, A in memory order on a little-endian view
// (`R | G << 8 | B << 16 | A << 24`); `to_le_bytes` makes that independent of the host.
const SHIFT_R: u32 = 0;
const SHIFT_G: u32 = 8;
const SHIFT_B: u32 = 16;
const SHIFT_A: u32 = 24;
const ALPHA_MASK: u32 = 0xFF << SHIFT_A;
const LANE_MASK: u32 = 0x00FF_00FF;

/// Coordinates this large are treated as "off screen"; protects float-to-int conversions.
const MAX_COORD: f32 = 1.0e6;
/// Fixed band count: the picture must not depend on the thread count (it cannot anyway; this keeps
/// the cost predictable).
const BANDS: i32 = 16;
/// Below this many commands a frame is not worth waking threads for (the result is identical).
const PARALLEL_MIN_COMMANDS: usize = 24;

const BLEND_ALPHA: u8 = BlendMode::Alpha as u8;
const BLEND_ADDITIVE: u8 = BlendMode::Additive as u8;

#[inline]
const fn pack(r: u32, g: u32, b: u32, a: u32) -> u32 {
    r << SHIFT_R | g << SHIFT_G | b << SHIFT_B | a << SHIFT_A
}

#[inline]
const fn alpha_of(p: u32) -> u32 {
    (p >> SHIFT_A) & 0xFF
}

#[inline]
fn to_u8(v: f32) -> u8 {
    (clampf(v, 0.0, 1.0) * 255.0).round() as u8
}

/// Exact `round(x / 255)` for `0 <= x <= 65534`.
#[inline]
const fn div255(x: u32) -> u32 {
    let x = x + 128;
    (x + (x >> 8)) >> 8
}

#[inline]
fn sane(v: f32) -> bool {
    v.is_finite() && v.abs() < MAX_COORD
}

// ───────────────────────────── pixel kernels ─────────────────────────────
// Scalar "SWAR" kernels (two colour lanes per 32-bit multiply). They define the exact result and
// are written as straight loops over slices so the compiler can vectorise them.

/// Each byte lane of `v` times `f / 255`, rounded exactly (`f` in `0..=255`).
#[inline]
const fn mul_lanes(v: u32, f: u32) -> u32 {
    let mut rb = (v & LANE_MASK) * f + 0x0080_0080;
    rb = ((rb + ((rb >> 8) & LANE_MASK)) >> 8) & LANE_MASK;
    let mut ga = ((v >> 8) & LANE_MASK) * f + 0x0080_0080;
    ga = ((ga + ((ga >> 8) & LANE_MASK)) >> 8) & LANE_MASK;
    rb | (ga << 8)
}

/// Per-byte saturating add.
#[inline]
const fn add_sat(a: u32, b: u32) -> u32 {
    let mut rb = (a & LANE_MASK) + (b & LANE_MASK);
    let mut ga = ((a >> 8) & LANE_MASK) + ((b >> 8) & LANE_MASK);
    rb = (rb | (((rb >> 8) & 0x0001_0001) * 255)) & LANE_MASK;
    ga = (ga | (((ga >> 8) & 0x0001_0001) * 255)) & LANE_MASK;
    rb | (ga << 8)
}

/// Premultiplied `s` over `d`.
#[inline]
const fn over(s: u32, d: u32) -> u32 {
    mul_lanes(d, 255 - alpha_of(s)).wrapping_add(s)
}

#[inline]
const fn modulate_uniform(s: u32, f: u32) -> u32 {
    mul_lanes(s, f)
}

#[inline]
const fn modulate(s: u32, m: [u8; 4]) -> u32 {
    let r = div255(((s >> SHIFT_R) & 0xFF) * m[0] as u32);
    let g = div255(((s >> SHIFT_G) & 0xFF) * m[1] as u32);
    let b = div255(((s >> SHIFT_B) & 0xFF) * m[2] as u32);
    let a = div255(alpha_of(s) * m[3] as u32);
    pack(r, g, b, a)
}

/// `dst * (src_rgb + (1 - src_a))`, per channel.
#[inline]
fn multiply_blend(s: u32, d: u32) -> u32 {
    let ia = 255 - alpha_of(s);
    let fr = ((s >> SHIFT_R & 0xFF) + ia).min(255);
    let fg = ((s >> SHIFT_G & 0xFF) + ia).min(255);
    let fb = ((s >> SHIFT_B & 0xFF) + ia).min(255);
    pack(
        div255((d >> SHIFT_R & 0xFF) * fr),
        div255((d >> SHIFT_G & 0xFF) * fg),
        div255((d >> SHIFT_B & 0xFF) * fb),
        255,
    )
}

/// Premultiplied colour for a straight RGBA8 colour.
#[inline]
const fn premul_color(r: u8, g: u8, b: u8, a: u8) -> u32 {
    pack(div255(r as u32 * a as u32), div255(g as u32 * a as u32), div255(b as u32 * a as u32), a as u32)
}

#[inline]
fn blend_px<const MODE: u8>(d: &mut u32, s: u32) {
    *d = match MODE {
        BLEND_ALPHA => {
            if alpha_of(s) == 255 {
                s
            } else {
                over(s, *d)
            }
        }
        BLEND_ADDITIVE => add_sat(*d, s) | ALPHA_MASK,
        _ => multiply_blend(s, *d),
    };
}

/// Solid fill of one row span with the premultiplied colour `pc`.
fn fill_span(d: &mut [u32], pc: u32, mode: u8) {
    match mode {
        BLEND_ALPHA => match alpha_of(pc) {
            255 => d.fill(pc),
            0 => {}
            a => {
                let ia = 255 - a;
                for p in d {
                    *p = mul_lanes(*p, ia).wrapping_add(pc);
                }
            }
        },
        BLEND_ADDITIVE => {
            for p in d {
                *p = add_sat(*p, pc) | ALPHA_MASK;
            }
        }
        _ => {
            for p in d {
                blend_px::<2>(p, pc);
            }
        }
    }
}

/// `over` for a row of premultiplied source pixels (transparent ones are skipped, opaque copied).
fn over_row(d: &mut [u32], s: &[u32]) {
    for (d, &p) in d.iter_mut().zip(s) {
        match alpha_of(p) {
            0 => {}
            255 => *d = p,
            _ => *d = over(p, *d),
        }
    }
}

// ───────────────────────────── private types ─────────────────────────────

/// A texture, premultiplied RGBA.
#[derive(Default)]
struct Tex {
    w: i32,
    h: i32,
    px: Vec<u32>,
    /// Any texel with alpha < 255 (an opaque texture can use plain row copies).
    translucent: bool,
}

impl Tex {
    fn from_image(img: &Image) -> Tex {
        let mut t = Tex::default();
        if img.is_empty() || img.pixels.len() < img.width as usize * img.height as usize * 4 {
            return t;
        }
        t.w = img.width;
        t.h = img.height;
        let (texels, _) = img.pixels.as_chunks::<4>();
        t.px = texels
            .iter()
            .take(t.w as usize * t.h as usize)
            .map(|s| {
                t.translucent |= s[3] != 255;
                premul_color(s[0], s[1], s[2], s[3])
            })
            .collect();
        t
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Fill,
    Line,
    Circle,
    Sprite,
    SpriteRot,
}

/// One recorded draw command, already in internal-target pixels.
#[derive(Clone, Copy)]
struct Cmd {
    kind: Kind,
    blend: u8,
    flip_x: bool,
    flip_y: bool,
    /// `0` = flat colour.
    tex: u32,
    /// Premultiplied colour (Fill / Line / Circle).
    color: u32,
    /// Modulation (sprites): tint with `tint.a` folded into rgb, then alpha.
    m: [u8; 4],
    /// Fill/Sprite: destination rect; Line: end points.
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    /// Source rect (texels).
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    /// SpriteRot: cx, cy, cos, sin, half w, half h | Circle: cx, cy, r.
    f: [f32; 6],
    /// Rows `[ry0, ry1)` this command can touch, clipped to the target.
    ry0: i32,
    ry1: i32,
}

impl Cmd {
    fn blank(kind: Kind) -> Cmd {
        Cmd {
            kind,
            blend: 0,
            flip_x: false,
            flip_y: false,
            tex: 0,
            color: 0,
            m: [0; 4],
            x0: 0,
            y0: 0,
            x1: 0,
            y1: 0,
            sx: 0,
            sy: 0,
            sw: 0,
            sh: 0,
            f: [0.0; 6],
            ry0: 0,
            ry1: 0,
        }
    }

    /// Folds every field in, so an identical command chain hashes identically (frame skipping).
    fn hash_into(&self, h: &mut StateHasher) {
        h.add_u32(
            self.kind as u32 | (self.blend as u32) << 8 | (self.flip_x as u32) << 16 | (self.flip_y as u32) << 17,
        );
        h.add_u32(self.tex);
        h.add_u32(self.color);
        h.add_u32(u32::from_le_bytes(self.m));
        for v in [self.x0, self.y0, self.x1, self.y1, self.sx, self.sy, self.sw, self.sh, self.ry0, self.ry1] {
            h.add_i32(v);
        }
        for v in self.f {
            h.add_u32(v.to_bits());
        }
    }
}

/// One band: rows `[y0, y1)` of a `w`-wide target.
struct Band<'a> {
    px: &'a mut [u32],
    w: i32,
    y0: i32,
    y1: i32,
}

impl Band<'_> {
    /// Row `y`, which must lie in `[y0, y1)`.
    #[inline]
    fn row(&mut self, y: i32) -> &mut [u32] {
        let w = self.w as usize;
        let o = (y - self.y0) as usize * w;
        &mut self.px[o..o + w]
    }

    #[inline]
    fn put_pixel(&mut self, x: i32, y: i32, pc: u32) {
        if x < 0 || x >= self.w || y < self.y0 || y >= self.y1 {
            return;
        }
        let d = &mut self.row(y)[x as usize];
        *d = if alpha_of(pc) == 255 { pc } else { over(pc, *d) };
    }
}

/// The pixels a sprite samples from.
struct Source<'a> {
    px: &'a [u32],
    w: usize,
    translucent: bool,
}

// ───────────────────────────── command rasterisers ─────────────────────────────

fn raster_fill(b: &mut Band, x0: i32, x1: i32, y0: i32, y1: i32, pc: u32, mode: u8) {
    let (x0, x1) = (x0.max(0), x1.min(b.w));
    if x0 >= x1 {
        return;
    }
    for y in y0.max(b.y0)..y1.min(b.y1) {
        fill_span(&mut b.row(y)[x0 as usize..x1 as usize], pc, mode);
    }
}

/// Bresenham.
fn raster_line(b: &mut Band, mut x0: i32, mut y0: i32, x1: i32, y1: i32, pc: u32) {
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        b.put_pixel(x0, y0, pc);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

fn raster_circle(b: &mut Band, cx: f32, cy: f32, radius: f32, pc: u32) {
    if radius < 0.75 {
        b.put_pixel(cx.floor() as i32, cy.floor() as i32, pc);
        return;
    }
    let ymin = b.y0.max((cy - radius).floor() as i32);
    let ymax = (b.y1 - 1).min((cy + radius).ceil() as i32);
    for y in ymin..=ymax {
        let dy = (y as f32 + 0.5) - cy;
        let rem = radius * radius - dy * dy;
        if rem <= 0.0 {
            continue;
        }
        let half = rem.sqrt();
        let xa = ((cx - half).round() as i32).max(0);
        let xb = ((cx + half).round() as i32).min(b.w);
        if xb > xa {
            fill_span(&mut b.row(y)[xa as usize..xb as usize], pc, BLEND_ALPHA);
        }
    }
}

/// Axis-aligned textured rectangle rows (nearest-neighbour scale, optional flips, tint, blend mode).
#[allow(clippy::too_many_arguments)]
fn sprite_rows<const MODE: u8, const MOD: bool, const UNIFORM: bool>(
    b: &mut Band,
    c: &Cmd,
    src: &Source,
    (cx0, cx1): (i32, i32),
    (cy0, cy1): (i32, i32),
    one_to_one: bool,
    xmap: &[i32],
) {
    let dh = (c.y1 - c.y0) as i64;
    let n = (cx1 - cx0) as usize;
    let factor = c.m[3] as u32;
    for y in cy0..cy1 {
        let mut sy = ((y - c.y0) as i64 * c.sh as i64 / dh) as i32;
        if c.flip_y {
            sy = c.sh - 1 - sy;
        }
        let start = (c.sy + sy) as usize * src.w + c.sx as usize;
        let row = &src.px[start..start + c.sw as usize];
        let d = &mut b.row(y)[cx0 as usize..cx1 as usize];
        if one_to_one && !c.flip_x {
            let from = (cx0 - c.x0) as usize;
            let s = &row[from..from + n];
            if MODE == BLEND_ALPHA && !MOD {
                if src.translucent {
                    over_row(d, s);
                } else {
                    d.copy_from_slice(s); // opaque, untinted: a plain row copy
                }
                continue;
            }
            for (d, &p) in d.iter_mut().zip(s) {
                if alpha_of(p) == 0 {
                    continue;
                }
                let p = if !MOD {
                    p
                } else if UNIFORM {
                    modulate_uniform(p, factor)
                } else {
                    modulate(p, c.m)
                };
                blend_px::<MODE>(d, p);
            }
        } else {
            for (d, &sx) in d.iter_mut().zip(xmap) {
                let p = row[sx as usize];
                if alpha_of(p) == 0 {
                    continue;
                }
                let p = if !MOD {
                    p
                } else if UNIFORM {
                    modulate_uniform(p, factor)
                } else {
                    modulate(p, c.m)
                };
                blend_px::<MODE>(d, p);
            }
        }
    }
}

fn raster_sprite(b: &mut Band, c: &Cmd, src: &Source, xmap: &mut Vec<i32>) {
    let (dw, dh) = (c.x1 - c.x0, c.y1 - c.y0);
    let (cx0, cx1) = (c.x0.max(0), c.x1.min(b.w));
    let (cy0, cy1) = (c.y0.max(b.y0), c.y1.min(b.y1));
    if cx0 >= cx1 || cy0 >= cy1 {
        return;
    }
    let one_to_one = dw == c.sw && dh == c.sh;
    xmap.clear();
    if !(one_to_one && !c.flip_x) {
        xmap.extend((cx0..cx1).map(|x| {
            let sx = ((x - c.x0) as i64 * c.sw as i64 / dw as i64) as i32;
            if c.flip_x { c.sw - 1 - sx } else { sx }
        }));
    }
    let white = c.m == [255; 4];
    let uniform = c.m[0] == c.m[1] && c.m[1] == c.m[2] && c.m[2] == c.m[3];
    macro_rules! run {
        ($mode:expr) => {
            if white {
                sprite_rows::<{ $mode }, false, false>(b, c, src, (cx0, cx1), (cy0, cy1), one_to_one, xmap)
            } else if uniform {
                sprite_rows::<{ $mode }, true, true>(b, c, src, (cx0, cx1), (cy0, cy1), one_to_one, xmap)
            } else {
                sprite_rows::<{ $mode }, true, false>(b, c, src, (cx0, cx1), (cy0, cy1), one_to_one, xmap)
            }
        };
    }
    match c.blend {
        BLEND_ALPHA => run!(BLEND_ALPHA),
        BLEND_ADDITIVE => run!(BLEND_ADDITIVE),
        _ => run!(2),
    }
}

/// Rotated sprite: inverse-map every pixel centre into texel space (nearest sampling).
fn rot_rows<const MODE: u8>(b: &mut Band, c: &Cmd, src: &Source) {
    let [cx, cy, co, si, hw, hh] = c.f;
    let kx = c.sw as f32 / (2.0 * hw);
    let ky = c.sh as f32 / (2.0 * hh);
    let du = co * kx; // texel step per +1 pixel in x
    let dv = -si * ky;
    let (x0, x1) = (c.x0.max(0), c.x1.min(b.w));
    let (y0, y1) = (c.y0.max(b.y0), c.y1.min(b.y1));
    if x0 >= x1 {
        return;
    }
    let white = c.m == [255; 4];
    let (fw, fh) = (c.sw as f32, c.sh as f32);
    for y in y0..y1 {
        let py = y as f32 + 0.5 - cy;
        let px = x0 as f32 + 0.5 - cx;
        let mut u = (px * co + py * si) * kx + fw * 0.5;
        let mut v = (-px * si + py * co) * ky + fh * 0.5;
        let row = b.row(y);
        for d in &mut row[x0 as usize..x1 as usize] {
            if u >= 0.0 && v >= 0.0 && u < fw && v < fh {
                let (mut iu, mut iv) = (u as i32, v as i32);
                if c.flip_x {
                    iu = c.sw - 1 - iu;
                }
                if c.flip_y {
                    iv = c.sh - 1 - iv;
                }
                let p = src.px[(c.sy + iv) as usize * src.w + (c.sx + iu) as usize];
                if alpha_of(p) != 0 {
                    blend_px::<MODE>(d, if white { p } else { modulate(p, c.m) });
                }
            }
            u += du;
            v += dv;
        }
    }
}

const WHITE_PIXEL: [u32; 1] = [pack(255, 255, 255, 255)];

/// What every band of one frame shares (read-only, so bands can run on any thread).
#[derive(Clone, Copy)]
struct FrameData<'a> {
    cmds: &'a [Cmd],
    textures: &'a [Tex],
    /// Pixel width of the internal buffer.
    w: i32,
    /// Rows per band.
    band_h: i32,
    /// The clear colour, when the frame starts with a clear.
    clear: Option<u32>,
}

thread_local! {
    /// Per-thread scratch for the source-column table of scaled sprites: grown once to the widest sprite a thread has
    /// drawn, then reused, so rasterising allocates nothing in steady state. It is overwritten for every sprite, so
    /// which thread draws which band cannot change a pixel.
    static XMAP: std::cell::RefCell<Vec<i32>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Executes every command binned to band `index` (`px` is that band's rows, `bin` its command list).
fn run_band(f: FrameData<'_>, index: usize, px: &mut [u32], bin: &[u32]) {
    XMAP.with_borrow_mut(|xmap| run_band_with(f, index, px, bin, xmap));
}

fn run_band_with(f: FrameData<'_>, index: usize, px: &mut [u32], bin: &[u32], xmap: &mut Vec<i32>) {
    let FrameData { cmds, textures, w, band_h, clear } = f;
    let y0 = index as i32 * band_h;
    let rows = (px.len() / w as usize) as i32;
    let mut band = Band { px, w, y0, y1: y0 + rows };
    if let Some(clear_px) = clear {
        band.px.fill(clear_px);
    }
    for &idx in bin {
        let c = &cmds[idx as usize];
        let src = match c.tex {
            0 => Source { px: &WHITE_PIXEL, w: 1, translucent: false },
            n => {
                let t = &textures[n as usize - 1];
                Source { px: &t.px, w: t.w as usize, translucent: t.translucent }
            }
        };
        match c.kind {
            Kind::Fill => {
                if c.tex == 0 {
                    raster_fill(&mut band, c.x0, c.x1, c.y0, c.y1, c.color, BLEND_ALPHA);
                }
            }
            Kind::Line => raster_line(&mut band, c.x0, c.y0, c.x1, c.y1, c.color),
            Kind::Circle => raster_circle(&mut band, c.f[0], c.f[1], c.f[2], c.color),
            Kind::Sprite if c.tex == 0 => {
                // flat quad: the premultiplied colour comes from the modulation
                let pc = pack(c.m[0] as u32, c.m[1] as u32, c.m[2] as u32, c.m[3] as u32);
                raster_fill(&mut band, c.x0, c.x1, c.y0, c.y1, pc, c.blend);
            }
            Kind::Sprite => raster_sprite(&mut band, c, &src, xmap),
            Kind::SpriteRot => match c.blend {
                BLEND_ALPHA => rot_rows::<BLEND_ALPHA>(&mut band, c, &src),
                BLEND_ADDITIVE => rot_rows::<BLEND_ADDITIVE>(&mut band, c, &src),
                _ => rot_rows::<2>(&mut band, c, &src),
            },
        }
    }
}

// ───────────────────────────── renderer ─────────────────────────────

/// The CPU rasteriser. See the [module documentation](self).
pub struct SoftwareRenderer {
    width: i32,
    height: i32,
    scale: f32,
    /// Internal (possibly scaled-down) render size.
    iw: i32,
    ih: i32,
    /// Internal render target, one premultiplied pixel per entry, rows contiguous.
    buf: Vec<u32>,
    /// Window-resolution read-back copy of `buf`.
    out: Image,
    out_valid: bool,
    /// Source column per output column, rebuilt in place when the picture is upscaled.
    col_table: Vec<usize>,
    jobs: JobSystem,
    textures: Vec<Tex>,
    cmds: Vec<Cmd>,
    /// Per band: indices into `cmds`.
    bins: Vec<Vec<u32>>,
    clear_px: u32,
    need_clear: bool,
    tex_rev: u64,
    /// Hash of everything that produced the current frame so far.
    chain: StateHasher,
    content_hash: u64,
    content_valid: bool,
    quads: u32,
    batches: u32,
    last_tex: i64,
    last_blend: i64,
    stats: RenderStats,
    font: TextureId,
}

impl SoftwareRenderer {
    pub fn new(width: i32, height: i32) -> SoftwareRenderer {
        let (width, height) = (width.max(1), height.max(1));
        let mut r = SoftwareRenderer {
            width,
            height,
            scale: 1.0,
            iw: width,
            ih: height,
            buf: Vec::new(),
            out: Image::default(),
            out_valid: false,
            col_table: Vec::new(),
            jobs: JobSystem::new(JobSystem::auto_threads(4)),
            textures: Vec::new(),
            cmds: Vec::new(),
            bins: vec![Vec::new(); BANDS as usize],
            clear_px: pack(0, 0, 0, 255),
            need_clear: true,
            tex_rev: 0,
            chain: StateHasher::new(),
            content_hash: 0,
            content_valid: false,
            quads: 0,
            batches: 0,
            last_tex: -1,
            last_blend: -1,
            stats: RenderStats::default(),
            font: 0,
        };
        r.resize_target();
        r
    }

    /// The finished frame at window resolution (executes anything still queued).
    pub fn framebuffer(&mut self) -> &Image {
        self.materialize();
        &self.out
    }

    /// The internal render target (`width * scale` pixels wide) as premultiplied pixels, plus its
    /// size. Windowed backends present this. Executes anything still queued.
    #[cfg(feature = "window")]
    pub(crate) fn target(&mut self) -> (&[u32], i32, i32) {
        self.flush();
        (&self.buf, self.iw, self.ih)
    }

    fn resize_target(&mut self) {
        self.iw = ((self.width as f32 * self.scale).round() as i32).max(1);
        self.ih = ((self.height as f32 * self.scale).round() as i32).max(1);
        self.buf.clear();
        self.buf.resize(self.iw as usize * self.ih as usize, pack(0, 0, 0, 255));
        self.out_valid = false;
        self.content_valid = false;
        self.need_clear = true;
    }

    fn add_cmd(&mut self, c: Cmd) {
        if c.ry1 <= c.ry0 {
            return;
        }
        self.out_valid = false; // a read-back copy taken earlier in the frame is now stale
        self.cmds.push(c);
        self.quads += 1;
        let (key_tex, key_blend) = (i64::from(c.tex), i64::from(c.blend));
        if key_tex != self.last_tex || key_blend != self.last_blend || matches!(c.kind, Kind::Line | Kind::Circle) {
            self.batches += 1;
            self.last_tex = key_tex;
            self.last_blend = key_blend;
        }
    }

    fn execute(&mut self) {
        let nb = BANDS.min((self.ih / 8).max(1));
        let band_h = (self.ih + nb - 1) / nb;
        for bin in &mut self.bins {
            bin.clear();
        }
        for (i, c) in self.cmds.iter().enumerate() {
            let b0 = c.ry0 / band_h;
            let b1 = (nb - 1).min((c.ry1 - 1) / band_h);
            for b in b0..=b1 {
                self.bins[b as usize].push(i as u32);
            }
        }
        let clear = self.need_clear.then_some(self.clear_px);
        let frame = FrameData { cmds: &self.cmds, textures: &self.textures, w: self.iw, band_h, clear };
        let (w, cmds, bins) = (self.iw, &self.cmds, &self.bins);
        let work = |i: usize, px: &mut [u32]| run_band(frame, i, px, &bins[i]);
        let chunk = band_h as usize * w as usize;
        if cmds.len() < PARALLEL_MIN_COMMANDS || self.jobs.thread_count() == 1 {
            self.buf.chunks_mut(chunk).enumerate().for_each(|(i, px)| work(i, px));
        } else {
            self.jobs.for_each_chunk_mut(&mut self.buf, chunk, work);
        }
        self.stats.quads = self.quads;
        self.stats.batches = self.batches;
        self.stats.draw_calls = nb as u32;
    }

    /// Fills `out` (window resolution) from the internal target.
    fn materialize(&mut self) {
        if self.out_valid {
            return;
        }
        self.flush();
        if self.out.width != self.width || self.out.height != self.height {
            self.out = Image::new(self.width, self.height, 0x0000_00FF);
        }
        let (w, h, iw, ih) = (self.width as usize, self.height as usize, self.iw as usize, self.ih as usize);
        if iw == w && ih == h {
            for (d, &p) in self.out.pixels.as_chunks_mut::<4>().0.iter_mut().zip(&self.buf) {
                d.copy_from_slice(&p.to_le_bytes());
            }
        } else {
            // nearest-neighbour upscale; the source column table is built once per frame
            self.col_table.clear();
            self.col_table.extend((0..w).map(|x| x * iw / w));
            let xs = &self.col_table;
            for (y, drow) in self.out.pixels.chunks_exact_mut(w * 4).enumerate() {
                let srow = &self.buf[(y * ih / h) * iw..][..iw];
                for (d, &sx) in drow.as_chunks_mut::<4>().0.iter_mut().zip(xs) {
                    d.copy_from_slice(&srow[sx].to_le_bytes());
                }
            }
        }
        self.out_valid = true;
    }

    /// Internal-target pixels per window pixel.
    fn factors(&self) -> (f32, f32) {
        (self.iw as f32 / self.width as f32, self.ih as f32 / self.height as f32)
    }
}

fn flat_color(c: Color) -> u32 {
    premul_color(to_u8(c.r), to_u8(c.g), to_u8(c.b), to_u8(c.a))
}

impl Renderer for SoftwareRenderer {
    fn name(&self) -> &'static str {
        "software"
    }

    fn width(&self) -> i32 {
        self.width
    }

    fn height(&self) -> i32 {
        self.height
    }

    fn create_texture(&mut self, img: &Image) -> TextureId {
        self.textures.push(Tex::from_image(img));
        self.tex_rev += 1;
        self.textures.len() as TextureId
    }

    fn update_texture(&mut self, id: TextureId, img: &Image) -> bool {
        let known = (id as usize).checked_sub(1).and_then(|i| self.textures.get(i)).is_some_and(|t| !t.px.is_empty());
        if img.is_empty() || !known {
            return false;
        }
        self.flush(); // commands already recorded this frame must see the old picture
        self.textures[id as usize - 1] = Tex::from_image(img);
        self.tex_rev += 1; // part of the frame-skip hash: a changed texture forces a redraw
        true
    }

    fn destroy_texture(&mut self, id: TextureId) {
        self.flush(); // queued commands may still sample it (the C++ version read freed storage here)
        if let Some(t) = (id as usize).checked_sub(1).and_then(|i| self.textures.get_mut(i)) {
            *t = Tex::default();
        }
        self.tex_rev += 1;
    }

    fn begin_frame(&mut self, clear: Color) {
        self.cmds.clear();
        self.out_valid = false; // anything read back later must reflect this frame, not the previous one
        self.clear_px = pack(to_u8(clear.r) as u32, to_u8(clear.g) as u32, to_u8(clear.b) as u32, 255);
        self.need_clear = true;
        self.chain = StateHasher::new();
        self.chain.add_u32(self.clear_px);
        self.chain.add_i32(self.iw);
        self.chain.add_i32(self.ih);
        self.chain.add_u64(self.tex_rev);
        self.quads = 0;
        self.batches = 0;
        self.last_tex = -1;
        self.last_blend = -1;
        self.stats = RenderStats::default();
    }

    fn end_frame(&mut self) {
        self.flush();
    }

    fn flush(&mut self) {
        if !self.need_clear && self.cmds.is_empty() {
            return;
        }
        // The chain hash covers the clear colour, the render size, the texture set and every command
        // so far. If it equals the hash of what the buffer already shows, redrawing would change nothing.
        for c in &self.cmds {
            c.hash_into(&mut self.chain);
        }
        let h = self.chain.value();
        if self.content_valid && h == self.content_hash {
            self.stats.skipped_unchanged = true;
        } else {
            self.execute();
            self.stats.skipped_unchanged = false;
            self.content_hash = h;
            self.content_valid = true;
            self.out_valid = false;
        }
        self.cmds.clear();
        self.need_clear = false;
    }

    fn fill_rect(&mut self, r: Rect, col: Color) {
        if !(sane(r.min.x) && sane(r.min.y) && sane(r.max.x) && sane(r.max.y)) {
            return;
        }
        let (sx, sy) = self.factors();
        let (x0, mut x1) = ((r.min.x * sx).round() as i32, (r.max.x * sx).round() as i32);
        let (y0, mut y1) = ((r.min.y * sy).round() as i32, (r.max.y * sy).round() as i32);
        if x1 == x0 && r.max.x > r.min.x {
            x1 += 1; // thin shapes stay visible
        }
        if y1 == y0 && r.max.y > r.min.y {
            y1 += 1;
        }
        let mut c = Cmd::blank(Kind::Fill);
        c.color = flat_color(col);
        if alpha_of(c.color) == 0 {
            return;
        }
        (c.x0, c.y0, c.x1, c.y1) = (x0, y0, x1, y1);
        c.ry0 = y0.max(0);
        c.ry1 = y1.min(self.ih);
        if x1 <= 0 || x0 >= self.iw {
            return;
        }
        self.add_cmd(c);
    }

    fn draw_line(&mut self, a: Vec2, b: Vec2, col: Color) {
        if !(sane(a.x) && sane(a.y) && sane(b.x) && sane(b.y)) {
            return;
        }
        let (sx, sy) = self.factors();
        let (a, b) = (Vec2 { x: a.x * sx, y: a.y * sy }, Vec2 { x: b.x * sx, y: b.y * sy });
        let (iw, ih) = (self.iw as f32, self.ih as f32);
        if (a.x < 0.0 && b.x < 0.0) || (a.y < 0.0 && b.y < 0.0) || (a.x >= iw && b.x >= iw) || (a.y >= ih && b.y >= ih)
        {
            return;
        }
        let mut c = Cmd::blank(Kind::Line);
        c.color = flat_color(col);
        if alpha_of(c.color) == 0 {
            return;
        }
        c.x0 = a.x.round() as i32;
        c.y0 = a.y.round() as i32;
        c.x1 = b.x.round() as i32;
        c.y1 = b.y.round() as i32;
        c.ry0 = c.y0.min(c.y1).max(0);
        c.ry1 = self.ih.min(c.y0.max(c.y1) + 1);
        self.add_cmd(c);
    }

    fn fill_circle(&mut self, center: Vec2, radius: f32, col: Color) {
        if !(sane(center.x) && sane(center.y) && sane(radius)) || radius <= 0.0 {
            return;
        }
        let (sx, sy) = self.factors();
        let mut c = Cmd::blank(Kind::Circle);
        c.color = flat_color(col);
        if alpha_of(c.color) == 0 {
            return;
        }
        c.f[0] = center.x * sx;
        c.f[1] = center.y * sy;
        c.f[2] = radius * sx;
        c.ry0 = ((c.f[1] - c.f[2]).floor() as i32 - 1).max(0);
        c.ry1 = self.ih.min((c.f[1] + c.f[2]).ceil() as i32 + 2);
        self.add_cmd(c);
    }

    fn draw_texture(&mut self, tex: TextureId, src: IRect, dst: Rect, tint: Color, flip_x: bool, flip_y: bool) {
        let s = SpriteInstance { dst, src, tint, texture: tex, flip_x, flip_y, ..SpriteInstance::default() };
        self.draw_sprites(&[s]);
    }

    fn draw_sprites(&mut self, sprites: &[SpriteInstance]) {
        let (sx, sy) = self.factors();
        for s in sprites {
            if !(sane(s.dst.min.x) && sane(s.dst.min.y) && sane(s.dst.max.x) && sane(s.dst.max.y)) {
                continue;
            }
            let mut tex_size = None;
            if s.texture != 0 {
                let Some(t) = self.textures.get(s.texture as usize - 1) else { continue };
                if t.w <= 0 || t.h <= 0 {
                    continue;
                }
                tex_size = Some((t.w, t.h));
            }
            let mut c = Cmd::blank(Kind::Sprite);
            c.tex = s.texture;
            c.blend = s.blend as u8;
            c.flip_x = s.flip_x;
            c.flip_y = s.flip_y;
            let ta = u32::from(to_u8(s.tint.a));
            c.m = [
                div255(u32::from(to_u8(s.tint.r)) * ta) as u8,
                div255(u32::from(to_u8(s.tint.g)) * ta) as u8,
                div255(u32::from(to_u8(s.tint.b)) * ta) as u8,
                ta as u8,
            ];
            if ta == 0 {
                continue;
            }
            if let Some((tw, th)) = tex_size {
                let src = if s.src.w <= 0 || s.src.h <= 0 { IRect { x: 0, y: 0, w: tw, h: th } } else { s.src };
                let (x0, y0) = (src.x.max(0), src.y.max(0));
                let (x1, y1) = (src.x.saturating_add(src.w).min(tw), src.y.saturating_add(src.h).min(th));
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                (c.sx, c.sy, c.sw, c.sh) = (x0, y0, x1 - x0, y1 - y0);
            } else {
                (c.sx, c.sy, c.sw, c.sh) = (0, 0, 1, 1);
            }

            let rotated = s.rotation.abs() > 1e-6 && s.rotation.is_finite();
            if !rotated {
                // exact corners (not centre +- half): neighbouring tiles must round identically on shared edges
                let (x0, mut x1) = ((s.dst.min.x * sx).round() as i32, (s.dst.max.x * sx).round() as i32);
                let (y0, mut y1) = ((s.dst.min.y * sy).round() as i32, (s.dst.max.y * sy).round() as i32);
                if tex_size.is_none() {
                    // flat quads keep thin shapes visible, like fill_rect
                    if x1 == x0 && s.dst.max.x > s.dst.min.x {
                        x1 += 1;
                    }
                    if y1 == y0 && s.dst.max.y > s.dst.min.y {
                        y1 += 1;
                    }
                }
                if x1 <= x0 || y1 <= y0 || x1 <= 0 || x0 >= self.iw {
                    continue;
                }
                (c.x0, c.y0, c.x1, c.y1) = (x0, y0, x1, y1);
                c.ry0 = y0.max(0);
                c.ry1 = y1.min(self.ih);
            } else {
                c.kind = Kind::SpriteRot;
                let cx = (s.dst.min.x + s.dst.max.x) * 0.5 * sx;
                let cy = (s.dst.min.y + s.dst.max.y) * 0.5 * sy;
                let hw = (s.dst.max.x - s.dst.min.x) * 0.5 * sx;
                let hh = (s.dst.max.y - s.dst.min.y) * 0.5 * sy;
                if hw <= 0.0 || hh <= 0.0 {
                    continue;
                }
                let (co, si) = (fm::cos(s.rotation), fm::sin(s.rotation));
                let ex = co.abs() * hw + si.abs() * hh;
                let ey = si.abs() * hw + co.abs() * hh;
                c.f = [cx, cy, co, si, hw, hh];
                c.x0 = (cx - ex).floor() as i32;
                c.x1 = (cx + ex).ceil() as i32;
                c.y0 = (cy - ey).floor() as i32;
                c.y1 = (cy + ey).ceil() as i32;
                if c.x1 <= 0 || c.x0 >= self.iw {
                    continue;
                }
                c.ry0 = c.y0.max(0);
                c.ry1 = c.y1.min(self.ih);
            }
            self.add_cmd(c);
        }
    }

    fn capture(&mut self) -> Option<Image> {
        self.materialize();
        Some(self.out.clone())
    }

    fn set_render_scale(&mut self, scale: f32) {
        if !scale.is_finite() {
            return;
        }
        let scale = clampf(scale, 0.25, 1.0);
        if (scale - self.scale).abs() < 1e-4 {
            return;
        }
        self.scale = scale;
        self.resize_target();
    }

    fn render_scale(&self) -> f32 {
        self.scale
    }

    fn set_thread_count(&mut self, threads: usize) {
        self.jobs.set_thread_count(if threads == 0 { JobSystem::auto_threads(4) } else { threads });
    }

    fn stats(&self) -> RenderStats {
        self.stats
    }

    fn font_texture(&self) -> TextureId {
        self.font
    }

    fn set_font_texture(&mut self, id: TextureId) {
        self.font = id;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::vec2;

    #[test]
    fn div255_is_exact_rounding() {
        for x in 0..=65534u32 {
            let want = (f64::from(x) / 255.0).round() as u32;
            assert_eq!(div255(x), want, "x = {x}");
        }
    }

    #[test]
    fn mul_lanes_matches_per_channel_rounding() {
        let v = pack(200, 100, 50, 255);
        for f in [0u32, 1, 127, 128, 254, 255] {
            let got = mul_lanes(v, f);
            for shift in [SHIFT_R, SHIFT_G, SHIFT_B, SHIFT_A] {
                let ch = (v >> shift) & 0xFF;
                assert_eq!((got >> shift) & 0xFF, div255(ch * f), "f = {f}, shift {shift}");
            }
        }
    }

    #[test]
    fn add_sat_saturates_each_lane() {
        let got = add_sat(pack(200, 10, 255, 0), pack(100, 20, 1, 7));
        assert_eq!(got, pack(255, 30, 255, 7));
    }

    /// Per-channel oracle for premultiplied `over`, written from the definition with `div255` on each byte and
    /// none of the packed-lane tricks the kernels use: `d * (255 - a) / 255 + s`.
    fn over_oracle(s: u32, d: u32) -> u32 {
        let a = alpha_of(s);
        let ch = |shift: u32| div255(((d >> shift) & 0xFF) * (255 - a)) + ((s >> shift) & 0xFF);
        pack(ch(SHIFT_R), ch(SHIFT_G), ch(SHIFT_B), ch(SHIFT_A))
    }

    /// A properly premultiplied pixel of the given alpha (every channel at most alpha).
    fn premultiplied(a: u32) -> u32 {
        pack(div255(((a * 2) % 255) * a), div255(((a * 3 + 7) % 255) * a), div255(((a * 5 + 13) % 255) * a), a)
    }

    #[test]
    fn over_row_matches_the_per_channel_definition_at_every_alpha() {
        let dsts = [0xFF00_00FF, 0x8080_8080, 0x00FF_FFFF, 0x0000_00FF, 0x4030_2060, 0xFFFF_FFFF, 0];
        for dst in dsts {
            for a in 0..=255 {
                let s = premultiplied(a);
                for len in [1usize, 4, 7, 33] {
                    let src = vec![s; len];
                    let mut got = vec![dst; len];
                    over_row(&mut got, &src);
                    let want = match a {
                        0 => dst,
                        255 => s,
                        _ => over_oracle(s, dst),
                    };
                    assert_eq!(got, vec![want; len], "alpha {a}, dst {dst:#010x}, len {len}");
                }
            }
        }
    }

    #[test]
    fn over_row_handles_mixed_rows_pixel_by_pixel() {
        let dst: Vec<u32> = (0..257u32).map(|i| i.wrapping_mul(0x0101_0193) | 0x0100_0000).collect();
        let src: Vec<u32> = (0..257u32).map(|i| premultiplied((i * 7) % 256)).collect();
        let mut got = dst.clone();
        over_row(&mut got, &src);
        for i in 0..dst.len() {
            let a = alpha_of(src[i]);
            let want = match a {
                0 => dst[i],
                255 => src[i],
                _ => over_oracle(src[i], dst[i]),
            };
            assert_eq!(got[i], want, "pixel {i}");
        }
    }

    #[test]
    fn fill_span_alpha_matches_the_per_channel_definition_at_every_alpha() {
        let dst = 0xFFC0_8040;
        for a in 0..=255 {
            let pc = premul_color(0xC0, 0x80, 0x40, a as u8);
            for len in [1usize, 4, 7, 16] {
                let mut got = vec![dst; len];
                fill_span(&mut got, pc, BLEND_ALPHA);
                let want = match a {
                    0 => dst,
                    255 => pc,
                    _ => over_oracle(pc, dst),
                };
                assert_eq!(got, vec![want; len], "alpha {a}, len {len}");
            }
        }
    }

    #[test]
    fn fill_span_additive_saturates_and_keeps_the_frame_opaque() {
        let pairs =
            [(0x0000_0000, 0xFFFF_FFFF), (0x8080_80FF, 0x8080_80FF), (0x0102_037F, 0xFEFD_FC80), (u32::MAX, u32::MAX)];
        for (d, s) in pairs {
            let mut got = vec![d; 9];
            fill_span(&mut got, s, BLEND_ADDITIVE);
            let ch = |shift: u32| (((d >> shift) & 0xFF) + ((s >> shift) & 0xFF)).min(255);
            let want = pack(ch(SHIFT_R), ch(SHIFT_G), ch(SHIFT_B), 255);
            assert_eq!(got, vec![want; 9], "d {d:#010x} s {s:#010x}");
        }
    }

    fn solid(r: &mut SoftwareRenderer) -> Image {
        r.framebuffer().clone()
    }

    #[test]
    fn clear_colour_fills_the_frame() {
        let mut r = SoftwareRenderer::new(16, 9);
        r.begin_frame(Color::new(1.0, 0.0, 0.0, 1.0));
        r.end_frame();
        let img = solid(&mut r);
        assert!(img.pixels.as_chunks::<4>().0.iter().all(|&p| p == [255, 0, 0, 255]));
    }

    #[test]
    fn fill_rect_blends_premultiplied_alpha() {
        let mut r = SoftwareRenderer::new(8, 8);
        r.begin_frame(Color::new(0.0, 0.0, 1.0, 1.0));
        r.fill_rect(Rect::new(vec2(2.0, 2.0), vec2(6.0, 6.0)), Color::new(1.0, 1.0, 1.0, 0.5));
        r.end_frame();
        let img = solid(&mut r);
        // 50% white over blue: R = G = 128, B = 255
        assert_eq!(*img.px(3, 3), [128, 128, 255, 255]);
        assert_eq!(*img.px(0, 0), [0, 0, 255, 255]);
    }

    #[test]
    fn thin_rects_stay_visible() {
        let mut r = SoftwareRenderer::new(8, 8);
        r.begin_frame(Color::BLACK);
        r.fill_rect(Rect::new(vec2(1.0, 1.0), vec2(1.2, 6.0)), Color::WHITE);
        r.end_frame();
        let img = solid(&mut r);
        assert_eq!(*img.px(1, 3), [255, 255, 255, 255]);
    }

    #[test]
    fn identical_frames_are_skipped_and_changes_redraw() {
        let mut r = SoftwareRenderer::new(32, 32);
        let draw = |r: &mut SoftwareRenderer, x: f32| {
            r.begin_frame(Color::BLACK);
            r.fill_rect(Rect::new(vec2(x, 4.0), vec2(x + 8.0, 12.0)), Color::WHITE);
            r.end_frame();
        };
        draw(&mut r, 4.0);
        assert!(!r.stats().skipped_unchanged);
        draw(&mut r, 4.0);
        assert!(r.stats().skipped_unchanged);
        draw(&mut r, 5.0);
        assert!(!r.stats().skipped_unchanged);
    }

    #[test]
    fn textures_flip_tint_and_blend() {
        let mut r = SoftwareRenderer::new(8, 8);
        let mut img = Image::new(2, 1, 0);
        img.set_pixel(0, 0, 0xFF00_00FF);
        img.set_pixel(1, 0, 0x00FF_00FF);
        let t = r.create_texture(&img);
        r.begin_frame(Color::BLACK);
        let dst = Rect::new(vec2(0.0, 0.0), vec2(2.0, 1.0));
        r.draw_texture(t, IRect::default(), dst, Color::WHITE, true, false);
        r.end_frame();
        let out = solid(&mut r);
        assert_eq!(*out.px(0, 0), [0, 255, 0, 255]);
        assert_eq!(*out.px(1, 0), [255, 0, 0, 255]);
    }

    #[test]
    fn rotation_by_half_turn_matches_flipping_both_axes() {
        let mut img = Image::new(4, 4, 0);
        for y in 0..4 {
            for x in 0..4 {
                img.set_pixel(x, y, crate::image::rgba((x * 60) as u8, (y * 60) as u8, 90, 255));
            }
        }
        let render = |rotation: f32, fx: bool, fy: bool| {
            let mut r = SoftwareRenderer::new(16, 16);
            let t = r.create_texture(&img);
            r.begin_frame(Color::BLACK);
            let s = SpriteInstance {
                dst: Rect::new(vec2(4.0, 4.0), vec2(12.0, 12.0)),
                texture: t,
                rotation,
                flip_x: fx,
                flip_y: fy,
                ..SpriteInstance::default()
            };
            r.draw_sprites(&[s]);
            r.end_frame();
            r.framebuffer().clone()
        };
        let rotated = render(std::f32::consts::PI, false, false);
        let flipped = render(0.0, true, true);
        let diff = rotated.pixels.iter().zip(&flipped.pixels).filter(|(a, b)| a != b).count();
        assert!(diff <= 64, "a half turn should match a double flip apart from edge rounding ({diff} bytes differ)");
    }

    #[test]
    fn hostile_input_is_ignored() {
        let mut r = SoftwareRenderer::new(16, 16);
        r.begin_frame(Color::BLACK);
        let nan = f32::NAN;
        r.fill_rect(Rect::new(vec2(nan, 0.0), vec2(4.0, 4.0)), Color::WHITE);
        r.fill_rect(Rect::new(vec2(0.0, 0.0), vec2(f32::INFINITY, 4.0)), Color::WHITE);
        r.fill_circle(vec2(8.0, 8.0), f32::NAN, Color::WHITE);
        r.fill_circle(vec2(8.0, 8.0), -3.0, Color::WHITE);
        r.draw_line(vec2(0.0, 0.0), vec2(1.0e9, 4.0), Color::WHITE);
        r.draw_texture(99, IRect::default(), Rect::new(vec2(0.0, 0.0), vec2(8.0, 8.0)), Color::WHITE, false, false);
        r.draw_texture(
            0,
            IRect::default(),
            Rect::new(vec2(0.0, 0.0), vec2(8.0, 8.0)),
            Color::new(1.0, 1.0, 1.0, f32::NAN),
            false,
            false,
        );
        r.end_frame();
        assert_eq!(r.stats().quads, 0);
        assert!(solid(&mut r).pixels.as_chunks::<4>().0.iter().all(|&p| p == [0, 0, 0, 255]));
    }

    #[test]
    fn texture_lifecycle() {
        let mut r = SoftwareRenderer::new(8, 8);
        let t = r.create_texture(&Image::new(2, 2, 0xFF00_00FF));
        assert_eq!(t, 1);
        assert!(r.update_texture(t, &Image::new(4, 4, 0x00FF_00FF)));
        assert!(!r.update_texture(t, &Image::default()), "empty images are refused");
        assert!(!r.update_texture(77, &Image::new(1, 1, 1)), "unknown ids are refused");
        r.destroy_texture(t);
        assert!(!r.update_texture(t, &Image::new(1, 1, 1)), "destroyed textures stay destroyed");
        r.begin_frame(Color::BLACK);
        r.draw_texture(t, IRect::default(), Rect::new(vec2(0.0, 0.0), vec2(8.0, 8.0)), Color::WHITE, false, false);
        r.end_frame();
        assert_eq!(r.stats().quads, 0, "drawing a destroyed texture draws nothing");
    }

    #[test]
    fn destroying_a_texture_mid_frame_keeps_earlier_draws_intact() {
        // The C++ renderer crashed here: the queued sprite still sampled the freed texture.
        let mut r = SoftwareRenderer::new(8, 8);
        let t = r.create_texture(&Image::new(2, 2, 0xFF00_00FF));
        r.begin_frame(Color::BLACK);
        let dst = Rect::new(vec2(0.0, 0.0), vec2(4.0, 4.0));
        r.draw_texture(t, IRect::default(), dst, Color::WHITE, false, false);
        r.destroy_texture(t);
        r.draw_texture(t, IRect::default(), Rect::new(vec2(4.0, 4.0), vec2(8.0, 8.0)), Color::WHITE, false, false);
        r.end_frame();
        let img = solid(&mut r);
        assert_eq!(*img.px(1, 1), [255, 0, 0, 255], "drawn before the destroy");
        assert_eq!(*img.px(6, 6), [0, 0, 0, 255], "drawn after the destroy: nothing");
    }

    #[test]
    fn capture_mid_frame_sees_earlier_commands_and_later_ones_still_draw() {
        let mut r = SoftwareRenderer::new(8, 8);
        r.begin_frame(Color::BLACK);
        r.fill_rect(Rect::new(vec2(0.0, 0.0), vec2(4.0, 4.0)), Color::WHITE);
        let mid = r.capture().expect("capture");
        r.fill_rect(Rect::new(vec2(4.0, 4.0), vec2(8.0, 8.0)), Color::WHITE);
        r.end_frame();
        assert_eq!(*mid.px(1, 1), [255, 255, 255, 255]);
        assert_eq!(*mid.px(6, 6), [0, 0, 0, 255]);
        let end = solid(&mut r);
        assert_eq!(*end.px(1, 1), [255, 255, 255, 255]);
        assert_eq!(*end.px(6, 6), [255, 255, 255, 255]);
    }

    #[test]
    fn render_scale_changes_internal_size_not_output_size() {
        let mut r = SoftwareRenderer::new(40, 24);
        r.set_render_scale(0.5);
        assert_eq!(r.render_scale(), 0.5);
        r.begin_frame(Color::BLACK);
        r.fill_rect(Rect::new(vec2(0.0, 0.0), vec2(20.0, 12.0)), Color::WHITE);
        r.end_frame();
        let img = solid(&mut r);
        assert_eq!((img.width, img.height), (40, 24));
        assert_eq!(*img.px(10, 6), [255, 255, 255, 255]);
        assert_eq!(*img.px(30, 18), [0, 0, 0, 255]);
        r.set_render_scale(f32::NAN);
        r.set_render_scale(0.01);
        assert_eq!(r.render_scale(), 0.25);
    }

    /// A busy deterministic scene: every primitive and blend mode, at an odd size.
    fn busy_scene(r: &mut SoftwareRenderer) {
        let mut img = Image::new(8, 8, 0);
        for y in 0..8 {
            for x in 0..8 {
                let a = if (x + y) % 3 == 0 { 120 } else { 255 };
                img.set_pixel(x, y, crate::image::rgba((x * 31) as u8, (y * 29) as u8, 200, a));
            }
        }
        let t = r.create_texture(&img);
        r.begin_frame(Color::new(0.1, 0.2, 0.3, 1.0));
        for i in 0..40 {
            let f = i as f32;
            let blend = [BlendMode::Alpha, BlendMode::Additive, BlendMode::Multiply][i % 3];
            let s = SpriteInstance {
                dst: Rect::new(vec2(f * 3.3, f * 2.1), vec2(f * 3.3 + 20.0, f * 2.1 + 14.0)),
                rotation: if i % 4 == 0 { f * 0.37 } else { 0.0 },
                texture: if i % 5 == 0 { 0 } else { t },
                tint: Color::new(1.0, 0.9 - f * 0.01, 0.8, 0.7),
                blend,
                flip_x: i % 2 == 0,
                ..SpriteInstance::default()
            };
            r.draw_sprites(&[s]);
            r.fill_circle(vec2(f * 7.0, f * 3.0), f * 0.4, Color::new(1.0, 0.5, 0.0, 0.5));
            r.draw_line(vec2(f, 0.0), vec2(300.0 - f * 5.0, 170.0), Color::new(0.0, 1.0, 0.5, 0.8));
        }
        r.end_frame();
    }

    #[test]
    fn output_is_identical_at_every_thread_count() {
        let render = |threads: usize| {
            let mut r = SoftwareRenderer::new(321, 179);
            r.set_thread_count(threads);
            busy_scene(&mut r);
            r.framebuffer().hash()
        };
        let reference = render(1);
        for threads in [2, 3, 4, 8, 16] {
            assert_eq!(render(threads), reference, "threads {threads}");
        }
    }
}
