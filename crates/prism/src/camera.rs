//! 2D camera: world<->screen mapping, smooth follow, bounds clamping, trauma-based shake.

use crate::types::{Rect, Rng, Vec2, clampf, maxf, vec2};

#[derive(Clone, Debug)]
pub struct Camera2D {
    /// World point at the centre of the screen.
    pub position: Vec2,
    pub zoom: f32,
    /// Screen size in pixels (set by the engine).
    pub viewport: Vec2,

    pub use_bounds: bool,
    /// World rectangle the view is kept inside (centred if smaller than the view).
    pub bounds: Rect,

    /// 0..1; shake strength is `trauma^2`.
    pub trauma: f32,
    /// Trauma lost per second.
    pub trauma_decay: f32,
    /// Pixels at `trauma == 1`.
    pub max_shake: f32,
    pub shake_offset: Vec2,

    rng: Rng,
}

impl Default for Camera2D {
    fn default() -> Self {
        Camera2D {
            position: Vec2::ZERO,
            zoom: 1.0,
            viewport: vec2(1280.0, 720.0),
            use_bounds: false,
            bounds: Rect::default(),
            trauma: 0.0,
            trauma_decay: 1.6,
            max_shake: 14.0,
            shake_offset: Vec2::ZERO,
            rng: Rng::new(0x00CA_3E4A),
        }
    }
}

impl Camera2D {
    pub fn snap_to(&mut self, p: Vec2) {
        self.position = p;
        self.clamp_to_bounds();
    }

    /// Frame-rate independent ease toward `target`. `lambda` ~ 4 (lazy) .. 15 (tight).
    pub fn follow(&mut self, target: Vec2, lambda: f32, dt: f32) {
        self.position = Vec2::damp(self.position, target, lambda, dt);
        self.clamp_to_bounds();
    }

    pub fn add_trauma(&mut self, amount: f32) {
        self.trauma = clampf(self.trauma + amount, 0.0, 1.0);
    }

    pub fn update(&mut self, dt: f32) {
        self.trauma = maxf(0.0, self.trauma - self.trauma_decay * dt);
        if self.trauma > 0.0 {
            let s = self.trauma * self.trauma * self.max_shake;
            // evaluation order matters: x is drawn before y
            let x = self.rng.range(-1.0, 1.0) * s;
            let y = self.rng.range(-1.0, 1.0) * s;
            self.shake_offset = vec2(x, y);
        } else {
            self.shake_offset = Vec2::ZERO;
        }
        self.clamp_to_bounds();
    }

    pub fn effective_position(&self) -> Vec2 {
        self.position + self.shake_offset
    }

    pub fn world_to_screen(&self, w: Vec2) -> Vec2 {
        (w - self.effective_position()) * self.zoom + self.viewport * 0.5
    }

    pub fn screen_to_world(&self, s: Vec2) -> Vec2 {
        (s - self.viewport * 0.5) / self.zoom + self.effective_position()
    }

    pub fn visible_rect(&self) -> Rect {
        let half = self.viewport * (0.5 / self.zoom);
        Rect::from_center(self.effective_position(), half)
    }

    fn clamp_to_bounds(&mut self) {
        if !self.use_bounds {
            return;
        }
        let half = self.viewport * (0.5 / self.zoom);
        let size = self.bounds.size();
        let b = &self.bounds;
        self.position.x = if size.x <= half.x * 2.0 {
            b.center().x
        } else {
            clampf(self.position.x, b.min.x + half.x, b.max.x - half.x)
        };
        self.position.y = if size.y <= half.y * 2.0 {
            b.center().y
        } else {
            clampf(self.position.y, b.min.y + half.y, b.max.y - half.y)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_screen_roundtrip_with_zoom() {
        let mut c =
            Camera2D { viewport: vec2(800.0, 600.0), zoom: 2.0, position: vec2(100.0, 50.0), ..Default::default() };
        assert_eq!(c.world_to_screen(vec2(100.0, 50.0)), vec2(400.0, 300.0));
        let p = vec2(130.0, 20.0);
        let back = c.screen_to_world(c.world_to_screen(p));
        assert!((back - p).length() < 1e-4);
        c.shake_offset = vec2(3.0, -2.0);
        assert_eq!(c.effective_position(), vec2(103.0, 48.0));
        let r = c.visible_rect();
        assert_eq!(r.size(), vec2(400.0, 300.0));
    }

    #[test]
    fn bounds_clamp_and_center_when_smaller_than_view() {
        let mut c = Camera2D { viewport: vec2(200.0, 100.0), use_bounds: true, ..Default::default() };
        c.bounds = Rect::new(vec2(0.0, 0.0), vec2(1000.0, 500.0));
        c.snap_to(vec2(-50.0, 9999.0));
        assert_eq!(c.position, vec2(100.0, 450.0));
        c.bounds = Rect::new(vec2(0.0, 0.0), vec2(100.0, 50.0)); // smaller than the view: centred
        c.snap_to(vec2(900.0, 900.0));
        assert_eq!(c.position, vec2(50.0, 25.0));
    }

    #[test]
    fn follow_converges_and_trauma_decays() {
        let mut c = Camera2D::default();
        for _ in 0..600 {
            c.follow(vec2(300.0, -200.0), 6.0, 1.0 / 60.0);
        }
        assert!((c.position - vec2(300.0, -200.0)).length() < 0.01);
        c.add_trauma(5.0);
        assert_eq!(c.trauma, 1.0);
        c.update(0.1);
        assert!(c.shake_offset.length() > 0.0);
        for _ in 0..120 {
            c.update(0.1);
        }
        assert_eq!(c.trauma, 0.0);
        assert_eq!(c.shake_offset, Vec2::ZERO);
    }
}
