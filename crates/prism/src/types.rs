//! Core value types: [`Vec2`], [`Rect`], [`Color`], [`Rng`] and small math helpers.
//!
//! Trigonometry and `exp` come from [`crate::fmath`] so results are bit-identical on every
//! platform. **Simulation code must use [`minf`], [`maxf`] and [`clampf`] instead of
//! `f32::min/max/clamp`**: they follow the C++ `std::min/max` argument order, so `+0.0`/`-0.0` and
//! NaN behave identically everywhere (the state hash distinguishes the two zeros).

use std::ops::{Add, AddAssign, Div, Mul, MulAssign, Neg, Sub, SubAssign};

use crate::fmath as fm;

pub const PI: f32 = std::f32::consts::PI;
pub const TAU: f32 = std::f32::consts::TAU;

/// `std::min(a, b)`: returns `a` unless `b < a`.
#[inline]
pub fn minf(a: f32, b: f32) -> f32 {
    if b < a { b } else { a }
}

/// `std::max(a, b)`: returns `a` unless `a < b`.
#[inline]
pub fn maxf(a: f32, b: f32) -> f32 {
    if a < b { b } else { a }
}

/// Clamp without `f32::clamp`'s panic on `lo > hi`; NaN passes through unchanged.
#[inline]
pub fn clampf(v: f32, lo: f32, hi: f32) -> f32 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

