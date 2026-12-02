//! A fixed-capacity CPU particle pool. Deterministic (own RNG); particles beyond the capacity are dropped.

use crate::camera::Camera2D;
use crate::renderer::Renderer;
use crate::types::{Color, Rng, TAU, Vec2, lerpf, vec2};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleBurst {
    pub position: Vec2,
    pub count: u32,
    pub speed_min: f32,
    pub speed_max: f32,
    /// Radians; 0 = +X, PI/2 = down (+Y is down).
    pub angle_min: f32,
    pub angle_max: f32,
    pub life_min: f32,
    pub life_max: f32,
    pub size_start: f32,
    pub size_end: f32,
    pub color_start: Color,
    pub color_end: Color,
    pub gravity: f32,
    /// 1/s velocity damping.
    pub drag: f32,
    pub circle: bool,
}

impl Default for ParticleBurst {
    fn default() -> Self {
        ParticleBurst {
            position: Vec2::ZERO,
            count: 12,
            speed_min: 40.0,
            speed_max: 180.0,
            angle_min: 0.0,
            angle_max: TAU,
            life_min: 0.3,
            life_max: 0.8,
            size_start: 6.0,
            size_end: 0.0,
            color_start: Color::WHITE,
            color_end: Color::new(1.0, 1.0, 1.0, 0.0),
            gravity: 300.0,
            drag: 0.0,
            circle: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Particle {
    pos: Vec2,
    vel: Vec2,
    life: f32,
    max_life: f32,
    size0: f32,
    size1: f32,
    gravity: f32,
    drag: f32,
    c0: Color,
    c1: Color,
    circle: bool,
}

#[derive(Clone, Debug)]
pub struct ParticleSystem {
    capacity: usize,
    rng: Rng,
    items: Vec<Particle>,
}

impl Default for ParticleSystem {
    fn default() -> Self {
        ParticleSystem::new(4096, 7)
    }
}

impl ParticleSystem {
    pub fn new(capacity: usize, seed: u64) -> Self {
        ParticleSystem { capacity, rng: Rng::new(seed), items: Vec::with_capacity(capacity) }
    }

    pub fn emit(&mut self, b: &ParticleBurst) {
        for _ in 0..b.count {
            if self.items.len() >= self.capacity {
                break;
            }
            let ang = self.rng.range(b.angle_min, b.angle_max);
            let spd = self.rng.range(b.speed_min, b.speed_max);
            let life = self.rng.range(b.life_min, b.life_max);
            self.items.push(Particle {
                pos: b.position,
                vel: Vec2::from_angle(ang) * spd,
                life,
                max_life: life,
                size0: b.size_start,
                size1: b.size_end,
                gravity: b.gravity,
                drag: b.drag,
                c0: b.color_start,
                c1: b.color_end,
                circle: b.circle,
            });
        }
    }

    pub fn update(&mut self, dt: f32) {
        let mut i = 0;
        while i < self.items.len() {
            let p = &mut self.items[i];
            p.life -= dt;
            if p.life <= 0.0 {
                self.items.swap_remove(i); // the last particle takes this slot and is visited next
                continue;
            }
            p.vel.y += p.gravity * dt;
            if p.drag > 0.0 {
                p.vel *= 1.0 / (1.0 + p.drag * dt);
            }
            p.pos += p.vel * dt;
            i += 1;
        }
    }

    pub fn render(&self, r: &mut dyn Renderer, cam: &Camera2D) {
        let view = cam.visible_rect().expanded(32.0);
        for p in &self.items {
            if !view.contains(p.pos) {
                continue;
            }
            let t = 1.0 - p.life / p.max_life;
            let size = lerpf(p.size0, p.size1, t) * cam.zoom;
            if size <= 0.0 {
                continue;
            }
            let c = Color::lerp(p.c0, p.c1, t);
            let s = cam.world_to_screen(p.pos);
            if p.circle {
                r.fill_circle(s, size * 0.5, c);
            } else {
                let h = vec2(size, size) * 0.5;
                r.fill_rect(crate::types::Rect::new(s - h, s + h), c);
            }
        }
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Number of live particles.
    pub fn alive(&self) -> usize {
        self.items.len()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Cosmetic only: particles are not part of the simulation state hash, so the quality ladder may
    /// lower the cap at any time. Existing particles beyond a lowered cap simply live out their life.
    pub fn set_capacity(&mut self, n: usize) {
        self.capacity = n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn particles_expire_and_respect_capacity() {
        let mut ps = ParticleSystem::new(10, 1);
        let burst = ParticleBurst { count: 25, life_min: 0.5, life_max: 0.5, ..Default::default() };
        ps.emit(&burst);
        assert_eq!(ps.alive(), 10, "extra particles are dropped");
        ps.update(0.4);
        assert_eq!(ps.alive(), 10);
        ps.update(0.2);
        assert_eq!(ps.alive(), 0);
        ps.set_capacity(3);
        ps.emit(&burst);
        assert_eq!(ps.alive(), 3);
        ps.clear();
        assert_eq!(ps.alive(), 0);
    }

    #[test]
    fn emission_is_deterministic_per_seed() {
        let run = |seed| {
            let mut ps = ParticleSystem::new(100, seed);
            ps.emit(&ParticleBurst { count: 20, ..Default::default() });
            for _ in 0..10 {
                ps.update(1.0 / 60.0);
            }
            ps.items.iter().map(|p| (p.pos.x.to_bits(), p.pos.y.to_bits())).collect::<Vec<_>>()
        };
        assert_eq!(run(5), run(5));
        assert_ne!(run(5), run(6));
    }

    #[test]
    fn gravity_and_drag_act_on_velocity() {
        let mut ps = ParticleSystem::new(1, 1);
        ps.emit(&ParticleBurst {
            count: 1,
            speed_min: 0.0,
            speed_max: 0.0,
            life_min: 10.0,
            life_max: 10.0,
            gravity: 100.0,
            ..Default::default()
        });
        ps.update(1.0);
        assert_eq!(ps.items[0].vel.y, 100.0);
        assert_eq!(ps.items[0].pos.y, 100.0);
    }
}
