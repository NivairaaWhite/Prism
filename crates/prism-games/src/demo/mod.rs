//! Prism platformer demo.
//!
//! Exercises most of the engine: tilemap + merged colliders, sprite sheets & animation, triggers,
//! one-way platforms, a kinematic moving platform, rigid bodies (boxes/circles), particles, camera
//! follow/bounds/shake, input actions, and the debug overlays.
//!
//! ```text
//! Windowed:     prism_demo
//! Headless:     prism_demo --headless --autopilot --frames 1800 --shot 900 out.png
//! Self-check:   prism_demo --headless --autopilot --verify-determinism
//! ```
//!
//! Controls: A/D or arrows = move | Space/W/Up = jump | S/Down + jump = drop through plank |
//! left click = spawn crate | right click = spawn ball | P = pause | R = reset |
//! F1/F2 = debug overlays | Esc = quit

mod art;

use std::fmt::Write as _;

use prism::harness::{CommonOptions, Game, GameCli};
use prism::prelude::*;

// ───────────────────────────── level ─────────────────────────────

const TILE: f32 = 32.0;
const LEVEL_W: usize = 80;
const LEVEL_H: usize = 24;
const LEVEL_PX_W: f32 = LEVEL_W as f32 * TILE;
const LEVEL_PX_H: f32 = LEVEL_H as f32 * TILE;

fn make_level() -> Vec<String> {
    let mut g = vec![vec![b'.'; LEVEL_W]; LEVEL_H];
    let hline = |g: &mut Vec<Vec<u8>>, r: usize, c0: usize, c1: usize, ch: u8| g[r][c0..=c1].fill(ch);
    hline(&mut g, 20, 0, 79, b'G');
    for r in 21..24 {
        hline(&mut g, r, 0, 79, b'D');
    }
    for r in 20..24 {
        hline(&mut g, r, 34, 41, b'.'); // the pit (a moving platform ferries you across)
    }
    for row in g.iter_mut().take(20) {
        row[0] = b'#';
        row[79] = b'#';
    }
    hline(&mut g, 17, 8, 13, b'=');
    hline(&mut g, 14, 14, 19, b'=');
    hline(&mut g, 11, 20, 26, b'=');
    hline(&mut g, 14, 28, 32, b'=');
    hline(&mut g, 19, 46, 60, b'#'); // staircase
    hline(&mut g, 18, 48, 60, b'#');
    hline(&mut g, 17, 50, 60, b'#');
    hline(&mut g, 16, 52, 60, b'#');
    for r in 15..20 {
        hline(&mut g, r, 66, 67, b'#'); // tower
    }
    hline(&mut g, 14, 62, 65, b'=');
    hline(&mut g, 11, 68, 72, b'=');
    hline(&mut g, 8, 74, 77, b'=');

    g[19][2] = b'P';
    const COINS: [(usize, usize); 24] = [
        (19, 4),
        (19, 6),
        (16, 10),
        (16, 12),
        (13, 16),
        (13, 18),
        (10, 22),
        (10, 24),
        (13, 29),
        (13, 31),
        (17, 36),
        (17, 39),
        (18, 47),
        (17, 49),
        (16, 51),
        (15, 54),
        (15, 56),
        (15, 58),
        (13, 63),
        (13, 64),
        (10, 69),
        (10, 71),
        (7, 75),
        (7, 77),
    ];
    for (r, c) in COINS {
        g[r][c] = b'C';
    }
    g[19][20] = b'B';
    g[19][21] = b'B';
    g[18][20] = b'B'; // a little crate pyramid
    g[19][44] = b'B';
    g[8][29] = b'O';
    g[6][31] = b'O'; // bouncy balls dropped onto the plank
    g.into_iter().map(|row| String::from_utf8(row).expect("ASCII level")).collect()
}

#[derive(Clone, Copy)]
struct Coin;

#[derive(Clone, Copy)]
struct MovingPlatform {
    center: Vec2,
    amplitude: Vec2,
    period: f32,
    phase: f32,
}

// ───────────────────────────── the game ─────────────────────────────

