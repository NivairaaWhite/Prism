//! Prism Arena: a top-down survival shooter. The platformer demo's counterpart: no gravity, circle
//! bodies, collision layers, projectiles, line-of-sight AI, scene switching, pause and slow-motion.
//!
//! ```text
//! Windowed:     prism_arena
//! Headless:     prism_arena --headless --autopilot --frames 3600 --shot 1800 out.png
//! Custom arena: prism_arena --map my_arena.txt        ('#' wall, '.' floor, 'P' start, 'S' spawn)
//! Own files:    prism_arena --data crates/prism-games/data/arena      (edit the pictures while it runs)
//! Self-check:   prism_arena --headless --autopilot --verify-determinism
//! ```
//!
//! Controls: WASD/arrows = move | mouse = aim | hold left click = fire | Space/Shift = dash
//! (brief invulnerability) | P = pause | Enter/click = start & retry | T = title (game over
//! screen) | F1/F2 = debug | Esc = quit
//! Gamepad: left stick = move | right stick = aim | triggers/bumpers/X = fire | B or LB = dash | Start = pause
//! Touch: left half = floating stick | hold a finger on the right half = aim there and fire | DASH and pause buttons
//!
//! Structure: `data.rs` (the balance file's loader, wave planner, map validation: plain data), this file (scenes:
//! Title -> Play -> GameOver -> Play ...), and the files in `crates/prism-games/data/arena/`: the pictures (`art/*.png`),
//! sheet layouts and clips (`arena.clips`), keys (`arena.inputmap`), the numbers (`arena.balance`) and the default map (`default.map`). They are inside
//! the program; `--data DIR` (or `FILE.pak`) reads them from outside instead, and edits to a folder show while it runs.

mod data;
mod touch;

use std::cell::RefCell;
use std::cmp::Ordering;
use std::fmt::Write as _;
use std::rc::Rc;

use prism::diag::ParseError;
use prism::harness::{CommonOptions, Game, GameCli};
use prism::prelude::*;

use crate::source;
use data::{
    ArenaMap, Behavior, EnemyDef, FlowField, MAX_ENEMY_KINDS, PICKUP_KINDS, PickupKind, Rules, TILE, Tuning, layer,
    load_map, parse_map, parse_map_in, plan_wave_into, player_frame_for,
};
use touch::TouchPad;

/// The game's files, inside the program. `--data DIR` (or a `.pak`) reads them from outside instead.
const FILES: &[(&str, &[u8])] = source::embed!(
    "arena":
    "arena.clips", "arena.inputmap", "arena.balance", "default.map",
    "art/player.png", "art/wall.png", "art/floor0.png", "art/floor1.png", "art/floor2.png", "art/floor3.png",
    "art/enemy0.png", "art/enemy1.png", "art/enemy2.png", "art/enemy3.png", "art/enemy4.png",
    "art/pickup0.png", "art/pickup1.png", "art/pickup2.png", "art/pickup3.png",
    "art/bullet_player.png", "art/bullet_enemy.png", "art/marker.png",
    "sfx/shoot.wav", "sfx/hit.wav", "sfx/kill.wav", "sfx/pickup.wav", "sfx/dash.wav", "sfx/hurt.wav", "sfx/death.wav",
    "sfx/wave.wav", "sfx/music.wav",
);

/// How many `art/floorN.png` pictures the floor is paved with.
const FLOOR_VARIANTS: usize = 4;

// ───────────────────────────── components ─────────────────────────────

#[derive(Clone, Copy)]
struct Enemy {
    kind: usize,
    hp: f32,
    /// State timer (Charge) / shot cooldown (Kite).
    timer: f32,
    /// Charge: 0 approach, 1 wind-up, 2 dash, 3 recover.
    state: i32,
    dash_dir: Vec2,
    /// Seconds of white hit-flash left.
    flash: f32,
    /// Kite: which way it circles.
    strafe: f32,
}

#[derive(Clone, Copy)]
struct Bullet {
    friendly: bool,
    damage: f32,
    /// Extra enemies it may pass through.
    pierce: i32,
    /// Never hits the same enemy twice in a row.
    last_hit: Entity,
}

#[derive(Clone, Copy)]
struct Pickup {
    kind: PickupKind,
}

#[derive(Clone, Copy)]
struct SpawnWarning {
    kind: usize,
    time: f32,
}

// ───────────────────────────── shared state ─────────────────────────────

#[derive(Clone, Copy, Default)]
struct Art {
    floor: [TextureId; FLOOR_VARIANTS],
    wall: TextureId,
    player: TextureId,
    enemy: [TextureId; MAX_ENEMY_KINDS],
    bullet_player: TextureId,
    bullet_enemy: TextureId,
    pickup: [TextureId; PICKUP_KINDS.len()],
    marker: TextureId,
}

impl Art {
    /// Reads every picture of `art/` and registers it as a texture (once per run).
    fn load(&mut self, e: &mut Engine, c: &mut Content, enemy_kinds: usize) -> Result<(), ParseError> {
        let mut texture = |name: &str| c.load_texture(e, name, &format!("art/{name}.png"));
        for (i, slot) in self.floor.iter_mut().enumerate() {
            *slot = texture(&format!("floor{i}"))?;
        }
        self.wall = texture("wall")?;
        self.player = texture("player")?;
        for (t, slot) in self.enemy.iter_mut().take(enemy_kinds).enumerate() {
            *slot = texture(&format!("enemy{t}"))?;
        }
        self.bullet_player = texture("bullet_player")?;
        self.bullet_enemy = texture("bullet_enemy")?;
        for (k, slot) in self.pickup.iter_mut().enumerate() {
            *slot = texture(&format!("pickup{k}"))?;
        }
        self.marker = texture("marker")?;
        Ok(())
    }
}

/// The sounds of `sfx/`, by what happens. Presentation only: playing one never touches the simulation.
#[derive(Clone, Copy, Default)]
struct Sfx {
    shoot: SoundId,
    hit: SoundId,
    kill: SoundId,
    pickup: SoundId,
    dash: SoundId,
    hurt: SoundId,
    death: SoundId,
    wave: SoundId,
    music: SoundId,
}

impl Sfx {
    /// Reads every sound of `sfx/` into `engine.audio` (once per run).
    fn load(&mut self, e: &mut Engine, c: &mut Content) -> Result<(), ParseError> {
        let mut sound = |name: &str| c.load_sound(e, name, &format!("sfx/{name}.wav"));
        *self = Sfx {
            shoot: sound("shoot")?,
            hit: sound("hit")?,
            kill: sound("kill")?,
            pickup: sound("pickup")?,
            dash: sound("dash")?,
            hurt: sound("hurt")?,
            death: sound("death")?,
            wave: sound("wave")?,
            music: sound("music")?,
        };
        Ok(())
    }
}

/// Lives for the whole app run and is shared by all three scenes.
struct Session {
    map: ArenaMap,
    /// The numbers of `arena.balance`. A run keeps the ones it started with.
    rules: Rc<Rules>,
    difficulty: f32,
    seed: u64,
    autopilot: bool,
    art: Art,
    sfx: Sfx,
    /// The game's data files: pictures, sheets and clips, keys.
    content: Content,
    /// Sheet layouts and clips from `arena.clips`; every spawned enemy / pickup starts from a copy (cheap: the clips
    /// are shared).
    player_sheet: Animator,
    enemy_anim: Animator,
    pickup_anim: Animator,
    /// The files are read when the first scene starts.
    ready: bool,
    /// A data file had a mistake (printed); the run stops.
    failed: bool,

    /// Runs started so far.
    runs: i32,
    /// Best over every run (live: includes the run in progress).
    peak_score: i32,
    peak_wave: i32,
    last_score: i32,
    last_wave: i32,
    last_kills: i32,
    total_kills: i32,
}

impl Session {
    /// Called as every scene starts: the first call reads the data files. A mistake in one is printed with its place
    /// and ends the run (exit status 2).
    fn prepare(&mut self, e: &mut Engine) {
        if self.ready {
            return;
        }
        self.ready = true;
        if let Err(err) = self.load(e) {
            eprintln!("{err}");
            self.failed = true;
            e.quit();
        }
    }

    fn load(&mut self, e: &mut Engine) -> Result<(), ParseError> {
        self.content.load_file("arena.clips")?;
        self.content.load_file("arena.inputmap")?;
        self.content.bind_inputs(&mut e.input, "arena")?;
        self.art.load(e, &mut self.content, self.rules.enemies.len())?;
        self.sfx.load(e, &mut self.content)?;
        self.read_sheets()
    }

    fn read_sheets(&mut self) -> Result<(), ParseError> {
        let sheet = |name: &str| {
            self.content.animator(name).map(|d| d.to_animator()).ok_or_else(|| {
                ParseError::whole(
                    "arena.clips",
                    format!("has no animator '{name}'"),
                    "the arena needs player, enemy and pickup",
                )
            })
        };
        (self.player_sheet, self.enemy_anim, self.pickup_anim) = (sheet("player")?, sheet("enemy")?, sheet("pickup")?);
        Ok(())
    }

    /// Once per frame: picks up edits to the files (when running from a folder). Pictures change on the spot.
    fn poll(&mut self, e: &mut Engine) {
        let reload = self.content.poll(e);
        if reload.reloaded.iter().any(|f| f == "arena.clips")
            && let Err(err) = self.read_sheets()
        {
            eprintln!("{err}");
        }
        if reload.other.iter().any(|f| f == "arena.balance") {
            match self.read_rules() {
                Ok(rules) if rules.enemies.len() == self.rules.enemies.len() => {
                    self.rules = Rc::new(rules);
                    eprintln!("[arena] new numbers from arena.balance: they apply from the next run");
                }
                Ok(_) => eprintln!("[arena] arena.balance has another number of enemies: restart the game to use it"),
                Err(err) => eprintln!("{err}"),
            }
        }
    }

    fn read_rules(&self) -> Result<Rules, ParseError> {
        Rules::parse("arena.balance", &self.content.read_text("arena.balance")?)
    }
}

type SessionPtr = Rc<RefCell<Session>>;

// ───────────────────────────── helpers ─────────────────────────────

fn ui_scale(r: &dyn Renderer) -> f32 {
    maxf(1.0, (r.height() as f32 / 360.0).floor())
}

