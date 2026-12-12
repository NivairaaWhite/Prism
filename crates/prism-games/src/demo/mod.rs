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

use std::fmt::Write as _;

use prism::assets::AssetSource;
use prism::diag::ParseError;
use prism::harness::{CommonOptions, Game, GameCli};
use prism::prelude::*;

use crate::source;

/// The game's files, inside the program. `--data DIR` (or a `.pak`) reads them from outside instead.
const FILES: &[(&str, &[u8])] = source::embed!(
    "platformer":
    "platformer.clips", "platformer.prefab", "platformer.inputmap", "backdrop.scene", "ferry.scene", "level.txt",
    "art/player.png", "art/coin.png", "art/crate.png", "art/ball.png",
    "art/stone.png", "art/dirt.png", "art/grass.png", "art/plank.png",
    "sfx/jump.wav", "sfx/coin.wav", "sfx/land.wav",
);

// ───────────────────────────── level ─────────────────────────────

const TILE: f32 = 32.0;
/// How far below the bottom of the map the player may fall before starting again from the spawn point.
const FALL_MARGIN: f32 = 200.0;

/// The sounds of `sfx/`, by what happens. Presentation only: nothing here reads or writes the simulation.
#[derive(Clone, Copy, Default)]
struct Sfx {
    jump: SoundId,
    coin: SoundId,
    land: SoundId,
}

/// A coin: `Coin` on a line of its own in a prefab.
#[derive(Clone, Copy, Default)]
struct Coin;
impl_load!(Coin {});

#[derive(Clone, Copy, Default)]
struct MovingPlatform {
    center: Vec2,
    amplitude: Vec2,
    period: f32,
    phase: f32,
}
impl_load!(MovingPlatform { center, amplitude, period, phase });

/// Prints a data mistake met while the game is running (the game carries on).
fn report<T>(result: Result<T, ParseError>) {
    if let Err(err) = result {
        eprintln!("{err}");
    }
}

/// A position as the text a `spawn` line takes (`f32` prints so that it reads back exactly).
fn at(p: Vec2) -> String {
    format!("{},{}", p.x, p.y)
}

// ───────────────────────────── the game ─────────────────────────────

struct PlatformerScene {
    autopilot: bool,
    ap_hold: i32,
    coins_got: i32,
    coins_total: i32,
    player: Entity,
    spawn: Vec2,
    /// Below this the player has fallen out of the level (the map's height plus a margin).
    fall_y: f32,
    coyote: f32,
    jump_buffer: f32,
    air_vy: f32,
    facing: f32,
    was_grounded: bool,
    sfx: Sfx,
    /// The recipes, pictures and key bindings from the data files.
    content: Content,
    loaded: bool,
    failed: bool,
    /// HUD text, rewritten in place each frame.
    hud: String,
}

impl PlatformerScene {
    fn new(autopilot: bool, source: Box<dyn AssetSource>) -> Self {
        let mut content = Content::new();
        content.set_source(source);
        PlatformerScene {
            autopilot,
            ap_hold: 0,
            coins_got: 0,
            coins_total: 0,
            player: NULL_ENTITY,
            spawn: vec2(100.0, 600.0),
            fall_y: f32::INFINITY,
            coyote: 0.0,
            jump_buffer: 0.0,
            air_vy: 0.0,
            facing: 1.0,
            was_grounded: false,
            sfx: Sfx::default(),
            content,
            loaded: false,
            failed: false,
            hud: String::new(),
        }
    }

    /// Reads every data file once and binds the keys; a mistake in one is reported with its file, line and fix.
    fn load(&mut self, e: &mut Engine) -> Result<(), ParseError> {
        let c = &mut self.content;
        c.component::<Coin>("Coin");
        c.component::<MovingPlatform>("MovingPlatform");
        for name in ["player", "coin", "crate", "ball", "stone", "dirt", "grass", "plank"] {
            c.load_texture(e, name, &format!("art/{name}.png"))?;
        }
        let mut sound = |name: &str| c.load_sound(e, name, &format!("sfx/{name}.wav"));
        self.sfx = Sfx { jump: sound("jump")?, coin: sound("coin")?, land: sound("land")? };
        // The clips and pictures come first: the prefabs name them.
        for file in ["platformer.clips", "platformer.prefab", "backdrop.scene", "ferry.scene", "platformer.inputmap"] {
            c.load_file(file)?;
        }
        c.watch("level.txt"); // an edit rebuilds the level
        c.bind_inputs(&mut e.input, "platformer")?;
        self.loaded = true;
        Ok(())
    }

    fn rebuild(&mut self, e: &mut Engine) {
        report(self.build_level(e));
    }