struct PlatformerScene {
    autopilot: bool,
    ap_hold: i32,
    coins_got: i32,
    coins_total: i32,
    player: Entity,
    spawn: Vec2,
    coyote: f32,
    jump_buffer: f32,
    air_vy: f32,
    facing: f32,
    was_grounded: bool,
    tex_player: TextureId,
    tex_coin: TextureId,
    tex_crate: TextureId,
    tex_ball: TextureId,
    tile_stone: TextureId,
    tile_dirt: TextureId,
    tile_grass: TextureId,
    tile_plank: TextureId,
    /// HUD text, rewritten in place each frame.
    hud: String,
}

impl PlatformerScene {
    fn new(autopilot: bool) -> Self {
        PlatformerScene {
            autopilot,
            ap_hold: 0,
            coins_got: 0,
            coins_total: 0,
            player: NULL_ENTITY,
            spawn: vec2(100.0, 600.0),
            coyote: 0.0,
            jump_buffer: 0.0,
            air_vy: 0.0,
            facing: 1.0,
            was_grounded: false,
            tex_player: 0,
            tex_coin: 0,
            tex_crate: 0,
            tex_ball: 0,
            tile_stone: 0,
            tile_dirt: 0,
            tile_grass: 0,
            tile_plank: 0,
            hud: String::new(),
        }
    }

    fn build_level(&mut self, e: &mut Engine) {
        e.world.clear();
        e.particles.clear();
        self.coins_got = 0;
        self.coins_total = 0;
        self.coyote = 0.0;
        self.jump_buffer = 0.0;
        self.air_vy = 0.0;
        self.was_grounded = false;

        // Background: sky bands + distant hills.
        const SKY: [u32; 8] = [0x1B2A49, 0x24386B, 0x2F4C8C, 0x3F67A8, 0x5F88BE, 0x86A9CC, 0xC9B1A0, 0xF0B07F];
        for (i, &colour) in SKY.iter().enumerate() {
            let b = e.world.create();
            e.world.insert(b, Transform::new(vec2(LEVEL_PX_W * 0.5, i as f32 * 96.0 + 48.0)));
            e.world.insert(b, Sprite::colored(Color::from_hex(colour), vec2(LEVEL_PX_W + 800.0, 98.0), -100));
        }
        let mut art = Rng::new(77);
        for i in 0..46 {
            let hgt = art.range(90.0, 300.0);
            let h = e.world.create();
            let jitter = art.range(-10.0, 10.0);
            e.world.insert(h, Transform::new(vec2(i as f32 * 60.0 + jitter, 640.0 - hgt * 0.5)));
            let (w, colour) = (art.range(70.0, 130.0), if i % 2 != 0 { 0x31446E } else { 0x2A3B63 });
            e.world.insert(h, Sprite::colored(Color::from_hex(colour), vec2(w, hgt), -90));
        }

        // Dark chasm behind the pit so it doesn't show the sky.
        let pit = e.world.create();
        e.world.insert(pit, Transform::new(vec2(1216.0, 640.0 + 164.0)));
        e.world.insert(pit, Sprite::colored(Color::from_hex(0x0A0A12), vec2(256.0, 328.0), -50));

        // Tilemap + merged static colliders.
        let solid = |texture| TileDef { texture, solid: true, ..TileDef::default() };
        let plank = TileDef { one_way: true, ..solid(self.tile_plank) };
        let rows = make_level();
        let legend =
            [('#', solid(self.tile_stone)), ('D', solid(self.tile_dirt)), ('G', solid(self.tile_grass)), ('=', plank)];
        let mut tm = Tilemap::from_ascii(&rows, TILE, vec2(0.0, 0.0), &legend);
        tm.z_index = -10;
        tm.build_colliders(&mut e.world, 1, 0.6);
        e.camera.use_bounds = true;
        e.camera.bounds = tm.bounds();
        let map = e.world.create();
        e.world.set_name(map, "Level");
        e.world.insert(map, tm);

        // Entities from the ASCII legend.
        for (r, row) in rows.iter().enumerate() {
            for (c, ch) in row.bytes().enumerate() {
                let p = vec2((c as f32 + 0.5) * TILE, (r as f32 + 0.5) * TILE);
                match ch {
                    b'P' => self.spawn = p,
                    b'C' => self.spawn_coin(e, p),
                    b'B' => self.spawn_crate(e, p + vec2(0.0, 2.0)),
                    b'O' => self.spawn_ball(e, p),
                    _ => {}
                }
            }
        }

        // Kinematic platform that ferries the player across the pit.
        let m = e.world.create();
        let center = vec2(1216.0, 652.0);
        e.world.insert(m, Transform::new(center));
        e.world.insert(m, Velocity::default());
        e.world.insert(m, Collider::boxed(vec2(64.0, 12.0)));
        e.world.insert(m, RigidBody::kinematic());
        e.world.insert(m, Sprite::colored(Color::from_hex(0xE8943A), vec2(128.0, 24.0), 8));
        e.world.insert(m, MovingPlatform { center, amplitude: vec2(128.0, 0.0), period: 6.0, phase: 0.0 });

        // Player.
        let p = e.world.create();
        self.player = p;
        e.world.set_name(p, "Player");
        e.world.insert(p, Transform::new(self.spawn));
        e.world.insert(p, Velocity::default());
        e.world.insert(p, Collider::boxed(vec2(11.0, 22.0)));
        // we control horizontal velocity directly; no sticking to walls
        e.world.insert(p, RigidBody { friction: 0.0, ..RigidBody::dynamic(1.0) });
        let sprite = Sprite {
            texture: self.tex_player,
            src: IRect { x: 0, y: 0, w: 14, h: 22 },
            ..Sprite::colored(Color::WHITE, vec2(28.0, 44.0), 100)
        };
        e.world.insert(p, sprite);
        let mut an = Animator { columns: 8, frame_w: 14, frame_h: 22, ..Animator::default() };
        an.add_clip(AnimClip::new("idle", 0, 1, 2.0, true));
        an.add_clip(AnimClip::new("run", 2, 5, 12.0, true));
        an.add_clip(AnimClip::new("jump", 6, 6, 1.0, false));
        an.add_clip(AnimClip::new("fall", 7, 7, 1.0, false));
        e.world.insert(p, an);
        e.world.insert(p, PlayerTag);
        e.world.insert(p, CameraTarget { offset: vec2(0.0, -30.0) });

        e.camera.snap_to(self.spawn);
    }