fn text_shadow(r: &mut dyn Renderer, s: &str, p: Vec2, c: Color, scale: f32) {
    r.draw_text(s, p + vec2(scale, scale), Color::new(0.0, 0.0, 0.0, 0.65 * c.a), scale);
    r.draw_text(s, p, c, scale);
}

fn text_center(r: &mut dyn Renderer, s: &str, y: f32, c: Color, scale: f32) {
    let sz = r.measure_text(s, scale);
    let x = (r.width() as f32 - sz.x) * 0.5;
    text_shadow(r, s, vec2(x, y), c, scale);
}

/// Rewrites `buf` with `args` and returns it: HUD text costs no allocation once the buffer has grown.
fn fmt_buf<'a>(buf: &'a mut String, args: std::fmt::Arguments<'_>) -> &'a str {
    buf.clear();
    let _ = buf.write_fmt(args);
    buf
}

fn hex(rgb: u32) -> Color {
    Color::from_hex(rgb)
}

fn hex_a(rgb: u32, a: f32) -> Color {
    Color::from_hex_a(rgb, a)
}

/// A particle burst: how many, what colour, how fast/big/long-lived.
#[derive(Clone, Copy)]
struct Puff {
    count: u32,
    color: u32,
    speed: f32,
    size: f32,
    life: f32,
    circle: bool,
}

impl Puff {
    fn new(count: u32, color: u32, speed: f32, size: f32, life: f32) -> Puff {
        Puff { count, color, speed, size, life, circle: true }
    }

    /// Square sparks instead of round puffs.
    fn square(self) -> Puff {
        Puff { circle: false, ..self }
    }
}

fn burst(e: &mut Engine, pos: Vec2, p: Puff) {
    e.particles.emit(&ParticleBurst {
        position: pos,
        count: p.count,
        speed_min: p.speed * 0.25,
        speed_max: p.speed,
        life_min: p.life * 0.5,
        life_max: p.life,
        size_start: p.size,
        size_end: 0.0,
        color_start: hex(p.color),
        color_end: hex_a(p.color, 0.0),
        gravity: 0.0, // top-down: nothing falls
        drag: 3.0,
        circle: p.circle,
        ..ParticleBurst::default()
    });
}

/// Floor + wall tilemaps and the camera limits for the loaded map. `solid` adds the wall colliders.
fn build_arena(e: &mut Engine, s: &Session, solid: bool) -> Rect {
    let m = &s.map;

    let mut ground = Tilemap::new(m.cols, m.nrows, TILE, Vec2::ZERO);
    let mut ids = [0u16; FLOOR_VARIANTS];
    for (i, id) in ids.iter_mut().enumerate() {
        *id = ground.define(TileDef { texture: s.art.floor[i], ..TileDef::default() });
    }
    for y in 0..m.nrows {
        for x in 0..m.cols {
            ground.set(x, y, ids[(x * 7 + y * 13 + (x * y) % 5) as usize % FLOOR_VARIANTS]);
        }
    }
    ground.z_index = -20;
    let floor = e.world.create();
    e.world.set_name(floor, "Floor");
    e.world.insert(floor, ground);

    let wall = TileDef { texture: s.art.wall, solid: true, ..TileDef::default() };
    let mut walls = Tilemap::from_ascii(&m.rows, TILE, Vec2::ZERO, &[('#', wall)]);
    walls.z_index = -10;
    if solid {
        walls.build_colliders(&mut e.world, layer::WALL, 0.0); // frictionless: sliding along walls feels right top-down
    }
    let bounds = walls.bounds();
    let we = e.world.create();
    e.world.set_name(we, "Walls");
    e.world.insert(we, walls);

    let cam = &mut e.camera;
    cam.zoom = clampf(e.renderer.height() as f32 / 720.0, 0.5, 2.0); // same field of view at any resolution
    cam.use_bounds = true;
    cam.bounds = bounds;
    cam.snap_to(bounds.center());
    bounds
}

// ───────────────────────────── title ─────────────────────────────

struct TitleScene {
    s: SessionPtr,
    t: f32,
    leaving: bool,
    txt: String,
}

impl TitleScene {
    fn new(s: SessionPtr) -> Self {
        TitleScene { s, t: 0.0, leaving: false, txt: String::new() }
    }
}

impl Scene for TitleScene {
    fn on_enter(&mut self, e: &mut Engine) {
        e.input.set_touch_mouse(true); // a tap is a click on the menus
        let mut s = self.s.borrow_mut();
        s.prepare(e);
        build_arena(e, &s, false);
    }

    fn on_update(&mut self, e: &mut Engine, dt: f32) {
        self.s.borrow_mut().poll(e);
        self.t += dt;
        // Slow pan across the arena as a living backdrop.
        let c = e.camera.bounds.center();
        e.camera.position = c + vec2(fm::cos(self.t * 0.21) * 330.0, fm::sin(self.t * 0.33) * 160.0);

        let autopilot = self.s.borrow().autopilot;
        let go = e.input.action_pressed("confirm")
            || e.input.mouse_pressed(MouseButton::Left)
            || (autopilot && self.t > 0.6);
        if go && !self.leaving {
            self.leaving = true;
            e.set_scene(Box::new(PlayScene::new(self.s.clone())));
        }
    }

    fn on_render(&mut self, e: &mut Engine) {
        let r = &mut *e.renderer;
        let (ui, w, h) = (ui_scale(r), r.width() as f32, r.height() as f32);
        r.fill_rect(Rect::new(vec2(0.0, 0.0), vec2(w, h)), Color::new(0.03, 0.04, 0.09, 0.62));
        let bob = fm::sin(self.t * 2.0) * 4.0 * ui;
        text_center(r, "PRISM ARENA", h * 0.20 + bob, hex(0x4DD2FF), 8.0 * ui);
        text_center(r, "SURVIVE THE WAVES", h * 0.20 + 72.0 * ui, hex(0xE8F0FF), 2.0 * ui);
        if self.t % 1.2 < 0.8 {
            text_center(r, "PRESS ENTER, CLICK OR TAP TO START", h * 0.58, hex(0xFFE14D), 2.0 * ui);
        }
        text_center(
            r,
            "WASD MOVE   MOUSE AIM   CLICK FIRE   SPACE DASH   P PAUSE",
            h * 0.70,
            Color::new(1.0, 1.0, 1.0, 0.75),
            ui,
        );
        text_center(
            r,
            "TOUCH  LEFT HALF MOVES   RIGHT HALF AIMS AND FIRES",
            h * 0.70 + 14.0 * ui,
            Color::new(1.0, 1.0, 1.0, 0.75),
            ui,
        );
        let s = self.s.borrow();
        if s.peak_score > 0 {
            text_center(
                r,
                fmt_buf(&mut self.txt, format_args!("BEST {}  (WAVE {})", s.peak_score, s.peak_wave)),
                h * 0.80,
                hex(0xA9B8FF),
                2.0 * ui,
            );
        }
    }
}

// ───────────────────────────── play ─────────────────────────────

struct BulletSpec {
    pos: Vec2,
    dir: Vec2,
    speed: f32,
    damage: f32,
    friendly: bool,
    life: f32,
    pierce: i32,
}

struct PlayScene {
    s: SessionPtr,
    tune: Tuning,
    /// The numbers this run plays by (`arena.balance`, as they were when it started).
    rules: Rc<Rules>,
    rng: Rng,
    flow: FlowField,
    player: Entity,
    aim: Vec2,
    /// Aiming with the right stick rather than the mouse. Input state, not simulation state: it is rebuilt from
    /// the same events on every replay, so it is not hashed.
    pad_aim: bool,
    last_mouse: Vec2,
    /// The mouse has moved or clicked in this run: it is the aim, and its crosshair is drawn, even on a touch device.
    mouse_moved: bool,
    /// Touch controls: input state like `pad_aim`, rebuilt from the same events on every replay, so not hashed.
    touch: TouchPad,
    dash_dir: Vec2,

    hp: f32,
    invuln: f32,
    fire_cd: f32,
    dash_cd: f32,
    dash_time: f32,
    dash_buffer: f32,
    rapid_t: f32,
    spread_t: f32,
    hitstop: f32,
    score: i32,
    kills: i32,
    chain: i32,
    combo: i32,
    combo_timer: f32,
    dead: bool,
    leaving: bool,
    death_t: f32,

    wave: i32,
    queue: Vec<usize>,
    qpos: usize,
    spawn_t: f32,
    intermission_t: f32,
    banner_t: f32,
    in_intermission: bool,

    toast: String,
    toast_t: f32,

    // Scratch buffers reused every step so a steady-state frame does not allocate.
    ids: Vec<Entity>,
    ids2: Vec<Entity>,
    shots: Vec<BulletSpec>,
    foes: Vec<Foe>,
    txt: String,
}

struct Foe {
    id: Entity,
    pos: Vec2,
    vel: Vec2,
    def: EnemyDef,
    d: f32,
}

impl PlayScene {
    fn new(s: SessionPtr) -> Self {
        let rules = s.borrow().rules.clone();
        let tune = rules.tuning;
        PlayScene {
            s,
            tune,
            rules,
            rng: Rng::default(),
            flow: FlowField::default(),
            player: NULL_ENTITY,
            aim: vec2(1.0, 0.0),
            pad_aim: false,
            last_mouse: Vec2::ZERO,
            mouse_moved: false,
            touch: TouchPad::new(),
            dash_dir: vec2(1.0, 0.0),
            hp: 100.0,
            invuln: 0.0,
            fire_cd: 0.0,
            dash_cd: 0.0,
            dash_time: 0.0,
            dash_buffer: 0.0,
            rapid_t: 0.0,
            spread_t: 0.0,
            hitstop: 0.0,
            score: 0,
            kills: 0,
            chain: 0,
            combo: 1,
            combo_timer: 0.0,
            dead: false,
            leaving: false,
            death_t: 0.0,
            wave: 0,
            queue: Vec::new(),
            qpos: 0,
            spawn_t: 0.0,
            intermission_t: 0.0,
            banner_t: 0.0,
            in_intermission: false,
            toast: String::new(),
            toast_t: 0.0,
            ids: Vec::new(),
            ids2: Vec::new(),
            shots: Vec::new(),
            foes: Vec::new(),
            txt: String::new(),
        }
    }