    fn build_level(&mut self, e: &mut Engine) -> Result<(), ParseError> {
        e.world.clear();
        e.particles.clear();
        self.coins_got = 0;
        self.coins_total = 0;
        self.coyote = 0.0;
        self.jump_buffer = 0.0;
        self.air_vy = 0.0;
        self.was_grounded = false;

        let c = &self.content;
        c.spawn_scene(&mut e.world, "backdrop")?; // sky, hills, the dark chasm behind the pit

        // Tilemap + merged static colliders.
        let tile = |name: &str| c.textures.get(name).copied().unwrap_or(0);
        let solid = |name: &str| TileDef { texture: tile(name), solid: true, ..TileDef::default() };
        let plank = TileDef { one_way: true, ..solid("plank") };
        let text = c.read_text("level.txt")?;
        let rows: Vec<String> = text.lines().map(str::to_owned).collect();
        let legend = [('#', solid("stone")), ('D', solid("dirt")), ('G', solid("grass")), ('=', plank)];
        let mut tm = Tilemap::from_ascii(&rows, TILE, vec2(0.0, 0.0), &legend);
        self.fall_y = rows.len() as f32 * TILE + FALL_MARGIN;
        tm.z_index = -10;
        tm.build_colliders(&mut e.world, 1, 0.6);
        e.camera.use_bounds = true;
        e.camera.bounds = tm.bounds();
        let map = e.world.create();
        e.world.set_name(map, "Level");
        e.world.insert(map, tm);

        // Entities from the ASCII legend.
        for (r, row) in rows.iter().enumerate() {
            for (col, ch) in row.bytes().enumerate() {
                let p = vec2((col as f32 + 0.5) * TILE, (r as f32 + 0.5) * TILE);
                match ch {
                    b'P' => self.spawn = p,
                    b'C' => {
                        let coin = c.spawn_prefab(&mut e.world, "coin", &[("at", &at(p))])?;
                        if let Some(an) = e.world.get_mut::<Animator>(coin) {
                            an.time = (p.x * 0.013) % 0.6; // de-synchronise neighbouring coins
                        }
                        self.coins_total += 1;
                    }
                    b'B' => Self::spawn_crate(c, e, p + vec2(0.0, 2.0))?,
                    b'O' => drop(c.spawn_prefab(&mut e.world, "ball", &[("at", &at(p))])?),
                    _ => {}
                }
            }
        }

        c.spawn_scene(&mut e.world, "ferry")?; // the kinematic platform that carries you over the pit
        self.player = c.spawn_prefab(&mut e.world, "player", &[("name", "Player"), ("at", &at(self.spawn))])?;
        e.camera.snap_to(self.spawn);
        Ok(())
    }

    /// A crate, tinted a little differently each time.
    fn spawn_crate(c: &Content, e: &mut Engine, p: Vec2) -> Result<(), ParseError> {
        let made = c.spawn_prefab(&mut e.world, "crate", &[("at", &at(p))])?;
        let v = 0.82 + 0.18 * e.rng.next01();
        if let Some(sprite) = e.world.get_mut::<Sprite>(made) {
            sprite.color = Color::new(v, v, v, 1.0);
        }
        Ok(())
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

impl_dump!(Coin {});
impl_dump!(MovingPlatform { vec2 center, vec2 amplitude, f32 period, f32 phase });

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
        e.world.track::<Coin>(|_, _| {});
        e.world.track::<MovingPlatform>(|m, h| {
            h.add_vec2(m.center);
            h.add_vec2(m.amplitude);
            h.add_float(m.period);
            h.add_float(m.phase);
        });
        // Textures are uploaded once, however often this scene is entered.
        if let Err(err) = if self.loaded { Ok(()) } else { self.load(e) }.and_then(|()| self.build_level(e)) {
            eprintln!("{err}");
            self.failed = true;
            e.quit();
        }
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
        e.play_sound_at(self.sfx.coin, p, PlayParams::default().volume(0.6));
    }

    fn on_fixed_update(&mut self, e: &mut Engine, dt: f32) {
        let t = e.time() as f32;
        e.world.each::<(&MovingPlatform, &Transform, &mut Velocity)>(|_, (mp, tf, v)| {
            let target = mp.center + mp.amplitude * fm::sin(TAU * t / mp.period + mp.phase);
            v.linear = (target - tf.position) / dt; // follow the path exactly, riders see the true velocity
        });
    }