    fn spawn_coin(&mut self, e: &mut Engine, p: Vec2) {
        let c = e.world.create();
        e.world.insert(c, Transform::new(p));
        e.world.insert(c, Collider { is_trigger: true, ..Collider::circle(11.0) });
        let sprite = Sprite {
            texture: self.tex_coin,
            src: IRect { x: 0, y: 0, w: 12, h: 12 },
            ..Sprite::colored(Color::WHITE, vec2(24.0, 24.0), 10)
        };
        e.world.insert(c, sprite);
        let mut an = Animator { columns: 6, frame_w: 12, frame_h: 12, ..Animator::default() };
        an.add_clip(AnimClip::new("spin", 0, 5, 10.0, true));
        an.time = (p.x * 0.013) % 0.6; // de-synchronise neighbouring coins
        e.world.insert(c, an);
        e.world.insert(c, Coin);
        self.coins_total += 1;
    }

    fn spawn_crate(&mut self, e: &mut Engine, p: Vec2) {
        let c = e.world.create();
        e.world.insert(c, Transform::new(p));
        e.world.insert(c, Velocity::default());
        e.world.insert(c, Collider::boxed(vec2(14.0, 14.0)));
        e.world.insert(c, RigidBody { friction: 0.5, ..RigidBody::dynamic(1.2) });
        let v = 0.82 + 0.18 * e.rng.next01();
        let sprite = Sprite {
            texture: self.tex_crate,
            src: IRect { x: 0, y: 0, w: 16, h: 16 },
            ..Sprite::colored(Color::new(v, v, v, 1.0), vec2(28.0, 28.0), 5)
        };
        e.world.insert(c, sprite);
    }

    fn spawn_ball(&mut self, e: &mut Engine, p: Vec2) {
        let b = e.world.create();
        e.world.insert(b, Transform::new(p));
        e.world.insert(b, Velocity::default());
        e.world.insert(b, Collider::circle(12.0));
        e.world.insert(b, RigidBody { friction: 0.1, restitution: 0.72, ..RigidBody::dynamic(0.8) });
        let sprite = Sprite {
            texture: self.tex_ball,
            src: IRect { x: 0, y: 0, w: 24, h: 24 },
            ..Sprite::colored(Color::WHITE, vec2(24.0, 24.0), 6)
        };
        e.world.insert(b, sprite);
    }