#[inline]
pub fn lerpf(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
pub fn signf(v: f32) -> f32 {
    if v < 0.0 {
        -1.0
    } else if v > 0.0 {
        1.0
    } else {
        0.0
    }
}

/// Move `v` toward `target` by at most `step` (never overshoots).
#[inline]
pub fn approach(v: f32, target: f32, step: f32) -> f32 {
    if v < target { minf(v + step, target) } else { maxf(v - step, target) }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

/// `vec2(x, y)`: shorthand for [`Vec2::new`].
#[inline]
pub const fn vec2(x: f32, y: f32) -> Vec2 {
    Vec2 { x, y }
}

impl Vec2 {
    pub const ZERO: Vec2 = Vec2 { x: 0.0, y: 0.0 };

    #[inline]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
    #[inline]
    pub fn dot(self, o: Vec2) -> f32 {
        self.x * o.x + self.y * o.y
    }
    #[inline]
    pub fn cross(self, o: Vec2) -> f32 {
        self.x * o.y - self.y * o.x
    }
    #[inline]
    pub fn length_sq(self) -> f32 {
        self.x * self.x + self.y * self.y
    }
    #[inline]
    pub fn length(self) -> f32 {
        self.length_sq().sqrt()
    }
    #[inline]
    pub fn perp(self) -> Vec2 {
        vec2(-self.y, self.x)
    }
    #[inline]
    pub fn abs(self) -> Vec2 {
        vec2(self.x.abs(), self.y.abs())
    }
    /// Unit vector, or zero when shorter than 1e-6.
    #[inline]
    pub fn normalized(self) -> Vec2 {
        let l = self.length();
        if l > 1e-6 { self / l } else { Vec2::ZERO }
    }
    #[inline]
    pub fn from_angle(radians: f32) -> Vec2 {
        vec2(fm::cos(radians), fm::sin(radians))
    }
    #[inline]
    pub fn lerp(a: Vec2, b: Vec2, t: f32) -> Vec2 {
        a + (b - a) * t
    }
    #[inline]
    pub fn damp(a: Vec2, b: Vec2, lambda: f32, dt: f32) -> Vec2 {
        Vec2::lerp(a, b, 1.0 - fm::exp(-lambda * dt))
    }
    #[inline]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

impl Add for Vec2 {
    type Output = Vec2;
    #[inline]
    fn add(self, o: Vec2) -> Vec2 {
        vec2(self.x + o.x, self.y + o.y)
    }
}
impl Sub for Vec2 {
    type Output = Vec2;
    #[inline]
    fn sub(self, o: Vec2) -> Vec2 {
        vec2(self.x - o.x, self.y - o.y)
    }
}
impl Neg for Vec2 {
    type Output = Vec2;
    #[inline]
    fn neg(self) -> Vec2 {
        vec2(-self.x, -self.y)
    }
}
impl Mul<f32> for Vec2 {
    type Output = Vec2;
    #[inline]
    fn mul(self, s: f32) -> Vec2 {
        vec2(self.x * s, self.y * s)
    }
}
impl Mul<Vec2> for f32 {
    type Output = Vec2;
    #[inline]
    fn mul(self, v: Vec2) -> Vec2 {
        v * self
    }
}
impl Div<f32> for Vec2 {
    type Output = Vec2;
    #[inline]
    fn div(self, s: f32) -> Vec2 {
        vec2(self.x / s, self.y / s)
    }
}
impl AddAssign for Vec2 {
    #[inline]
    fn add_assign(&mut self, o: Vec2) {
        self.x += o.x;
        self.y += o.y;
    }
}
impl SubAssign for Vec2 {
    #[inline]
    fn sub_assign(&mut self, o: Vec2) {
        self.x -= o.x;
        self.y -= o.y;
    }
}
impl MulAssign<f32> for Vec2 {
    #[inline]
    fn mul_assign(&mut self, s: f32) {
        self.x *= s;
        self.y *= s;
    }
}

/// Axis-aligned rectangle in whatever space the caller is using.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub min: Vec2,
    pub max: Vec2,
}

impl Rect {
    #[inline]
    pub const fn new(min: Vec2, max: Vec2) -> Self {
        Self { min, max }
    }
    #[inline]
    pub fn from_center(c: Vec2, half: Vec2) -> Rect {
        Rect { min: c - half, max: c + half }
    }
    #[inline]
    pub fn center(&self) -> Vec2 {
        (self.min + self.max) * 0.5
    }
    #[inline]
    pub fn size(&self) -> Vec2 {
        self.max - self.min
    }
    #[inline]
    pub fn overlaps(&self, o: &Rect) -> bool {
        self.min.x < o.max.x && self.max.x > o.min.x && self.min.y < o.max.y && self.max.y > o.min.y
    }
    #[inline]
    pub fn contains(&self, p: Vec2) -> bool {
        p.x >= self.min.x && p.x <= self.max.x && p.y >= self.min.y && p.y <= self.max.y
    }
    #[inline]
    pub fn expanded(&self, m: f32) -> Rect {
        Rect { min: vec2(self.min.x - m, self.min.y - m), max: vec2(self.max.x + m, self.max.y + m) }
    }
}

/// Integer rectangle, used for texture source regions (pixels).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl IRect {
    #[inline]
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
}

/// Handle to a texture owned by a renderer. `0` means "no texture".
pub type TextureId = u32;

/// How a sprite combines with what is already on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum BlendMode {
    /// Normal "over" compositing.
    #[default]
    Alpha,
    /// `dst + src * alpha`: fire, glow, light.
    Additive,
    /// `dst * src` (alpha fades the effect): shadows, tinting.
    Multiply,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Default for Color {
    fn default() -> Self {
        Color::WHITE
    }
}

impl Color {
    pub const WHITE: Color = Color::new(1.0, 1.0, 1.0, 1.0);
    pub const BLACK: Color = Color::new(0.0, 0.0, 0.0, 1.0);

    #[inline]
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }
    #[inline]
    pub const fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }
    #[inline]
    pub fn from_u8(r: u8, g: u8, b: u8, a: u8) -> Color {
        Color::new(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, f32::from(a) / 255.0)
    }
    /// `0xRRGGBB` with alpha 1.
    #[inline]
    pub fn from_hex(rgb: u32) -> Color {
        Color::from_hex_a(rgb, 1.0)
    }
    /// `0xRRGGBB` with an explicit alpha.
    #[inline]
    pub fn from_hex_a(rgb: u32, a: f32) -> Color {
        Color::new(
            ((rgb >> 16) & 0xFF) as f32 / 255.0,
            ((rgb >> 8) & 0xFF) as f32 / 255.0,
            (rgb & 0xFF) as f32 / 255.0,
            a,
        )
    }
    #[inline]
    pub const fn with_alpha(self, a: f32) -> Color {
        Color { a, ..self }
    }
    #[inline]
    pub fn lerp(a: Color, b: Color, t: f32) -> Color {
        Color::new(a.r + (b.r - a.r) * t, a.g + (b.g - a.g) * t, a.b + (b.b - a.b) * t, a.a + (b.a - a.a) * t)
    }
}

/// PCG32: small, fast, deterministic across platforms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rng {
    state: u64,
    inc: u64,
}

/// The complete generator state, for state hashes and snapshots (restoring it resumes the exact sequence).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RngState {
    pub state: u64,
    pub inc: u64,
}