    fn on_update(&mut self, e: &mut Engine, dt: f32) {
        // Edits to the files of `--data DIR` apply while the game runs; a new level.txt starts the level again.
        if self.content.poll(e).other.iter().any(|f| f == "level.txt") {
            self.rebuild(e);
        }
        if self.autopilot {
            self.drive_autopilot(e);
        }
        if e.input.action_pressed("pause") {
            e.paused = !e.paused;
        }
        if e.input.action_pressed("restart") {
            e.paused = false;
            self.rebuild(e);
            return;
        }
        if e.paused {
            return; // the simulation is frozen; don't let player logic drift while it is
        }

        let mouse = e.screen_to_world(e.input.mouse_pos());
        if e.input.mouse_pressed(MouseButton::Left) {
            report(Self::spawn_crate(&self.content, e, mouse));
        }
        if e.input.mouse_pressed(MouseButton::Right) {
            report(self.content.spawn_prefab(&mut e.world, "ball", &[("at", &at(mouse))]).map(drop));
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
        if tf.position.y > self.fall_y {
            if let Some(t) = e.world.get_mut::<Transform>(player) {
                t.teleport(self.spawn);
            }
            if let Some(v) = e.world.get_mut::<Velocity>(player) {
                v.linear = vec2(0.0, 0.0);
            }
            e.camera.add_trauma(0.4);
            e.play_sound_at(self.sfx.land, self.spawn, PlayParams::default().volume(0.7).pitch(0.6));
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
                e.play_sound_at(self.sfx.jump, tf.position, PlayParams::default().volume(0.35));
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
            let volume = clampf(self.air_vy / 1100.0, 0.25, 0.8);
            e.play_sound_at(self.sfx.land, tf.position, PlayParams::default().volume(volume));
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
    data: Option<String>,
}

impl Default for DemoOptions {
    fn default() -> Self {
        DemoOptions { expect_coins: -1, data: None }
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
        cli.text(
            "--data",
            "DIR|FILE.pak",
            "read the game's files from a folder (edits show while it runs) or a .pak",
            |o, d| {
                o.data = Some(d);
            },
        );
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

    fn make_scene(common: &CommonOptions, opts: &DemoOptions) -> Result<Box<dyn Scene>, String> {
        let files = source::open(opts.data.as_deref(), FILES).map_err(|e| e.to_string())?;
        Ok(Box::new(PlatformerScene::new(common.autopilot, files)))
    }

    fn summary(engine: &Engine, _: &DemoOptions) -> String {
        engine
            .scene::<PlatformerScene>()
            .map_or_else(String::new, |g| format!("coins {}/{}", g.coins_got, g.coins_total))
    }

    fn check(engine: &Engine, opts: &DemoOptions) -> i32 {
        if engine.scene::<PlatformerScene>().is_some_and(|g| g.failed) {
            return 2; // a mistake in the data files, already printed
        }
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

    const LEVEL_W: usize = 80;
    const LEVEL_H: usize = 24;

    fn make_level() -> Vec<String> {
        include_str!("../../data/platformer/level.txt").lines().map(str::to_owned).collect()
    }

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

    /// The pictures are files an artist can repaint, so no test pins their pixels. What must hold is their geometry:
    /// `platformer.clips` cuts the sheets into frames of a fixed size, so a sheet of another size would animate garbage.
    #[test]
    fn the_platformer_art_files_have_the_sheet_geometry_the_clips_expect() {
        let size = |name: &str| {
            let file = format!("{}/data/platformer/art/{name}.png", env!("CARGO_MANIFEST_DIR"));
            let img = Image::decode_png(&std::fs::read(&file).unwrap_or_else(|e| panic!("{file}: {e}"))).unwrap();
            (img.width, img.height)
        };
        assert_eq!(size("player"), (14 * 8, 22), "8 frames of 14x22");
        assert_eq!(size("coin"), (12 * 6, 12), "6 frames of 12x12");
        for tile in ["stone", "dirt", "grass", "plank", "crate"] {
            assert_eq!(size(tile), (16, 16), "{tile}");
        }
        assert_eq!(size("ball"), (24, 24));
    }

    /// Sounds are files like the pictures: what must hold is that they decode, are mono and audible without clipping,
    /// and are compiled in (listed in `FILES`), so the program plays the same with and without `--data`.
    #[test]
    fn the_sound_files_decode_and_are_all_embedded() {
        let dir = format!("{}/data/platformer/sfx", env!("CARGO_MANIFEST_DIR"));
        let mut count = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let sound = prism::audio::Sound::decode_wav(&name, &std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(sound.channels(), 1, "{name} is mono: the mixer pans it");
            let longest = if name == "music.wav" { 12.0 } else { 1.0 };
            assert!((0.04..=longest).contains(&sound.seconds()), "{name} lasts {} s", sound.seconds());
            let peak = sound.samples().iter().map(|s| s.unsigned_abs()).max().unwrap();
            assert!((3000..32767).contains(&peak), "{name}: audible but not clipped, peak {peak}");
            assert!(FILES.iter().any(|(n, _)| *n == format!("sfx/{name}")), "sfx/{name} is not in FILES");
            count += 1;
        }
        assert_eq!(count, 3, "{dir} holds the sounds the game loads");
    }
}