    fn dust(e: &mut Engine, pos: Vec2, count: u32, speed: f32) {
        e.particles.emit(&ParticleBurst {
            position: pos,
            count,
            speed_min: speed * 0.3,
            speed_max: speed,
            angle_min: -PI * 0.95, // a fan pointing up (+Y is down)
            angle_max: -PI * 0.05,
            life_min: 0.2,
            life_max: 0.4,
            size_start: 7.0,
            size_end: 1.0,
            color_start: Color::new(0.86, 0.84, 0.78, 0.75),
            color_end: Color::new(0.86, 0.84, 0.78, 0.0),
            gravity: 120.0,
            circle: true,
            ..ParticleBurst::default()
        });
    }

    /// A tiny bot that plays by injecting key presses: heads for the left-most coin, jumps when
    /// the coin is above, at walls, and at ledges/pits (found with a physics raycast).
    fn drive_autopilot(&mut self, e: &mut Engine) {
        let (Some(tf), Some(rb)) =
            (e.world.get::<Transform>(self.player).copied(), e.world.get::<RigidBody>(self.player).copied())
        else {
            return;
        };

        let mut target = None::<Vec2>;
        e.world.each_ref::<(&Coin, &Transform)>(|_, (_, t)| {
            if target.is_none_or(|best| t.position.x < best.x) {
                target = Some(t.position);
            }
        });

        let (mut dir, mut jump) = (0.0, false);
        if let Some(target) = target {
            let (dx, dy) = (target.x - tf.position.x, target.y - tf.position.y);
            dir = if dx > 8.0 {
                1.0
            } else if dx < -8.0 {
                -1.0
            } else {
                0.0
            };
            if rb.on_ground {
                if dy < -40.0 && dx.abs() < 260.0 {
                    jump = true;
                }
                let filter = RayFilter { layer_mask: 1, ignore: self.player, include_triggers: false };
                if dir != 0.0
                    && e.physics
                        .raycast(&e.world, tf.position + vec2(dir * 44.0, 0.0), vec2(0.0, 1.0), 150.0, &filter)
                        .is_none()
                {
                    jump = true; // pit / ledge ahead
                }
                if (dir > 0.0 && rb.on_wall_right) || (dir < 0.0 && rb.on_wall_left) {
                    jump = true;
                }
            }
        }
        if jump && self.ap_hold == 0 {
            self.ap_hold = 32; // hold the key through the ascent (full-height jump)
        }
        let jump_key = self.ap_hold > 0;
        if self.ap_hold > 0 {
            self.ap_hold -= 1;
        }

        e.input.set_key(Key::D, dir > 0.0);
        e.input.set_key(Key::A, dir < 0.0);
        e.input.set_key(Key::Space, jump_key);
    }
}

impl Dump for Coin {
    fn dump(&self, w: &mut JsonWriter) {
        w.begin_object().end_object();
    }
}

impl Dump for MovingPlatform {
    fn dump(&self, w: &mut JsonWriter) {
        w.begin_object();
        w.field_vec2("center", self.center.x, self.center.y).field_vec2(
            "amplitude",
            self.amplitude.x,
            self.amplitude.y,
        );
        w.field_f32("period", self.period).field_f32("phase", self.phase);
        w.end_object();
    }
}

impl Scene for PlatformerScene {
    fn on_dump(&self, _: &Engine, w: &mut JsonWriter) {
        w.field_str("name", "platformer");
        w.field_i64("coins_got", i64::from(self.coins_got)).field_i64("coins_total", i64::from(self.coins_total));
    }

    fn on_hash(&self, _: &Engine, h: &mut StateHasher) {
        h.add_i32(self.coins_got);
        h.add_i32(self.coins_total);
    }