    // ───────── player ─────────

    fn update_player(&mut self, e: &mut Engine, dt: f32) {
        let player = self.player;
        let (Some(pos), Some(vel)) =
            (e.world.get::<Transform>(player).map(|t| t.position), e.world.get::<Velocity>(player).map(|v| v.linear))
        else {
            return;
        };
        let t = self.tune;

        // Keys give a unit vector (exactly what `normalized()` always gave); a stick gives its own length up to 1.
        // A finger on the touch stick wins over both.
        let touch_move = self.touch.stick.value();
        let want =
            if touch_move.length_sq() > 0.0 { touch_move } else { e.input.move_vector("left", "right", "up", "down") };

        // Dash: a short burst in the move direction (or the aim direction when standing still).
        if self.dash_buffer > 0.0 && self.dash_cd <= 0.0 && self.dash_time <= 0.0 {
            // A dash always goes full speed: a barely tilted stick still dashes that way.
            let heading = if want.length_sq() >= 0.998 { want } else { want.normalized() };
            self.dash_dir = if want.length_sq() > 0.0 { heading } else { self.aim };
            self.dash_time = t.dash_time;
            self.dash_cd = t.dash_cooldown;
            self.invuln = maxf(self.invuln, t.dash_invuln);
            self.dash_buffer = 0.0;
            burst(e, pos, Puff::new(10, 0x4DD2FF, 160.0, 6.0, 0.3));
            self.cue(e, self.s.borrow().sfx.dash, pos, 0.5);
        }
        let linear = if self.dash_time > 0.0 {
            self.dash_dir * t.dash_speed
        } else {
            let target = want * t.player_speed;
            let d = target - vel;
            let step = t.player_accel * dt;
            let len = d.length();
            if len <= step { target } else { vel + d * (step / len) }
        };
        if let Some(v) = e.world.get_mut::<Velocity>(player) {
            v.linear = linear;
        }

        // Fire (hold the button).
        let firing = e.input.mouse_down(MouseButton::Left) || e.input.action_down("fire") || self.touch.aim.held();
        if firing && self.fire_cd <= 0.0 {
            self.fire(e, pos);
            self.fire_cd = t.fire_interval / if self.rapid_t > 0.0 { 2.0 } else { 1.0 };
        }
    }

    fn fire(&mut self, e: &mut Engine, from: Vec2) {
        let t = self.tune;
        let n = if self.spread_t > 0.0 { 5 } else { 1 };
        let base = fm::atan2(self.aim.y, self.aim.x);
        for i in 0..n {
            let off = (i as f32 - (n - 1) as f32 * 0.5) * 0.13 + self.rng.range(-0.02, 0.02);
            let dir = Vec2::from_angle(base + off);
            self.spawn_bullet(
                e,
                &BulletSpec {
                    pos: from + dir * (t.player_radius + 5.0),
                    dir,
                    speed: t.bullet_speed,
                    damage: t.bullet_damage,
                    friendly: true,
                    life: t.bullet_life,
                    pierce: 0,
                },
            );
        }
        burst(e, from + self.aim * (t.player_radius + 8.0), Puff::new(3, 0xFFF2A8, 140.0, 4.0, 0.12).square());
        e.camera.add_trauma(0.015);
        self.cue(e, self.s.borrow().sfx.shoot, from, 0.3);
    }

    /// Starts a sound effect where it happens. Presentation only: no RNG, nothing written to the world. The pitch
    /// wobbles a little from a counter so a stream of shots does not sound like one sample repeated.
    fn cue(&self, e: &mut Engine, id: SoundId, at: Vec2, volume: f32) {
        let wobble = (e.audio.stats().started * 7 % 5) as f32 - 2.0;
        e.play_sound_at(id, at, PlayParams::default().volume(volume).pitch(1.0 + 0.03 * wobble));
    }

    fn update_aim(&mut self, e: &mut Engine) {
        let player = self.player;
        let Some(pos) = e.world.get::<Transform>(player).map(|t| t.position) else { return };
        if self.dead {
            return;
        }
        // A finger on the right half aims (and fires) where it is. Otherwise the mouse aims until the right stick is
        // used, and again as soon as the mouse moves or clicks. (A pad that never touches its stick keeps the mouse,
        // so a key-and-mouse run behaves exactly as before; on a touch screen the mouse, which is not there, is
        // ignored until it moves.)
        let stick = e.input.move_vector("aim_left", "aim_right", "aim_up", "aim_down");
        let mouse = e.input.mouse_pos();
        let touch_aim = self.touch.aim.held();
        if stick.length_sq() > 0.09 {
            self.pad_aim = true;
        } else if mouse != self.last_mouse || e.input.mouse_pressed(MouseButton::Left) {
            self.pad_aim = false;
            self.mouse_moved = true;
        }
        self.last_mouse = mouse;
        let mouse_aims = !e.input.touch_used() || self.mouse_moved;
        if touch_aim {
            let d = e.screen_to_world(self.touch.aim.pos()) - pos;
            if d.length_sq() > 4.0 {
                self.aim = d.normalized();
            }
        } else if self.pad_aim {
            if stick.length_sq() > 0.09 {
                self.aim = stick.normalized();
            }
        } else if mouse_aims {
            let d = e.screen_to_world(mouse) - pos;
            if d.length_sq() > 4.0 {
                self.aim = d.normalized();
            }
        }
        let sheet = self.s.borrow().player_sheet.clone();
        let frame = player_frame_for(fm::atan2(self.aim.y, self.aim.x), sheet.columns);
        let blink = self.invuln > 0.0 && self.dash_time <= 0.0 && self.invuln % 0.12 < 0.06;
        if let Some(spr) = e.world.get_mut::<Sprite>(player) {
            spr.src = IRect { x: frame * sheet.frame_w, y: 0, w: sheet.frame_w, h: sheet.frame_h };
            spr.color = if blink { Color::new(1.0, 1.0, 1.0, 0.35) } else { Color::new(1.0, 1.0, 1.0, 1.0) };
        }
        // Look-ahead toward the cursor, measured on screen so it does not feed back into the camera.
        let toward = |p: Vec2| (p - e.camera.viewport * 0.5) * (0.22 / maxf(0.1, e.camera.zoom));
        let off = if touch_aim {
            toward(self.touch.aim.pos())
        } else if self.pad_aim {
            stick * 150.0
        } else if mouse_aims {
            toward(mouse)
        } else {
            Vec2::ZERO
        };
        let len = off.length();
        let offset = if len > 150.0 { off * (150.0 / len) } else { off };
        if let Some(ct) = e.world.get_mut::<CameraTarget>(player) {
            ct.offset = offset;
        }
    }

    fn contact_damage(&mut self, e: &mut Engine) {
        let Some(ppos) = e.world.get::<Transform>(self.player).map(|t| t.position) else { return };
        if self.invuln > 0.0 {
            return;
        }
        let mut ids = std::mem::take(&mut self.ids);
        ids.clear();
        e.world.each_ref::<&Enemy>(|id, _| ids.push(id));
        let mut hit = None;
        for &id in &ids {
            let (Some(en), Some(pos)) =
                (e.world.get::<Enemy>(id).copied(), e.world.get::<Transform>(id).map(|t| t.position))
            else {
                continue;
            };
            let d = self.rules.enemies[en.kind];
            if (pos - ppos).length() <= d.radius + self.tune.player_radius + 1.5 {
                hit = Some((d.contact_damage, (ppos - pos).normalized()));
                break;
            }
        }
        self.ids = ids;
        if let Some((damage, dir)) = hit {
            self.hurt_player(e, damage, dir);
        }
    }

    fn hurt_player(&mut self, e: &mut Engine, dmg: f32, dir: Vec2) {
        if self.dead || self.invuln > 0.0 {
            return;
        }
        self.hp -= dmg;
        self.invuln = self.tune.hurt_invuln;
        e.camera.add_trauma(0.45);
        self.hitstop = 0.05;
        self.chain = 0;
        let (Some(pos), true) =
            (e.world.get::<Transform>(self.player).map(|t| t.position), e.world.has::<Velocity>(self.player))
        else {
            return;
        };
        if let Some(v) = e.world.get_mut::<Velocity>(self.player) {
            v.linear += dir * 320.0;
        }
        burst(e, pos, Puff::new(14, 0xFF4060, 220.0, 6.0, 0.45));
        self.cue(e, self.s.borrow().sfx.hurt, pos, 0.7);
        if self.hp <= 0.0 {
            self.die(e, pos);
        }
    }

    fn die(&mut self, e: &mut Engine, pos: Vec2) {
        self.dead = true;
        self.death_t = 1.4;
        burst(e, pos, Puff::new(60, 0x4DD2FF, 380.0, 8.0, 0.9));
        burst(e, pos, Puff::new(30, 0xFFFFFF, 260.0, 5.0, 0.6).square());
        e.camera.add_trauma(1.0);
        self.cue(e, self.s.borrow().sfx.death, pos, 0.9);
        if let Some(spr) = e.world.get_mut::<Sprite>(self.player) {
            spr.visible = false;
        }
        if let Some(v) = e.world.get_mut::<Velocity>(self.player) {
            v.linear = vec2(0.0, 0.0);
        }
    }

    // ───────── projectiles ─────────

    fn spawn_bullet(&self, e: &mut Engine, b: &BulletSpec) {
        let art = self.s.borrow().art;
        let w = &mut e.world;
        let id = w.create();
        w.insert(id, Transform::new(b.pos));
        w.insert(id, Velocity { linear: b.dir * b.speed, angular: 0.0 });
        w.insert(
            id,
            Collider {
                is_trigger: true, // reports overlaps; never pushes anything
                layer: if b.friendly { layer::PLAYER_BULLET } else { layer::ENEMY_BULLET },
                mask: if b.friendly { layer::WALL | layer::ENEMY } else { layer::WALL | layer::PLAYER },
                ..Collider::circle(if b.friendly { self.tune.bullet_radius } else { 5.0 })
            },
        );
        w.insert(id, RigidBody { gravity_scale: 0.0, ..RigidBody::dynamic(1.0) });
        let texture = if b.friendly { art.bullet_player } else { art.bullet_enemy };
        w.insert(id, Sprite::textured(texture, IRect::default(), vec2(16.0, 16.0), 15));
        w.insert(id, Bullet { friendly: b.friendly, damage: b.damage, pierce: b.pierce, last_hit: NULL_ENTITY });
        w.insert(id, Lifetime::new(b.life));
    }