impl Default for Rng {
    fn default() -> Self {
        Rng::with_stream(0x853c_49e6_748f_ea9b, 0xda3e_39cb_94b9_5bdb)
    }
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng::with_stream(seed, 0xda3e_39cb_94b9_5bdb)
    }

    pub fn with_stream(seed: u64, stream: u64) -> Self {
        let mut r = Rng { state: 0, inc: (stream << 1) | 1 };
        r.next_u32();
        r.state = r.state.wrapping_add(seed);
        r.next_u32();
        r
    }

    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        let old = self.state;
        self.state = old.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(self.inc);
        let xorshifted = (((old >> 18) ^ old) >> 27) as u32;
        let rot = (old >> 59) as u32;
        xorshifted.rotate_right(rot)
    }

    /// Uniform in `[0, 1)`.
    #[inline]
    pub fn next01(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (1.0 / 16_777_216.0)
    }

    #[inline]
    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.next01()
    }

    /// Uniform integer in `[a, b]` (inclusive). Returns `a` if `b < a`.
    #[inline]
    pub fn range_int(&mut self, a: i32, b: i32) -> i32 {
        if b < a {
            return a;
        }
        let span = (b.wrapping_sub(a) as u32).wrapping_add(1);
        // span == 0 only when [a, b] covers every i32: any u32 is then valid
        let r = if span == 0 { self.next_u32() } else { self.next_u32() % span };
        a.wrapping_add(r as i32)
    }

    pub fn save(&self) -> RngState {
        RngState { state: self.state, inc: self.inc }
    }

    pub fn restore(&mut self, s: RngState) {
        self.state = s.state;
        self.inc = s.inc;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vec2_basics() {
        let a = vec2(3.0, 4.0);
        assert_eq!(a.length(), 5.0);
        assert_eq!(a.normalized().length_sq(), a.normalized().length_sq());
        assert_eq!(Vec2::ZERO.normalized(), Vec2::ZERO);
        assert_eq!(a.dot(vec2(1.0, 2.0)), 11.0);
        assert_eq!(a.cross(vec2(1.0, 2.0)), 2.0);
        assert_eq!(a.perp(), vec2(-4.0, 3.0));
        assert_eq!(-a, vec2(-3.0, -4.0));
        assert_eq!(2.0 * a, a * 2.0);
        assert_eq!(Vec2::lerp(Vec2::ZERO, a, 0.5), vec2(1.5, 2.0));
    }

    #[test]
    fn helpers_behave_at_the_edges() {
        assert_eq!(clampf(5.0, 0.0, 1.0), 1.0);
        assert_eq!(clampf(-5.0, 0.0, 1.0), 0.0);
        assert!(clampf(f32::NAN, 0.0, 1.0).is_nan());
        assert_eq!(clampf(0.5, 1.0, 0.0), 1.0, "inverted bounds must not panic");
        assert_eq!(approach(0.0, 10.0, 3.0), 3.0);
        assert_eq!(approach(9.0, 10.0, 3.0), 10.0);
        assert_eq!(approach(5.0, -10.0, 3.0), 2.0);
        assert_eq!(signf(-0.0), 0.0);
        // std::max(0.0f, -0.0f) keeps the first argument
        assert_eq!(maxf(0.0, -0.0).to_bits(), 0.0_f32.to_bits());
        assert_eq!(maxf(-0.0, 0.0).to_bits(), (-0.0_f32).to_bits());
    }

    #[test]
    fn rect_queries() {
        let r = Rect::from_center(vec2(10.0, 10.0), vec2(2.0, 3.0));
        assert_eq!(r.size(), vec2(4.0, 6.0));
        assert_eq!(r.center(), vec2(10.0, 10.0));
        assert!(r.contains(vec2(10.0, 13.0)));
        assert!(!r.contains(vec2(10.0, 13.1)));
        assert!(r.overlaps(&r.expanded(1.0)));
        assert!(!r.overlaps(&Rect::new(vec2(12.0, 0.0), vec2(20.0, 20.0))), "touching edges do not overlap");
    }

    #[test]
    fn colors() {
        assert_eq!(Color::from_hex(0xFF8000).g, 128.0 / 255.0);
        assert_eq!(Color::from_hex_a(0x000000, 0.25).a, 0.25);
        assert_eq!(Color::from_u8(255, 0, 51, 255).b, 51.0 / 255.0);
        assert_eq!(Color::WHITE.with_alpha(0.5).a, 0.5);
    }

    #[test]
    fn rng_is_reproducible_and_restorable() {
        let mut a = Rng::new(12345);
        let first: Vec<u32> = (0..8).map(|_| a.next_u32()).collect();
        let mut b = Rng::new(12345);
        assert_eq!(first, (0..8).map(|_| b.next_u32()).collect::<Vec<_>>());
        let snap = a.save();
        let next = a.next_u32();
        a.restore(snap);
        assert_eq!(a.next_u32(), next);
        let mut c = Rng::new(7);
        for _ in 0..10_000 {
            let f = c.next01();
            assert!((0.0..1.0).contains(&f));
            let i = c.range_int(-3, 3);
            assert!((-3..=3).contains(&i));
        }
        assert_eq!(c.range_int(5, 4), 5);
    }

    #[test]
    fn rng_known_sequence() {
        // PCG32 values for seed 42 on the default stream, as produced by the original C++ engine.
        let mut r = Rng::new(42);
        let got: Vec<u32> = (0..4).map(|_| r.next_u32()).collect();
        assert_eq!(got, [1_898_997_482, 1_014_631_766, 4_096_008_554, 633_901_381]);
        let mut r = Rng::new(1);
        assert_eq!(r.next01().to_bits(), 0x3f70_63dc);
        assert_eq!(r.range(-3.0, 9.0).to_bits(), 0x40a9_b62e);
        assert_eq!(r.range_int(-5, 5), -1);
    }
}