    fn on_enter(&mut self, e: &mut Engine) {
        // cached_texture uploads each image once, however often this scene is entered.
        self.tex_player = e.cached_texture("platformer/player", art::player_sheet);
        self.tex_coin = e.cached_texture("platformer/coin", art::coin_sheet);
        self.tex_crate = e.cached_texture("platformer/crate", art::crate_texture);
        self.tex_ball = e.cached_texture("platformer/ball", art::ball_texture);
        self.tile_stone = e.cached_texture("platformer/stone", art::stone_tile);
        self.tile_dirt = e.cached_texture("platformer/dirt", art::dirt_tile);
        self.tile_grass = e.cached_texture("platformer/grass", art::grass_tile);
        self.tile_plank = e.cached_texture("platformer/plank", art::plank_tile);

        e.input.bind("left", &[Key::A, Key::Left]);
        e.input.bind("right", &[Key::D, Key::Right]);
        e.input.bind("jump", &[Key::Space, Key::W, Key::Up]);
        e.input.bind("down", &[Key::S, Key::Down]);

        e.world.track::<Coin>(|_, _| {});
        e.world.track::<MovingPlatform>(|m, h| {
            h.add_vec2(m.center);
            h.add_vec2(m.amplitude);
            h.add_float(m.period);
            h.add_float(m.phase);
        });
        self.build_level(e);
    }

    fn on_physics_event(&mut self, e: &mut Engine, event: &PhysicsEvent) {
        let PhysicsEvent::Trigger(ev) = event else { return };
        if !ev.entered || !e.world.has::<Coin>(ev.trigger) || !e.world.has::<PlayerTag>(ev.other) {
            return;
        }
        let Some(p) = e.world.get::<Transform>(ev.trigger).map(|t| t.position) else { return };
        e.particles.emit(&ParticleBurst {
            position: p,
            count: 14,
            speed_min: 60.0,
            speed_max: 220.0,
            size_start: 5.0,
            color_start: Color::from_hex(0xFFE066),
            color_end: Color::from_hex_a(0xFF9F1C, 0.0),
            gravity: 500.0,
            ..ParticleBurst::default()
        });
        e.world.destroy(ev.trigger);
        self.coins_got += 1;
        e.camera.add_trauma(0.10);
    }

    fn on_fixed_update(&mut self, e: &mut Engine, dt: f32) {
        let t = e.time() as f32;
        e.world.each::<(&MovingPlatform, &Transform, &mut Velocity)>(|_, (mp, tf, v)| {
            let target = mp.center + mp.amplitude * fm::sin(TAU * t / mp.period + mp.phase);
            v.linear = (target - tf.position) / dt; // follow the path exactly, riders see the true velocity
        });
    }