    fn on_trigger(&mut self, e: &mut Engine, ev: &TriggerEvent) {
        if !ev.entered {
            return;
        }
        if let Some(b) = e.world.get::<Bullet>(ev.trigger).copied() {
            let (Some(pos), Some(vel)) = (
                e.world.get::<Transform>(ev.trigger).map(|t| t.position),
                e.world.get::<Velocity>(ev.trigger).map(|v| v.linear),
            ) else {
                return;
            };
            let dir = vel.normalized();
            if b.friendly {
                if e.world.has::<Enemy>(ev.other) {
                    if ev.other == b.last_hit {
                        return;
                    }
                    let spent = b.pierce - 1 < 0;
                    if let Some(bm) = e.world.get_mut::<Bullet>(ev.trigger) {
                        bm.last_hit = ev.other;
                        bm.pierce -= 1;
                    }
                    if spent {
                        e.world.destroy(ev.trigger); // before damage_enemy: it may spawn entities and move pools
                    }
                    self.damage_enemy(e, ev.other, b.damage, dir);
                    return;
                }
                burst(e, pos, Puff::new(4, 0x4DD2FF, 120.0, 3.0, 0.18).square()); // wall
                e.world.destroy(ev.trigger);
            } else {
                if e.world.has::<PlayerTag>(ev.other) {
                    e.world.destroy(ev.trigger);
                    self.hurt_player(e, b.damage, dir);
                    return;
                }
                burst(e, pos, Puff::new(4, 0xFF6A3D, 120.0, 3.0, 0.18).square());
                e.world.destroy(ev.trigger);
            }
        } else if let Some(pk) = e.world.get::<Pickup>(ev.trigger).copied() {
            if !e.world.has::<PlayerTag>(ev.other) || self.dead {
                return;
            }
            e.world.destroy(ev.trigger);
            self.collect(e, pk.kind);
        }
    }

    // ───────── enemies ─────────

    fn place_warning(&mut self, e: &mut Engine, kind: usize) {
        let s = self.s.borrow();
        let pp = e.world.get::<Transform>(self.player).map_or(s.map.player, |t| t.position);
        // Prefer spawn points that are not on top of the player; fall back to the farthest one.
        let is_far = |sp: &Vec2| (*sp - pp).length() >= 260.0;
        let far_count = s.map.spawns.iter().filter(|sp| is_far(sp)).count();
        let mut farthest = s.map.spawns[0];
        for &sp in &s.map.spawns {
            if (sp - pp).length() > (farthest - pp).length() {
                farthest = sp;
            }
        }
        let mut at = if far_count == 0 {
            farthest
        } else {
            let pick = self.rng.range_int(0, far_count as i32 - 1) as usize;
            s.map.spawns.iter().copied().filter(|sp| is_far(sp)).nth(pick).unwrap_or(farthest)
        };
        let jx = self.rng.range(-14.0, 14.0);
        let jy = self.rng.range(-14.0, 14.0);
        at += vec2(jx, jy);

        let m = e.world.create();
        e.world.insert(m, Transform::new(at));
        e.world.insert(
            m,
            Sprite {
                color: Color::new(1.0, 1.0, 1.0, 0.0),
                ..Sprite::textured(s.art.marker, IRect::default(), vec2(40.0, 40.0), 2)
            },
        );
        e.world.insert(m, SpawnWarning { kind, time: 0.9 });
    }

    fn update_markers(&mut self, e: &mut Engine, dt: f32) {
        let mut ids = std::mem::take(&mut self.ids);
        ids.clear();
        e.world.each_ref::<&SpawnWarning>(|id, _| ids.push(id));
        for &id in &ids {
            let (Some(mut sw), Some(at), true) = (
                e.world.get::<SpawnWarning>(id).copied(),
                e.world.get::<Transform>(id).map(|t| t.position),
                e.world.has::<Sprite>(id),
            ) else {
                continue;
            };
            sw.time -= dt;
            let k = clampf(sw.time / 0.9, 0.0, 1.0);
            if let Some(tf) = e.world.get_mut::<Transform>(id) {
                tf.scale = vec2(1.0, 1.0) * (0.7 + 0.9 * k + 0.12 * fm::sin(sw.time * 24.0));
            }
            if let Some(spr) = e.world.get_mut::<Sprite>(id) {
                spr.color = Color::new(1.0, 1.0, 1.0, clampf(1.0 - k, 0.0, 1.0) * 0.9 + 0.1);
            }
            if sw.time <= 0.0 {
                e.world.destroy(id);
                self.spawn_enemy(e, sw.kind, at);
            } else if let Some(w) = e.world.get_mut::<SpawnWarning>(id) {
                *w = sw;
            }
        }
        self.ids = ids;
    }

    fn spawn_enemy(&mut self, e: &mut Engine, kind: usize, pos: Vec2) -> Entity {
        let (art, difficulty, mut an) = {
            let s = self.s.borrow();
            (s.art, s.difficulty, s.enemy_anim.clone())
        };
        let d = self.rules.enemies[kind];
        let en = e.world.create();
        e.world.insert(en, Transform::new(pos));
        e.world.insert(en, Velocity::default());
        e.world.insert(
            en,
            Collider {
                layer: layer::ENEMY,
                mask: layer::WALL | layer::ENEMY | layer::PLAYER | layer::PLAYER_BULLET,
                ..Collider::circle(d.radius)
            },
        );
        e.world.insert(
            en,
            RigidBody { friction: 0.0, gravity_scale: 0.0, restitution: 0.1, ..RigidBody::dynamic(d.mass) },
        );
        let (fw, fh) = (an.frame_w, an.frame_h);
        let size = vec2((fw * 2) as f32, (fh * 2) as f32);
        e.world.insert(en, Sprite::textured(art.enemy[kind], IRect { x: 0, y: 0, w: fw, h: fh }, size, 10));
        an.time = self.rng.range(0.0, 1.0); // keep a crowd from animating in lock-step
        e.world.insert(en, an);
        // The random draws below must stay in this order: it is part of the deterministic replay.
        let timer = d.fire_interval * self.rng.range(0.4, 1.0);
        let strafe = if self.rng.next01() < 0.5 { -1.0 } else { 1.0 };
        e.world.insert(
            en,
            Enemy {
                kind,
                hp: d.hp * (0.85 + 0.15 * difficulty),
                timer,
                state: 0,
                dash_dir: Vec2::ZERO,
                flash: 0.0,
                strafe,
            },
        );
        en
    }

    /// True when a body of `radius` can travel in a straight line from `from` to `to` without
    /// touching a wall (three parallel rays: the centre and both edges).
    fn path_clear(e: &Engine, me: Entity, from: Vec2, to: Vec2, radius: f32) -> bool {
        let d = to - from;
        let dist = d.length();
        if dist < 1.0 {
            return true;
        }
        let dir = d / dist;
        let side = dir.perp() * (radius * 0.9);
        let filter = RayFilter { layer_mask: layer::WALL, ignore: me, include_triggers: false };
        let ph = &e.physics;
        ph.raycast(&e.world, from, dir, dist, &filter).is_none()
            && ph.raycast(&e.world, from + side, dir, dist, &filter).is_none()
            && ph.raycast(&e.world, from - side, dir, dist, &filter).is_none()
    }

    /// Which way to head from `from` to reach `to`: straight there when nothing is in the way,
    /// otherwise around the cover by following the flow field.
    fn navigate(&self, e: &Engine, me: Entity, from: Vec2, to: Vec2, radius: f32) -> Vec2 {
        let d = to - from;
        if d.length() < 1.0 {
            return Vec2::ZERO;
        }
        if d.length() < TILE * 2.0 || Self::path_clear(e, me, from, to, radius) {
            return d.normalized();
        }
        let f = self.flow.direction(from);
        if f.length_sq() > 0.0 { f } else { d.normalized() }
    }

    fn update_enemies(&mut self, e: &mut Engine, dt: f32) {
        let player_pos = e.world.get::<Transform>(self.player).map(|t| t.position);
        let have_player = player_pos.is_some() && !self.dead;
        let pp = player_pos.unwrap_or(Vec2::ZERO);

        if have_player {
            // One breadth-first pass serves every enemy; redo it only when the player changes tile.
            let (tx, ty) = ((pp.x / TILE).floor() as i32, (pp.y / TILE).floor() as i32);
            if tx != self.flow.target_x() || ty != self.flow.target_y() {
                self.flow.build(&self.s.borrow().map, tx, ty);
            }
        }

        // Snapshot the handles first: spawning bullets adds components, which may move the pools.
        let mut ids = std::mem::take(&mut self.ids);
        ids.clear();
        e.world.each_ref::<&Enemy>(|id, _| ids.push(id));
        let mut shots = std::mem::take(&mut self.shots);
        shots.clear();

        for &id in &ids {
            let (Some(mut en), Some(pos), Some(vel), true) = (
                e.world.get::<Enemy>(id).copied(),
                e.world.get::<Transform>(id).map(|t| t.position),
                e.world.get::<Velocity>(id).map(|v| v.linear),
                e.world.has::<Animator>(id),
            ) else {
                continue;
            };
            let d: EnemyDef = self.rules.enemies[en.kind];
            en.flash = maxf(0.0, en.flash - dt);

            let mut desired = Vec2::ZERO;
            let mut accel = d.accel;
            let mut clip = "move";
            let to = if have_player { pp - pos } else { Vec2::ZERO };
            let dist = to.length();
            let dir = to.normalized();

            match d.behavior {
                Behavior::Chase => {
                    if have_player {
                        desired = self.navigate(e, id, pos, pp, d.radius) * d.speed;
                    }
                }
                Behavior::Kite => {
                    en.timer -= dt;
                    let filter = RayFilter { layer_mask: layer::WALL, ignore: id, include_triggers: false };
                    let wall = if have_player { e.physics.raycast(&e.world, pos, dir, dist, &filter) } else { None };
                    let los = have_player && wall.is_none();
                    if !los {
                        desired =
                            if have_player { self.navigate(e, id, pos, pp, d.radius) * d.speed } else { Vec2::ZERO }; // get back into sight
                    } else if dist < d.keep_distance - 50.0 {
                        desired = -dir * d.speed;
                    } else if dist > d.keep_distance + 50.0 {
                        desired = dir * d.speed;
                    } else {
                        desired = dir.perp() * (en.strafe * d.speed * 0.6);
                    }
                    if los && en.timer <= 0.0 && dist < 560.0 {
                        shots.push(BulletSpec {
                            pos: pos + dir * (d.radius + 6.0),
                            dir,
                            speed: d.bullet_speed,
                            damage: d.bullet_damage,
                            friendly: false,
                            life: 3.0,
                            pierce: 0,
                        });
                        en.timer = d.fire_interval;
                    }
                }
                Behavior::Charge => {
                    en.timer -= dt;
                    match en.state {
                        0 => {
                            // approach, then telegraph when close with a clear path
                            if have_player {
                                desired = self.navigate(e, id, pos, pp, d.radius) * d.speed;
                            }
                            if have_player && dist < 230.0 && Self::path_clear(e, id, pos, pp, d.radius) {
                                en.state = 1;
                                en.timer = d.windup;
                                en.dash_dir = dir;
                            }
                        }
                        1 => {
                            // wind-up: stand still, flash, aim at where the player is *now*
                            clip = "windup";
                            accel = 3000.0;
                            if en.timer <= 0.0 {
                                en.state = 2;
                                en.timer = d.dash_time;
                            }
                        }
                        2 => {
                            // dash in a straight line
                            desired = en.dash_dir * d.dash_speed;
                            accel = 6000.0;
                            if en.timer <= 0.0 {
                                en.state = 3;
                                en.timer = d.recover;
                            }
                        }
                        _ => {
                            // recover
                            accel = 1500.0;
                            if en.timer <= 0.0 {
                                en.state = 0;
                            }
                        }
                    }
                }
            }

            let dv = desired - vel;
            let step = accel * dt;
            let len = dv.length();
            let new_vel = if len <= step { desired } else { vel + dv * (step / len) };
            if en.flash > 0.0 {
                clip = "flash";
            }
            if let Some(slot) = e.world.get_mut::<Enemy>(id) {
                *slot = en;
            }
            if let Some(v) = e.world.get_mut::<Velocity>(id) {
                v.linear = new_vel;
            }
            if let Some(an) = e.world.get_mut::<Animator>(id) {
                an.play(clip);
            }
        }

        for s in &shots {
            self.spawn_bullet(e, s);
        }
        self.ids = ids;
        self.shots = shots;
    }

    fn damage_enemy(&mut self, e: &mut Engine, id: Entity, dmg: f32, dir: Vec2) {
        let (Some(mut en), Some(pos), true) = (
            e.world.get::<Enemy>(id).copied(),
            e.world.get::<Transform>(id).map(|t| t.position),
            e.world.has::<Velocity>(id),
        ) else {
            return;
        };
        let d = self.rules.enemies[en.kind];
        en.hp -= dmg;
        en.flash = 0.07;
        if let Some(v) = e.world.get_mut::<Velocity>(id) {
            v.linear += dir * (120.0 / maxf(0.5, d.mass));
        }
        let dead = en.hp <= 0.0;
        if let Some(slot) = e.world.get_mut::<Enemy>(id) {
            *slot = en;
        }
        burst(e, pos, Puff::new(3, d.color.0, 150.0, 4.0, 0.25).square());
        if dead {
            self.kill_enemy(e, id);
        } else {
            self.cue(e, self.s.borrow().sfx.hit, pos, 0.35);
        }
    }

    fn kill_enemy(&mut self, e: &mut Engine, id: Entity) {
        let (Some(en), Some(pos)) =
            (e.world.get::<Enemy>(id).copied(), e.world.get::<Transform>(id).map(|t| t.position))
        else {
            return;
        };
        let d = self.rules.enemies[en.kind];
        e.world.destroy(id); // gone before anything below adds entities

        self.kills += 1;
        self.s.borrow_mut().total_kills += 1;
        self.chain += 1;
        self.combo_timer = 2.5;
        self.combo = (1 + self.chain / 4).min(5);
        self.score += d.score * self.combo;

        burst(e, pos, Puff::new((8.0 + d.radius) as u32, d.color.0, 260.0, 7.0, 0.55));
        burst(e, pos, Puff::new(6, 0xFFFFFF, 200.0, 4.0, 0.3).square());
        e.camera.add_trauma(if d.radius > 14.0 { 0.28 } else { 0.08 });
        self.cue(e, self.s.borrow().sfx.kill, pos, if d.radius > 14.0 { 0.9 } else { 0.55 });
        if d.radius > 14.0 {
            self.hitstop = maxf(self.hitstop, 0.05);
        }

        if d.split_into > 0 {
            let alive = e.world.count::<&Enemy>() as i32;
            if alive + d.split_into <= self.tune.max_enemies * 3 / 2 {
                // splits ignore the spawn cap, but not a hard one
                for i in 0..d.split_into {
                    let a = TAU * (i as f32 / d.split_into as f32) + self.rng.range(0.0, 1.0);
                    let child = self.spawn_enemy(e, d.split_type, pos + Vec2::from_angle(a) * (d.radius * 0.8));
                    if let Some(v) = e.world.get_mut::<Velocity>(child) {
                        v.linear = Vec2::from_angle(a) * 220.0;
                    }
                }
            }
        }
        if self.rng.next01() < d.drop_chance {
            self.drop_pickup(e, pos);
        }
    }

    fn drop_pickup(&mut self, e: &mut Engine, pos: Vec2) {
        let total: i32 = self.rules.pickups.iter().map(|p| p.weight).sum();
        let mut pick = self.rng.range_int(0, total - 1);
        let mut kind = PickupKind::Nova;
        for k in PICKUP_KINDS {
            pick -= self.rules.pickups[k as usize].weight;
            if pick < 0 {
                kind = k;
                break;
            }
        }
        let tex = self.s.borrow().art.pickup[kind as usize];
        let p = e.world.create();
        e.world.insert(p, Transform::new(pos));
        e.world.insert(
            p,
            Collider { is_trigger: true, layer: layer::PICKUP, mask: layer::PLAYER, ..Collider::circle(13.0) },
        );
        let an = self.s.borrow().pickup_anim.clone();
        e.world
            .insert(p, Sprite::textured(tex, IRect { x: 0, y: 0, w: an.frame_w, h: an.frame_h }, vec2(28.0, 28.0), 5));
        e.world.insert(p, an);
        e.world.insert(p, Pickup { kind });
        e.world.insert(p, Lifetime::new(self.tune.pickup_life));
    }

    fn collect(&mut self, e: &mut Engine, kind: PickupKind) {
        let pos = e.world.get::<Transform>(self.player).map_or(Vec2::ZERO, |t| t.position);
        burst(e, pos, Puff::new(16, self.rules.pickups[kind as usize].color.0, 240.0, 6.0, 0.5));
        self.cue(e, self.s.borrow().sfx.pickup, pos, 0.55);
        match kind {
            PickupKind::Health => {
                self.hp = minf(self.tune.player_hp, self.hp + 30.0);
                self.show_toast("+30 HP");
            }
            PickupKind::Rapid => {
                self.rapid_t = self.rules.pickups[kind as usize].duration;
                self.show_toast("RAPID FIRE");
            }
            PickupKind::Spread => {
                self.spread_t = self.rules.pickups[kind as usize].duration;
                self.show_toast("SPREAD SHOT");
            }
            PickupKind::Nova => {
                // damage everything nearby and wipe enemy bullets
                let mut ids = std::mem::take(&mut self.ids2);
                ids.clear();
                e.world.each_ref::<&Bullet>(|id, b| {
                    if !b.friendly {
                        ids.push(id);
                    }
                });
                for &id in &ids {
                    e.world.destroy(id);
                }
                ids.clear();
                e.world.each_ref::<(&Enemy, &Transform)>(|id, (_, t)| {
                    if (t.position - pos).length() < 300.0 {
                        ids.push(id);
                    }
                });
                for &id in &ids {
                    let away = e.world.get::<Transform>(id).map_or(Vec2::ZERO, |t| (t.position - pos).normalized());
                    self.damage_enemy(e, id, 8.0, away);
                }
                self.ids2 = ids;
                e.particles.emit(&ParticleBurst {
                    position: pos,
                    count: 80,
                    speed_min: 380.0,
                    speed_max: 420.0,
                    life_min: 0.35,
                    life_max: 0.45,
                    size_start: 7.0,
                    size_end: 0.0,
                    color_start: hex(0xFF4DD2),
                    color_end: hex_a(0xFF4DD2, 0.0),
                    gravity: 0.0,
                    drag: 2.0,
                    circle: true,
                    ..ParticleBurst::default()
                });
                e.camera.add_trauma(0.7);
                self.cue(e, self.s.borrow().sfx.kill, pos, 1.0);
                self.show_toast("NOVA!");
            }
        }
    }

    fn show_toast(&mut self, s: &str) {
        self.toast.clear();
        self.toast.push_str(s);
        self.toast_t = 1.4;
    }

    // ───────── waves ─────────

    fn update_waves(&mut self, e: &mut Engine, dt: f32) {
        if self.dead {
            return;
        }
        let alive = (e.world.count::<&Enemy>() + e.world.count::<&SpawnWarning>()) as i32;
        let queue_left = self.qpos < self.queue.len();

        if !queue_left && alive == 0 {
            if !self.in_intermission {
                self.in_intermission = true;
                self.intermission_t = if self.wave == 0 { 1.0 } else { self.tune.intermission };
                if self.wave > 0 {
                    self.score += 50 * self.wave; // clear bonus
                }
            }
            self.intermission_t -= dt;
            if self.intermission_t <= 0.0 {
                self.in_intermission = false;
                self.wave += 1;
                let difficulty = self.s.borrow().difficulty;
                plan_wave_into(
                    &self.rules.enemies,
                    self.wave,
                    difficulty,
                    self.tune.max_wave_units,
                    &mut self.rng,
                    &mut self.queue,
                );
                self.qpos = 0;
                self.spawn_t = 0.2;
                self.banner_t = 2.0;
                e.audio.play(self.s.borrow().sfx.wave, PlayParams::default().volume(0.5));
            }
        } else if queue_left {
            self.spawn_t -= dt;
            if self.spawn_t <= 0.0 && alive < self.tune.max_enemies {
                let kind = self.queue[self.qpos];
                self.qpos += 1;
                self.place_warning(e, kind);
                self.spawn_t = maxf(0.15, 0.55 - 0.03 * self.wave as f32);
            }
        }
    }