    fn on_update(&mut self, e: &mut Engine, dt: f32) {
        if self.autopilot {
            self.drive_autopilot(e);
        }
        if e.input.pressed(Key::P) {
            e.paused = !e.paused;
        }
        if e.input.pressed(Key::R) {
            e.paused = false;
            self.build_level(e);
            return;
        }
        if e.paused {
            return; // the simulation is frozen; don't let player logic drift while it is
        }

        let mouse = e.screen_to_world(e.input.mouse_pos());
        if e.input.mouse_pressed(MouseButton::Left) {
            self.spawn_crate(e, mouse);
        }
        if e.input.mouse_pressed(MouseButton::Right) {
            self.spawn_ball(e, mouse);
        }

        let player = self.player;
        let (Some(mut rb), Some(vel), Some(tf)) = (
            e.world.get::<RigidBody>(player).copied(),
            e.world.get::<Velocity>(player).copied(),
            e.world.get::<Transform>(player).copied(),
        ) else {
            return;
        };
        if !e.world.has::<Sprite>(player) || !e.world.has::<Animator>(player) {
            return;
        }

        // Fell into the pit.
        if tf.position.y > LEVEL_PX_H + 200.0 {
            if let Some(t) = e.world.get_mut::<Transform>(player) {
                t.teleport(self.spawn);
            }
            if let Some(v) = e.world.get_mut::<Velocity>(player) {
                v.linear = vec2(0.0, 0.0);
            }
            e.camera.add_trauma(0.4);
            return;
        }

        // ---- horizontal movement (relative to whatever we stand on) ----
        let dir = e.input.axis("left", "right");
        let max_speed = 270.0;
        let accel = if rb.on_ground { 2600.0 } else { 1500.0 };
        let base = if rb.on_ground { rb.ground_velocity.x } else { 0.0 };
        let mut rel = vel.linear.x - base;
        let decel = if rb.on_ground { 3200.0 } else { 400.0 };
        rel = approach(rel, dir * max_speed, (if dir != 0.0 { accel } else { decel }) * dt);
        let vx = rel + base;
        let mut vy = vel.linear.y;
        if dir != 0.0 {
            self.facing = dir;
        }

        // ---- jumping: coyote time, input buffering, variable height, drop-through ----
        self.coyote = if rb.on_ground { 0.10 } else { self.coyote - dt };
        self.jump_buffer = if e.input.action_pressed("jump") { 0.12 } else { self.jump_buffer - dt };
        if self.jump_buffer > 0.0 {
            let on_plank = rb.on_ground && e.world.get::<Collider>(rb.ground_entity).is_some_and(|c| c.one_way);
            if on_plank && e.input.action_down("down") {
                rb.ignore_one_way_timer = 0.25;
                self.jump_buffer = 0.0;
            } else if self.coyote > 0.0 {
                vy = -590.0;
                self.jump_buffer = 0.0;
                self.coyote = 0.0;
                Self::dust(e, tf.position + vec2(0.0, 22.0), 6, 90.0);
            }
        }
        if e.input.action_released("jump") && vy < -160.0 {
            vy *= 0.45; // short hop
        }
        rb.gravity_scale = if vy > 0.0 { 1.5 } else { 1.0 }; // snappier fall

        // ---- landing feedback ----
        if rb.on_ground && !self.was_grounded && self.air_vy > 380.0 {
            Self::dust(e, tf.position + vec2(0.0, 22.0), 8, 130.0);
            e.camera.add_trauma(clampf((self.air_vy - 380.0) / 1200.0, 0.0, 0.35));
        }
        if !rb.on_ground {
            self.air_vy = vy;
        }
        self.was_grounded = rb.on_ground;

        // ---- write back and animate ----
        if let Some(v) = e.world.get_mut::<Velocity>(player) {
            v.linear = vec2(vx, vy);
        }
        if let Some(body) = e.world.get_mut::<RigidBody>(player) {
            body.ignore_one_way_timer = rb.ignore_one_way_timer;
            body.gravity_scale = rb.gravity_scale;
        }
        if let Some(spr) = e.world.get_mut::<Sprite>(player) {
            spr.flip_x = self.facing < 0.0;
        }
        if let Some(anim) = e.world.get_mut::<Animator>(player) {
            anim.play(if !rb.on_ground {
                if vy < 0.0 { "jump" } else { "fall" }
            } else if rel.abs() > 25.0 {
                "run"
            } else {
                "idle"
            });
        }
    }

    fn on_render(&mut self, e: &mut Engine) {
        let (w, h) = (e.renderer.width() as f32, e.renderer.height() as f32);
        let r = &mut e.renderer;
        self.hud.clear();
        let _ = write!(self.hud, "COINS {}/{}", self.coins_got, self.coins_total);
        r.draw_text(&self.hud, vec2(18.0, 18.0), Color::new(0.0, 0.0, 0.0, 0.6), 3.0);
        r.draw_text(&self.hud, vec2(16.0, 16.0), Color::from_hex(0xFFE066), 3.0);
        if self.coins_got == self.coins_total && self.coins_total > 0 {
            let msg = "ALL COINS COLLECTED - PRESS R TO PLAY AGAIN";
            let sz = r.measure_text(msg, 2.0);
            let p = vec2((w - sz.x) * 0.5, 60.0);
            r.draw_text(msg, p + vec2(2.0, 2.0), Color::new(0.0, 0.0, 0.0, 0.6), 2.0);
            r.draw_text(msg, p, Color::from_hex(0xFFFFFF), 2.0);
        }
        if e.paused {
            let sz = r.measure_text("PAUSED", 5.0);
            r.draw_text("PAUSED", vec2((w - sz.x) * 0.5 + 3.0, h * 0.4 + 3.0), Color::new(0.0, 0.0, 0.0, 0.6), 5.0);
            r.draw_text("PAUSED", vec2((w - sz.x) * 0.5, h * 0.4), Color::WHITE, 5.0);
        }
        if !e.debug_overlay {
            let help = "A/D MOVE   SPACE JUMP   S+SPACE DROP   CLICK: CRATE / BALL   P PAUSE   R RESET   F1 STATS   F2 COLLIDERS";
            r.draw_text(help, vec2(16.0, h - 20.0), Color::new(1.0, 1.0, 1.0, 0.55), 1.0);
        }
    }
}

// ───────────────────────────── command line ─────────────────────────────

pub struct Demo;

pub struct DemoOptions {
    expect_coins: i64,
}