    // ───────── autopilot ─────────
    // A small bot that plays through the same Input the human uses: it keeps its distance from
    // melee enemies, sidesteps incoming bullets, avoids walls, collects pickups, and aims at the
    // most dangerous visible enemy (leading its shot).

    fn drive_bot(&mut self, e: &mut Engine) {
        let Some(p) = e.world.get::<Transform>(self.player).map(|t| t.position) else {
            Self::release_keys(&mut e.input);
            return;
        };
        if self.dead {
            Self::release_keys(&mut e.input);
            return;
        }

        let mut foes = std::mem::take(&mut self.foes);
        foes.clear();
        e.world.each_ref::<(&Enemy, &Transform, &Velocity)>(|id, (en, t, v)| {
            foes.push(Foe {
                id,
                pos: t.position,
                vel: v.linear,
                def: self.rules.enemies[en.kind],
                d: (t.position - p).length(),
            });
        });
        foes.sort_by(|a, b| {
            if a.d != b.d { a.d.partial_cmp(&b.d).unwrap_or(Ordering::Equal) } else { a.id.pack().cmp(&b.id.pack()) }
        });

        let mut m = Vec2::ZERO;
        for f in &foes {
            if f.d > 320.0 {
                break;
            }
            let away = (p - f.pos) / maxf(f.d, 1.0);
            let k = 1.0 - f.d / 320.0;
            let gain = if f.def.behavior == Behavior::Kite { 0.5 } else { 3.2 };
            m += away * (k * k * gain) + away.perp() * (k * 0.9); // flee, with a sideways bias so the bot circles
        }

        // Sidestep enemy bullets that are heading our way.
        e.world.each_ref::<(&Bullet, &Transform, &Velocity)>(|_, (b, t, v)| {
            if b.friendly {
                return;
            }
            let rel = p - t.position;
            let dir = v.linear.normalized();
            let along = rel.dot(dir);
            if !(0.0..=220.0).contains(&along) {
                return;
            }
            let off = rel - dir * along;
            let lateral = off.length();
            if lateral > 42.0 {
                return;
            }
            let side = if lateral > 0.5 { off / lateral } else { dir.perp() };
            m += side * (2.2 * (1.0 - lateral / 42.0));
        });

        // Walls: push away from anything close in eight directions.
        let wall_filter = RayFilter { layer_mask: layer::WALL, ignore: self.player, include_triggers: false };
        for i in 0..8 {
            let d = Vec2::from_angle(i as f32 * TAU / 8.0);
            if let Some(hit) = e.physics.raycast(&e.world, p, d, 90.0, &wall_filter) {
                m -= d * ((90.0 - hit.distance) / 90.0 * 2.6);
            }
        }

        // Pickups: health when hurt, power-ups when close.
        let hp = self.hp;
        e.world.each_ref::<(&Pickup, &Transform)>(|_, (pk, t)| {
            let to = t.position - p;
            let d = to.length();
            let want = if pk.kind == PickupKind::Health { hp < 75.0 && d < 700.0 } else { d < 380.0 };
            if want && d > 1.0 {
                m += to / d * 1.4;
            }
        });

        // Drift back toward the middle (keeps the bot out of corners).
        let centre = e.camera.bounds.center();
        m += (centre - p).normalized() * if foes.is_empty() { 1.2 } else { 0.3 };

        let mag = m.length();
        let dir = if mag > 0.05 { m / mag } else { Vec2::ZERO };
        let input = &mut e.input;
        input.set_key(Key::D, dir.x > 0.35);
        input.set_key(Key::A, dir.x < -0.35);
        input.set_key(Key::S, dir.y > 0.35);
        input.set_key(Key::W, dir.y < -0.35);

        // Target: nearest visible enemy, with gunners preferred (they hurt from range).
        let mut target: Option<&Foe> = None;
        let mut best = 1e9f32;
        for (checked, f) in foes.iter().enumerate() {
            if checked + 1 > 6 || f.d > 620.0 {
                break;
            }
            let to = (f.pos - p) / maxf(f.d, 1.0);
            if let Some(wall) = e.physics.raycast(&e.world, p, to, f.d, &wall_filter)
                && wall.distance < f.d - f.def.radius
            {
                continue;
            }
            let score = f.d - if f.def.behavior == Behavior::Kite { 160.0 } else { 0.0 };
            if score < best {
                best = score;
                target = Some(f);
            }
        }
        let aim_at = if let Some(t) = target {
            t.pos + t.vel * (t.d / self.tune.bullet_speed)
        } else {
            p + (if mag > 0.05 { dir } else { self.aim }) * 200.0
        };
        e.input.set_mouse_pos(e.camera.world_to_screen(aim_at));
        e.input.set_mouse_button(MouseButton::Left, target.is_some());

        // Dash out when something is about to touch us.
        let danger = foes.first().is_some_and(|f| f.d < f.def.radius + self.tune.player_radius + 22.0);
        e.input.set_key(Key::Space, danger && self.dash_cd <= 0.0);
        self.foes = foes;
    }

    fn release_keys(input: &mut Input) {
        for k in [Key::W, Key::A, Key::S, Key::D, Key::Space] {
            input.set_key(k, false);
        }
        input.set_mouse_button(MouseButton::Left, false);
    }
}

impl_dump!(Enemy { usize kind, f32 hp, f32 timer, i64 state, f32 flash });
impl_dump!(Bullet { bool friendly, f32 damage, i64 pierce });
impl_dump!(SpawnWarning { usize kind, f32 time });

impl Dump for Pickup {
    fn dump(&self, w: &mut JsonWriter) {
        w.begin_object().field_str("kind", &format!("{:?}", self.kind).to_lowercase()).end_object();
    }
}

impl Scene for PlayScene {
    fn on_dump(&self, _: &Engine, w: &mut JsonWriter) {
        w.field_str("name", "arena play");
        w.field_i64("wave", i64::from(self.wave)).field_i64("score", i64::from(self.score));
        w.field_i64("kills", i64::from(self.kills)).field_i64("combo", i64::from(self.combo));
        w.field_f32("hp", self.hp).field_bool("dead", self.dead).field_bool("in_intermission", self.in_intermission);
        w.field_u64("spawns_queued", (self.queue.len() - self.qpos.min(self.queue.len())) as u64);
        w.field_vec2("aim", self.aim.x, self.aim.y);
    }

    fn on_enter(&mut self, e: &mut Engine) {
        // The fingers belong to the touch controls here; the first one must not also click and aim as a mouse.
        e.input.set_touch_mouse(false);
        self.last_mouse = e.input.mouse_pos(); // where the pointer is now is not the mouse having moved
        let (map_player, seed, runs) = {
            let mut s = self.s.borrow_mut();
            s.prepare(e);
            s.runs += 1;
            (s.map.player, s.seed, s.runs)
        };
        self.rng = Rng::new(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(runs as u64));
        self.hp = self.tune.player_hp;
        e.physics.config.gravity = Vec2::ZERO; // (also the engine default for this game; explicit for clarity)

        build_arena(e, &self.s.borrow(), true);
        let (player_tex, sheet) = {
            let s = self.s.borrow();
            (s.art.player, s.player_sheet.clone())
        };
        let t = self.tune;

        let p = e.world.create();
        self.player = p;
        e.world.set_name(p, "Player");
        e.world.insert(p, Transform::new(map_player));
        e.world.insert(p, Velocity::default());
        e.world.insert(
            p,
            Collider {
                layer: layer::PLAYER,
                mask: layer::WALL | layer::ENEMY | layer::PICKUP | layer::ENEMY_BULLET,
                ..Collider::circle(t.player_radius)
            },
        );
        e.world.insert(p, RigidBody { friction: 0.0, gravity_scale: 0.0, ..RigidBody::dynamic(1.5) });
        e.world.insert(
            p,
            Sprite::textured(
                player_tex,
                IRect { x: 0, y: 0, w: sheet.frame_w, h: sheet.frame_h },
                vec2(32.0, 32.0),
                20,
            ),
        );
        e.world.insert(p, PlayerTag);
        e.world.insert(p, CameraTarget::default());
        e.camera.snap_to(map_player);

        // Everything below feeds Engine::state_hash(): the determinism tests and replays compare it.
        e.world.track::<Enemy>(|x, h| {
            h.add_i32(x.kind as i32);
            h.add_float(x.hp);
            h.add_float(x.timer);
            h.add_i32(x.state);
            h.add_vec2(x.dash_dir);
            h.add_float(x.flash);
            h.add_float(x.strafe);
        });
        e.world.track::<Bullet>(|x, h| {
            h.add_bool(x.friendly);
            h.add_float(x.damage);
            h.add_i32(x.pierce);
            h.add_u64(x.last_hit.pack());
        });
        e.world.track::<Pickup>(|x, h| h.add_i32(x.kind as i32));
        e.world.track::<SpawnWarning>(|x, h| {
            h.add_i32(x.kind as i32);
            h.add_float(x.time);
        });

        // The music loops until the scene ends (a scene change stops every sound).
        e.audio.play(self.s.borrow().sfx.music, PlayParams::default().music().volume(0.35));
    }

    fn on_hash(&self, _: &Engine, h: &mut StateHasher) {
        let rs = self.rng.save();
        h.add_u64(rs.state);
        h.add_u64(rs.inc);
        h.add_u64(self.player.pack());
        h.add_vec2(self.aim);
        h.add_vec2(self.dash_dir);
        for f in [
            self.hp,
            self.invuln,
            self.fire_cd,
            self.dash_cd,
            self.dash_time,
            self.dash_buffer,
            self.rapid_t,
            self.spread_t,
            self.combo_timer,
            self.spawn_t,
            self.intermission_t,
            self.death_t,
        ] {
            h.add_float(f);
        }
        for v in [self.score, self.kills, self.chain, self.combo, self.wave] {
            h.add_i32(v);
        }
        h.add_bool(self.dead);
        h.add_bool(self.in_intermission);
        h.add_u64(self.qpos as u64);
        h.add_u64(self.queue.len() as u64);
        for &q in &self.queue {
            h.add_i32(q as i32);
        }
    }

    /// Bullets/pickups meeting things; a body that turned NaN is dropped (never the player).
    fn on_physics_event(&mut self, e: &mut Engine, event: &PhysicsEvent) {
        match event {
            PhysicsEvent::Trigger(ev) => self.on_trigger(e, ev),
            PhysicsEvent::Fault(f) => {
                if f.entity != self.player {
                    e.world.destroy(f.entity);
                }
            }
            PhysicsEvent::Collision(_) => {}
        }
    }

    // ---- simulation (fixed 60 Hz, frozen while paused) ----
    fn on_fixed_update(&mut self, e: &mut Engine, dt: f32) {
        self.banner_t = maxf(0.0, self.banner_t - dt);
        self.toast_t = maxf(0.0, self.toast_t - dt);
        self.invuln = maxf(0.0, self.invuln - dt);
        self.fire_cd -= dt;
        self.dash_cd = maxf(0.0, self.dash_cd - dt);
        self.dash_time = maxf(0.0, self.dash_time - dt);
        self.dash_buffer = maxf(0.0, self.dash_buffer - dt);
        self.rapid_t = maxf(0.0, self.rapid_t - dt);
        self.spread_t = maxf(0.0, self.spread_t - dt);
        self.combo_timer -= dt;
        if self.combo_timer <= 0.0 {
            self.chain = 0;
        }

        if !self.dead {
            self.update_player(e, dt);
            self.contact_damage(e);
        }
        self.update_enemies(e, dt);
        self.update_markers(e, dt);
        self.update_waves(e, dt);
    }

    // ---- per-frame: input edges, aim, feedback (runs even while paused) ----
    fn on_update(&mut self, e: &mut Engine, dt: f32) {
        self.s.borrow_mut().poll(e);
        let autopilot = self.s.borrow().autopilot;
        if autopilot && !e.paused {
            self.drive_bot(e); // a bot, like a player, does nothing while the game is paused
        }
        {
            let (w, h) = (e.renderer.width() as f32, e.renderer.height() as f32);
            let ui = ui_scale(&*e.renderer);
            self.touch.update(&e.input, w, h, ui);
        }
        if (e.input.action_pressed("pause") || self.touch.pause.began()) && !self.dead {
            e.paused = !e.paused;
        }
        if e.input.action_pressed("dash") || (self.touch.dash.began() && !e.paused) {
            self.dash_buffer = 0.15;
        }

        self.update_aim(e);

        // Hit-stop and death slow-motion both ride on the engine's time scale.
        let mut target = if self.dead { 0.25 } else { 1.0 };
        if self.hitstop > 0.0 {
            self.hitstop -= dt;
            target = 0.03;
        }
        e.time_scale = target;

        // Pickups blink when about to expire.
        e.world.each::<(&Pickup, &Lifetime, &mut Sprite)>(|_, (_, l, s)| {
            s.visible = l.remaining > 2.0 || l.remaining % 0.25 < 0.15;
        });

        {
            let mut s = self.s.borrow_mut();
            s.peak_score = s.peak_score.max(self.score);
            s.peak_wave = s.peak_wave.max(self.wave);
        }

        if self.dead && !self.leaving {
            self.death_t -= dt;
            if self.death_t <= 0.0 {
                self.leaving = true;
                {
                    let mut s = self.s.borrow_mut();
                    s.last_score = self.score;
                    s.last_wave = self.wave;
                    s.last_kills = self.kills;
                }
                e.set_scene(Box::new(GameOverScene::new(self.s.clone())));
            }
        }
    }

    fn on_render(&mut self, e: &mut Engine) {
        let w = &e.world;
        let cam = &e.camera;
        let paused = e.paused;
        let mouse = e.input.mouse_pos();
        let touch_used = e.input.touch_used();
        let player_pos = w.get::<Transform>(self.player).map(|t| t.position);
        let left = (w.count::<&Enemy>() + w.count::<&SpawnWarning>()) as i32 + (self.queue.len() - self.qpos) as i32;
        let t = self.tune;

        // Laser sight: from the muzzle to the first wall.
        let laser = if let (Some(from), false, false) = (player_pos, self.dead, paused) {
            let mut len = 700.0;
            let filter = RayFilter { layer_mask: layer::WALL, ignore: self.player, include_triggers: false };
            if let Some(hit) = e.physics.raycast(w, from, self.aim, len, &filter) {
                len = hit.distance;
            }
            Some((cam.world_to_screen(from + self.aim * 16.0), cam.world_to_screen(from + self.aim * len)))
        } else {
            None
        };

        let r = &mut *e.renderer;
        let (ui, ww, hh) = (ui_scale(r), r.width() as f32, r.height() as f32);
        let rect = |x0: f32, y0: f32, x1: f32, y1: f32| Rect::new(vec2(x0, y0), vec2(x1, y1));

        if let Some((a, b)) = laser {
            r.draw_line(a, b, Color::new(1.0, 0.35, 0.35, 0.28));
        }

        // Crosshair at the mouse, or at the finger that aims. A touch screen without a mouse has none until it moves.
        let touch_aim = self.touch.aim.held();
        if !self.dead && (touch_aim || !touch_used || self.mouse_moved) {
            let m = if touch_aim { self.touch.aim.pos() } else { mouse };
            let c = Color::new(1.0, 1.0, 1.0, 0.9);
            let (g, l, th) = (4.0 * ui, 5.0 * ui, maxf(1.0, ui));
            r.fill_rect(rect(m.x - g - l, m.y - th * 0.5, m.x - g, m.y + th * 0.5), c);
            r.fill_rect(rect(m.x + g, m.y - th * 0.5, m.x + g + l, m.y + th * 0.5), c);
            r.fill_rect(rect(m.x - th * 0.5, m.y - g - l, m.x + th * 0.5, m.y - g), c);
            r.fill_rect(rect(m.x - th * 0.5, m.y + g, m.x + th * 0.5, m.y + g + l), c);
        }

        // Damage vignette.
        if self.invuln > 0.4 && !self.dead {
            let a = (self.invuln - 0.4) * 0.8;
            let ed = 14.0 * ui;
            let c = Color::new(0.9, 0.1, 0.15, a);
            r.fill_rect(rect(0.0, 0.0, ww, ed), c);
            r.fill_rect(rect(0.0, hh - ed, ww, hh), c);
            r.fill_rect(rect(0.0, ed, ed, hh - ed), c);
            r.fill_rect(rect(ww - ed, ed, ww, hh - ed), c);
        }

        // ---- HUD ----
        let (m, bw, bh) = (10.0 * ui, 150.0 * ui, 9.0 * ui);
        let frac = clampf(self.hp / t.player_hp, 0.0, 1.0);
        r.fill_rect(rect(m - ui, m - ui, m + bw + ui, m + bh + ui), Color::new(0.0, 0.0, 0.0, 0.7));
        r.fill_rect(rect(m, m, m + bw * frac, m + bh), Color::lerp(hex(0xFF4060), hex(0x4DFF88), frac));
        let hp_text = fmt_buf(&mut self.txt, format_args!("HP {}", maxf(0.0, self.hp).ceil() as i32));
        text_shadow(r, hp_text, vec2(m + bw + 6.0 * ui, m + ui), Color::new(1.0, 1.0, 1.0, 1.0), ui);
        let dfrac = 1.0 - clampf(self.dash_cd / t.dash_cooldown, 0.0, 1.0);
        r.fill_rect(
            rect(m - ui, m + bh + 5.0 * ui - ui, m + bw * 0.5 + ui, m + bh + 9.0 * ui + ui),
            Color::new(0.0, 0.0, 0.0, 0.7),
        );
        r.fill_rect(
            rect(m, m + bh + 5.0 * ui, m + bw * 0.5 * dfrac, m + bh + 9.0 * ui),
            if dfrac >= 1.0 { hex(0x4DD2FF) } else { hex(0x3A6C80) },
        );
        text_shadow(
            r,
            "DASH",
            vec2(m + bw * 0.5 + 6.0 * ui, m + bh + 4.0 * ui),
            Color::new(1.0, 1.0, 1.0, if dfrac >= 1.0 { 0.95 } else { 0.45 }),
            ui,
        );

        let score = fmt_buf(&mut self.txt, format_args!("SCORE {}", self.score));
        let ssz = r.measure_text(score, 2.0 * ui);
        text_shadow(r, score, vec2(ww - ssz.x - m, m), hex(0xFFE14D), 2.0 * ui);
        if self.combo > 1 {
            let cs = fmt_buf(&mut self.txt, format_args!("COMBO X{}", self.combo));
            let csz = r.measure_text(cs, ui);
            text_shadow(r, cs, vec2(ww - csz.x - m, m + 18.0 * ui), hex(0xFF9F1C), ui);
        }
        let mut py = m + 30.0 * ui;
        for (name, remaining, color) in [
            ("RAPID", self.rapid_t, self.rules.pickups[PickupKind::Rapid as usize].color),
            ("SPREAD", self.spread_t, self.rules.pickups[PickupKind::Spread as usize].color),
        ] {
            if remaining <= 0.0 {
                continue;
            }
            let s = fmt_buf(&mut self.txt, format_args!("{name} {}", remaining.ceil() as i32));
            let sz = r.measure_text(s, ui);
            text_shadow(r, s, vec2(ww - sz.x - m, py), hex(color.0), ui);
            py += 11.0 * ui;
        }

        let wave_text = if left > 0 {
            fmt_buf(&mut self.txt, format_args!("WAVE {}   ENEMIES {left}", self.wave))
        } else {
            fmt_buf(&mut self.txt, format_args!("WAVE {}", self.wave))
        };
        text_center(r, wave_text, m, Color::new(1.0, 1.0, 1.0, 0.9), 1.5 * ui);

        if self.banner_t > 0.0 && self.wave > 0 {
            let a = clampf(self.banner_t / 0.5, 0.0, 1.0);
            let banner = fmt_buf(&mut self.txt, format_args!("WAVE {}", self.wave));
            text_center(r, banner, hh * 0.30, Color::new(0.3, 0.85, 1.0, a), 5.0 * ui);
        }
        if self.toast_t > 0.0 {
            let y = hh * 0.72 - (1.0 - clampf(self.toast_t, 0.0, 1.0)) * 10.0 * ui;
            text_center(r, &self.toast, y, Color::new(1.0, 1.0, 1.0, clampf(self.toast_t * 2.0, 0.0, 1.0)), 2.0 * ui);
        }
        if self.in_intermission && self.wave > 0 && !self.dead {
            text_center(
                r,
                fmt_buf(&mut self.txt, format_args!("WAVE CLEARED  +{}", 50 * self.wave)),
                hh * 0.42,
                hex_a(0x4DFF88, clampf(self.intermission_t, 0.0, 1.0)),
                2.0 * ui,
            );
        }

        if paused {
            r.fill_rect(rect(0.0, 0.0, ww, hh), Color::new(0.0, 0.0, 0.0, 0.45));
            text_center(r, "PAUSED", hh * 0.40, Color::new(1.0, 1.0, 1.0, 1.0), 6.0 * ui);
            let how = if touch_used { "TAP THE PAUSE BUTTON TO RESUME" } else { "P TO RESUME" };
            text_center(r, how, hh * 0.40 + 56.0 * ui, Color::new(1.0, 1.0, 1.0, 0.8), 2.0 * ui);
        }
        if touch_used && !self.dead {
            let ready = 1.0 - clampf(self.dash_cd / t.dash_cooldown, 0.0, 1.0);
            self.touch.draw(r, ui, ready, paused);
        }
    }
}