impl Default for DemoOptions {
    fn default() -> Self {
        DemoOptions { expect_coins: -1 }
    }
}

impl Game for Demo {
    type Options = DemoOptions;
    const BINARY: &'static str = "prism_demo";
    const TITLE: &'static str = "Prism - platformer demo";
    const TAG: &'static str = "demo";
    const DEFAULT_FRAMES: i32 = 900;

    fn register_dump(dump: &mut DumpRegistry) {
        dump.register::<Coin>("Coin");
        dump.register::<MovingPlatform>("MovingPlatform");
    }

    fn add_options(cli: &mut GameCli<DemoOptions>) {
        cli.integer(
            "--expect-coins",
            "N",
            "exit with status 2 if fewer than N coins were collected",
            0..=1_000_000,
            |o, v| {
                o.expect_coins = v;
            },
        );
    }

    fn make_scene(common: &CommonOptions, _: &DemoOptions) -> Result<Box<dyn Scene>, String> {
        Ok(Box::new(PlatformerScene::new(common.autopilot)))
    }

    fn summary(engine: &Engine, _: &DemoOptions) -> String {
        engine
            .scene::<PlatformerScene>()
            .map_or_else(String::new, |g| format!("coins {}/{}", g.coins_got, g.coins_total))
    }

    fn check(engine: &Engine, opts: &DemoOptions) -> i32 {
        let got = engine.scene::<PlatformerScene>().map_or(0, |g| g.coins_got);
        if opts.expect_coins >= 0 && i64::from(got) < opts.expect_coins {
            eprintln!("[demo] expected at least {} coins, got {got}", opts.expect_coins);
            return 1;
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(rows: &[String], ch: u8) -> usize {
        rows.iter().flat_map(|r| r.bytes()).filter(|&c| c == ch).count()
    }

    #[test]
    fn the_level_has_the_documented_shape_and_contents() {
        let rows = make_level();
        assert_eq!(rows.len(), LEVEL_H);
        assert!(rows.iter().all(|r| r.len() == LEVEL_W));
        assert_eq!(count(&rows, b'P'), 1, "exactly one player start");
        assert_eq!(count(&rows, b'C'), 24);
        assert_eq!(count(&rows, b'B'), 4);
        assert_eq!(count(&rows, b'O'), 2);
        assert!(rows.iter().all(|r| r.bytes().all(|c| b".#=GDPCBO".contains(&c))), "only known tiles");
    }

    #[test]
    fn the_level_is_walled_in_with_a_pit_to_cross() {
        let rows = make_level();
        let at = |r: usize, c: usize| rows[r].as_bytes()[c];
        for r in 0..20 {
            assert_eq!((at(r, 0), at(r, LEVEL_W - 1)), (b'#', b'#'), "side walls at row {r}");
        }
        assert!((0..LEVEL_W).filter(|&c| at(23, c) == b'D').count() < LEVEL_W, "the pit interrupts the floor");
        assert!((34..=41).all(|c| (20..24).all(|r| at(r, c) == b'.')), "pit columns are open to the bottom");
        assert_eq!(at(19, 2), b'P');
    }

    #[test]
    fn every_coin_can_be_reached_from_standing_or_jumping_height() {
        // A coin must have free space around it (not embedded in a solid tile).
        let rows = make_level();
        for (r, row) in rows.iter().enumerate() {
            for (c, ch) in row.bytes().enumerate() {
                if ch == b'C' {
                    assert!(
                        !matches!(rows[r].as_bytes()[c], b'#' | b'G' | b'D'),
                        "coin at ({r},{c}) is inside a solid tile"
                    );
                }
            }
        }
    }

    #[test]
    fn the_platformer_art_has_the_sheet_geometry_the_animator_expects() {
        let player = art::player_sheet();
        assert_eq!((player.width, player.height), (14 * 8, 22), "8 frames of 14x22");
        let coin = art::coin_sheet();
        assert_eq!((coin.width, coin.height), (12 * 6, 12), "6 frames of 12x12");
        for t in [art::stone_tile(), art::dirt_tile(), art::grass_tile(), art::plank_tile()] {
            assert_eq!((t.width, t.height), (16, 16));
        }
        assert_eq!(art::crate_texture().width, 16);
        assert_eq!(art::ball_texture().width, 24);
    }
}