// ───────────────────────────── game over ─────────────────────────────

struct GameOverScene {
    s: SessionPtr,
    t: f32,
    leaving: bool,
    txt: String,
}

impl GameOverScene {
    fn new(s: SessionPtr) -> Self {
        GameOverScene { s, t: 0.0, leaving: false, txt: String::new() }
    }
}

impl Scene for GameOverScene {
    fn on_enter(&mut self, e: &mut Engine) {
        e.input.set_touch_mouse(true);
        let mut s = self.s.borrow_mut();
        s.prepare(e);
        build_arena(e, &s, false);
    }

    fn on_update(&mut self, e: &mut Engine, dt: f32) {
        self.s.borrow_mut().poll(e);
        self.t += dt;
        e.camera.position = e.camera.bounds.center();
        let autopilot = self.s.borrow().autopilot;
        let input = &e.input;
        let retry = self.t > 0.4
            && (input.action_pressed("confirm") || input.pressed(Key::R) || input.mouse_pressed(MouseButton::Left));
        let to_title = input.action_pressed("title");
        if !self.leaving && (retry || (autopilot && self.t > 1.0)) {
            self.leaving = true;
            e.set_scene(Box::new(PlayScene::new(self.s.clone())));
        } else if !self.leaving && to_title {
            self.leaving = true;
            e.set_scene(Box::new(TitleScene::new(self.s.clone())));
        }
    }

    fn on_render(&mut self, e: &mut Engine) {
        let r = &mut *e.renderer;
        let (ui, w, h) = (ui_scale(r), r.width() as f32, r.height() as f32);
        let s = self.s.borrow();
        r.fill_rect(Rect::new(vec2(0.0, 0.0), vec2(w, h)), Color::new(0.08, 0.01, 0.03, 0.72));
        text_center(r, "GAME OVER", h * 0.20, hex(0xFF4060), 7.0 * ui);
        text_center(
            r,
            fmt_buf(&mut self.txt, format_args!("SCORE {}", s.last_score)),
            h * 0.42,
            hex(0xFFE14D),
            3.0 * ui,
        );
        text_center(
            r,
            fmt_buf(&mut self.txt, format_args!("WAVE {}   KILLS {}", s.last_wave, s.last_kills)),
            h * 0.53,
            Color::new(1.0, 1.0, 1.0, 0.9),
            2.0 * ui,
        );
        text_center(
            r,
            fmt_buf(&mut self.txt, format_args!("BEST {}  (WAVE {})", s.peak_score, s.peak_wave)),
            h * 0.62,
            hex(0xA9B8FF),
            2.0 * ui,
        );
        if self.t % 1.2 < 0.8 {
            text_center(r, "ENTER: RETRY     T: TITLE", h * 0.78, hex(0xFFE14D), 2.0 * ui);
        }
    }
}

// ───────────────────────────── command line ─────────────────────────────

pub struct Arena;

pub struct ArenaOptions {
    /// From `--map`; the arena's own `default.map` when there is none.
    map_rows: Option<Vec<String>>,
    data: Option<String>,
    difficulty: i64,
    skip_title: bool,
    expect_wave: i64,
    expect_score: i64,
    /// Recreated by `make_scene`, so every headless run starts from scratch.
    session: RefCell<Option<SessionPtr>>,
}

impl Default for ArenaOptions {
    fn default() -> Self {
        ArenaOptions {
            map_rows: None,
            data: None,
            difficulty: 100,
            skip_title: false,
            expect_wave: -1,
            expect_score: -1,
            session: RefCell::new(None),
        }
    }
}

impl Game for Arena {
    type Options = ArenaOptions;
    const BINARY: &'static str = "prism_arena";
    const TITLE: &'static str = "Prism Arena";
    const TAG: &'static str = "arena";
    const DEFAULT_FRAMES: i32 = 3600;

    fn register_dump(dump: &mut DumpRegistry) {
        dump.register::<Enemy>("Enemy");
        dump.register::<Bullet>("Bullet");
        dump.register::<Pickup>("Pickup");
        dump.register::<SpawnWarning>("SpawnWarning");
    }

    fn add_options(cli: &mut GameCli<ArenaOptions>) {
        cli.custom("--map", 1, "FILE", "load a custom arena ('#' wall, '.' floor, 'P' start, 'S' spawn)", |o, a| {
            let rows = load_map(&a[0]).map_err(|e| e.to_string())?;
            // validate now, so a bad map is a usage error rather than a mid-run failure
            parse_map_in(&a[0], &rows).map_err(|e| e.to_string())?;
            o.map_rows = Some(rows);
            Ok(())
        });
        cli.text(
            "--data",
            "DIR|FILE.pak",
            "read the game's files from a folder (edits show while it runs) or a .pak",
            |o, d| {
                o.data = Some(d);
            },
        );
        cli.integer("--difficulty", "PCT", "enemy count/health scaling in percent (default 100)", 25..=400, |o, v| {
            o.difficulty = v
        });
        cli.flag("--no-title", "start straight in the arena", |o| o.skip_title = true);
        cli.integer("--expect-wave", "N", "exit with status 2 unless wave N was reached", 0..=100_000, |o, v| {
            o.expect_wave = v
        });
        cli.integer(
            "--expect-score",
            "N",
            "exit with status 2 unless the best score is at least N",
            0..=2_000_000_000,
            |o, v| o.expect_score = v,
        );
    }

    fn configure(cfg: &mut EngineConfig, _: &CommonOptions, _: &ArenaOptions) {
        cfg.physics.gravity = Vec2::ZERO; // every scene of this game starts with no gravity
        cfg.camera_follow_lambda = 9.0;
        cfg.clear_color = Color::from_hex(0x0B0E17);
    }

    fn make_scene(common: &CommonOptions, o: &ArenaOptions) -> Result<Box<dyn Scene>, String> {
        let mut content = Content::new();
        content.set_source(source::open(o.data.as_deref(), FILES).map_err(|e| e.to_string())?);
        let rules = Rules::parse("arena.balance", &content.read_text("arena.balance").map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        content.watch("arena.balance"); // an edit while the game runs applies from the next run
        let map = match &o.map_rows {
            Some(rows) => parse_map(rows).map_err(|err| format!("invalid map: {err}"))?,
            None => {
                let text = content.read_text("default.map").map_err(|e| e.to_string())?;
                let rows: Vec<&str> = text.lines().collect();
                parse_map_in("default.map", &rows).map_err(|e| e.to_string())?
            }
        };
        let session = Rc::new(RefCell::new(Session {
            map,
            rules: Rc::new(rules),
            difficulty: o.difficulty as f32 / 100.0,
            seed: common.seed,
            autopilot: common.autopilot,
            art: Art::default(),
            sfx: Sfx::default(),
            content,
            player_sheet: Animator::default(),
            enemy_anim: Animator::default(),
            pickup_anim: Animator::default(),
            ready: false,
            failed: false,
            runs: 0,
            peak_score: 0,
            peak_wave: 0,
            last_score: 0,
            last_wave: 0,
            last_kills: 0,
            total_kills: 0,
        }));
        *o.session.borrow_mut() = Some(session.clone());
        Ok(if o.skip_title { Box::new(PlayScene::new(session)) } else { Box::new(TitleScene::new(session)) })
    }

    fn summary(_: &Engine, o: &ArenaOptions) -> String {
        o.session.borrow().as_ref().map_or_else(String::new, |s| {
            let s = s.borrow();
            format!("wave {}, best score {}, runs {}, kills {}", s.peak_wave, s.peak_score, s.runs, s.total_kills)
        })
    }

    fn check(_: &Engine, o: &ArenaOptions) -> i32 {
        if o.session.borrow().as_ref().is_some_and(|s| s.borrow().failed) {
            return 2; // a mistake in the data files, already printed
        }
        let (wave, score) = o.session.borrow().as_ref().map_or((0, 0), |s| {
            let s = s.borrow();
            (s.peak_wave, s.peak_score)
        });
        if o.expect_wave >= 0 && i64::from(wave) < o.expect_wave {
            eprintln!("[arena] expected to reach wave {}, reached {wave}", o.expect_wave);
            return 1;
        }
        if o.expect_score >= 0 && i64::from(score) < o.expect_score {
            eprintln!("[arena] expected a best score of at least {}, got {score}", o.expect_score);
            return 1;
        }
        0
    }
}
