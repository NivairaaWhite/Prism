//! The engine: ties the subsystems together and runs the main loop.
//!
//! Frame structure ([`Engine::step`]):
//! 1. poll window events / apply scripted input;
//! 2. zero or more fixed steps (default 60 Hz): `Scene::on_fixed_update` -> physics -> physics
//!    events -> lifetimes;
//! 3. `Scene::on_update(dt)` (variable rate: put input handling and camera logic here);
//! 4. animations, particles, camera;
//! 5. audio: the mixer renders this frame's share of sound ([`Engine::audio`]);
//! 6. render (sprites are interpolated between the last two fixed steps).
//!
//! `Engine::step(0.0)` advances exactly one fixed step per frame, which makes runs fully
//! deterministic: the basis for the headless tests and replays.
//!
//! # Ownership model
//!
//! Game logic lives in [`Scene`]s. A scene callback receives `&mut Engine`, whose subsystems are
//! public fields (`world`, `physics`, `input`, `camera`, `particles`, `rng`, `renderer`), so a
//! callback can borrow several of them at once. While a scene callback runs, the scene itself is
//! detached from the engine (so `engine.scene::<T>()` is `None` inside it) and `set_scene` only
//! queues the switch.
//!
//! # Scene lifecycle
//!
//! `set_scene()` takes effect at the start of the next step. By default every scene starts from a
//! clean slate ([`EngineConfig::reset_world_on_scene_change`]): the previous scene's entities,
//! particles, camera state and physics settings are discarded, sounds that are playing are stopped (the loaded
//! ones stay), and `time_scale` and `paused` go back to normal. The very first scene does not trigger a reset: whatever the host set up beforehand is kept.

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::fmt::Write as _;
use std::time::Instant;

use crate::animation::update_animations;
use crate::audio::{Audio, PlayParams, SoundId, VoiceId};
use crate::camera::Camera2D;
use crate::components::{BodyType, CameraTarget, Collider, Lifetime, RigidBody, Shape, Sprite, Transform, Velocity};
use crate::dump::DumpRegistry;
use crate::ecs::{Entity, World};
use crate::gamepad::PadSource;
use crate::hash::StateHasher;
use crate::image::Image;
use crate::input::{Input, InputEvent, Key};
use crate::json::JsonWriter;
use crate::pacing::Pacer;
use crate::particles::ParticleSystem;
use crate::physics::{Physics, PhysicsConfig, PhysicsEvent};
use crate::quality::{QualityConfig, QualityGovernor};
use crate::renderer::{Backend, Renderer, RendererError, SpriteInstance, create_renderer};
use crate::stats::FrameStats;
use crate::tilemap::Tilemap;
use crate::types::{Color, Rect, Rng, TextureId, Vec2, clampf, maxf, vec2};

const MAX_DIMENSION: i32 = 16384;

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub title: String,
    pub width: i32,
    pub height: i32,
    /// `Auto`: a window if the `window` feature is compiled in, else headless software.
    pub backend: Backend,
    pub vsync: bool,
    pub fixed_hz: f32,
    /// Clamp for long frames (spiral-of-death protection).
    pub max_frame_dt: f32,
    pub max_steps_per_frame: u32,
    /// `run()` sleeps to this rate when `> 0` and vsync is off.
    pub target_fps: f32,
    pub quit_on_escape: bool,
    pub seed: u64,
    pub clear_color: Color,
    /// Smoothing for `CameraTarget` following; `0` disables.
    pub camera_follow_lambda: f32,
    /// Quality ladder (see [`crate::quality`]): lowers render scale / particle count when frames run
    /// long and restores them when there is headroom. Draw-only: never affects the simulation or its hash.
    pub adaptive_quality: bool,
    /// The frame rate to hold.
    pub quality_target_fps: f32,
    /// Physics settings every scene starts with (restored by `reset_world()`). A scene may change
    /// `engine.physics.config` in `on_enter`; the change lasts until that scene exits.
    pub physics: PhysicsConfig,
    /// `true`: a scene change calls `reset_world()`. `false`: the world and camera persist across
    /// scenes (the scene cleans up itself).
    pub reset_world_on_scene_change: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            title: "Prism".to_owned(),
            width: 1280,
            height: 720,
            backend: Backend::Auto,
            vsync: true,
            fixed_hz: 60.0,
            max_frame_dt: 0.1,
            max_steps_per_frame: 8,
            target_fps: 0.0,
            quit_on_escape: true,
            seed: 1,
            clear_color: Color::from_hex(0x12121C),
            camera_follow_lambda: 6.0,
            adaptive_quality: false,
            quality_target_fps: 60.0,
            physics: PhysicsConfig::default(),
            reset_world_on_scene_change: true,
        }
    }
}

/// Why an [`Engine`] could not be created.
#[derive(Debug)]
pub enum EngineError {
    /// The configuration cannot work; the message names the problem.
    InvalidConfig(String),
    /// The renderer could not be created (no display, backend not compiled in...).
    Renderer(RendererError),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::InvalidConfig(m) => f.write_str(m),
            EngineError::Renderer(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for EngineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            EngineError::Renderer(e) => Some(e),
            EngineError::InvalidConfig(_) => None,
        }
    }
}

impl From<RendererError> for EngineError {
    fn from(e: RendererError) -> Self {
        EngineError::Renderer(e)
    }
}

/// Rejects what cannot work (with a message that names the problem) and repairs what merely makes
/// no sense, before any subsystem is built from it.
fn validated(mut c: EngineConfig) -> Result<EngineConfig, EngineError> {
    if c.width < 1 || c.height < 1 || c.width > MAX_DIMENSION || c.height > MAX_DIMENSION {
        return Err(EngineError::InvalidConfig(format!(
            "EngineConfig: width/height must be in 1..{MAX_DIMENSION} (got {}x{})",
            c.width, c.height
        )));
    }
    if !c.fixed_hz.is_finite() || c.fixed_hz < 1.0 {
        c.fixed_hz = 60.0;
    }
    if !c.max_frame_dt.is_finite() || c.max_frame_dt <= 0.0 {
        c.max_frame_dt = 0.1;
    }
    c.max_steps_per_frame = c.max_steps_per_frame.max(1);
    if !c.quality_target_fps.is_finite() || c.quality_target_fps < 10.0 {
        c.quality_target_fps = 60.0;
    }
    c.quality_target_fps = c.quality_target_fps.min(1000.0);
    Ok(c)
}

/// Game logic. All callbacks are optional.
pub trait Scene: Any {
    fn on_enter(&mut self, _e: &mut Engine) {}
    fn on_exit(&mut self, _e: &mut Engine) {}
    fn on_fixed_update(&mut self, _e: &mut Engine, _dt: f32) {}
    /// Variable rate, with the *unscaled* frame time.
    fn on_update(&mut self, _e: &mut Engine, _dt: f32) {}
    /// A physics event from the step that just ran: new contacts, trigger enter/exit, repaired
    /// non-finite state. Delivered in that order, before lifetimes expire, so handlers may freely
    /// create and destroy entities.
    fn on_physics_event(&mut self, _e: &mut Engine, _event: &PhysicsEvent) {}
    /// HUD / overlays, drawn in screen space through `e.renderer`.
    fn on_render(&mut self, _e: &mut Engine) {}
    /// Feeds the scene's own simulation state (timers, score, RNG, ...) into [`Engine::state_hash`].
    /// Components are better registered with `engine.world.track::<T>()`; this is for plain fields.
    fn on_hash(&self, _e: &Engine, _h: &mut StateHasher) {}
    /// Adds the scene's own facts (score, wave, timers, ...) to [`Engine::dump_state`]. Called with `w` inside an
    /// open JSON object: write fields with `w.field_*`. Must not change the scene.
    fn on_dump(&self, _e: &Engine, _w: &mut JsonWriter) {}
}

impl dyn Scene {
    /// The concrete scene, if it is a `T`.
    pub fn downcast_ref<T: Scene>(&self) -> Option<&T> {
        (self as &dyn Any).downcast_ref()
    }
    pub fn downcast_mut<T: Scene>(&mut self) -> Option<&mut T> {
        (self as &mut dyn Any).downcast_mut()
    }
}

/// A scripted key event, for headless runs and replays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScriptedKey {
    pub frame: u64,
    pub key: Key,
    pub down: bool,
}

/// A scripted input event of any kind (a key, a gamepad button or axis, ...), for headless runs and replays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScriptedInput {
    pub frame: u64,
    pub event: InputEvent,
}

impl From<ScriptedKey> for ScriptedInput {
    fn from(k: ScriptedKey) -> ScriptedInput {
        ScriptedInput { frame: k.frame, event: InputEvent::Key { key: k.key, down: k.down } }
    }
}

struct DrawItem {
    z: i32,
    index: u32,
    tilemap: bool,
    entity: Entity,
}

/// Milliseconds of real work in a frame: its total minus time the renderer spent waiting on purpose.
fn work_time_ms(total_ms: f64, waited_ms: f64) -> f64 {
    (total_ms - waited_ms.max(0.0)).max(0.0)
}

pub struct Engine {
    pub world: World,
    pub physics: Physics,
    pub input: Input,
    pub camera: Camera2D,
    pub particles: ParticleSystem,
    pub rng: Rng,
    pub renderer: Box<dyn Renderer>,
    /// Sound: a bank of named sounds and a mixer, advanced once per frame by the frame's *real* time, so music and
    /// menu sounds keep playing while `paused` or in slow motion. Presentation only: never hashed, never read by the
    /// simulation (`docs/AUDIO.md`).
    pub audio: Audio,

    /// Simulation speed multiplier (0 = frozen, 0.25 = slow motion, 2 = fast-forward) and a pause
    /// switch. They scale fixed steps, animation, particles and the camera; `Scene::on_update`
    /// still runs every frame with the *unscaled* frame time, so menus and unpausing keep working.
    /// Both stay deterministic: `step(0.0)` with a given scale always produces the same run.
    pub time_scale: f32,
    pub paused: bool,
    /// F1: stats overlay.
    pub debug_overlay: bool,
    /// F2: collider outlines + contacts.
    pub debug_colliders: bool,
    /// Which component types [`Engine::dump_state`] shows. Starts with the engine's own components; a game adds its
    /// own with `engine.dump.register::<T>("Name")`.
    pub dump: DumpRegistry,

    config: EngineConfig,
    scene: Option<Box<dyn Scene>>,
    pending_scene: Option<Option<Box<dyn Scene>>>,
    texture_cache: HashMap<String, TextureId>,
    draw_items: Vec<DrawItem>,
    sprite_batch: Vec<SpriteInstance>,
    script: Vec<ScriptedInput>,
    script_pos: usize,
    pad_source: Option<Box<dyn PadSource>>,
    screenshot_path: Option<String>,

    fixed_dt: f64,
    acc: f64,
    alpha: f32,
    sim_time: f64,
    frame: u64,
    fixed_steps: u64,
    quit: bool,
    camera_initialized: bool,

    fps: f32,
    fps_timer: f64,
    fps_frames: u32,
    last_wall: Option<Instant>,
    quality: QualityGovernor,
    base_particle_capacity: usize,
    frame_stats: FrameStats,
    /// Scratch buffers reused every step so the steady-state frame does not allocate.
    physics_events: Vec<PhysicsEvent>,
    expired: Vec<Entity>,
    title_buf: String,
}

impl Engine {
    /// # Errors
    /// [`EngineError::InvalidConfig`] for an impossible configuration, [`EngineError::Renderer`] if
    /// the renderer cannot be created.
    pub fn new(cfg: EngineConfig) -> Result<Engine, EngineError> {
        let config = validated(cfg)?;
        let renderer = create_renderer(config.backend, &config.title, config.width, config.height, config.vsync)?;
        let mut camera = Camera2D::default();
        camera.viewport = vec2(renderer.width() as f32, renderer.height() as f32);
        let particles = ParticleSystem::new(4096, config.seed.wrapping_mul(7919).wrapping_add(1));
        let mut quality = QualityGovernor::default();
        if config.adaptive_quality {
            quality.configure(QualityConfig {
                enabled: true,
                budget_ms: 1000.0 / f64::from(config.quality_target_fps),
                ..Default::default()
            });
        }
        let mut engine = Engine {
            world: World::new(),
            physics: Physics::new(config.physics),
            input: Input::default(),
            camera,
            base_particle_capacity: particles.capacity(),
            particles,
            rng: Rng::new(config.seed),
            renderer,
            audio: Audio::new(),
            time_scale: 1.0,
            paused: false,
            debug_overlay: false,
            debug_colliders: false,
            dump: DumpRegistry::engine_defaults(),
            fixed_dt: 1.0 / f64::from(config.fixed_hz),
            scene: None,
            pending_scene: None,
            texture_cache: HashMap::new(),
            draw_items: Vec::new(),
            sprite_batch: Vec::new(),
            script: Vec::new(),
            script_pos: 0,
            pad_source: None,
            screenshot_path: None,
            acc: 0.0,
            alpha: 0.0,
            sim_time: 0.0,
            frame: 0,
            fixed_steps: 0,
            quit: false,
            camera_initialized: false,
            fps: 0.0,
            fps_timer: 0.0,
            fps_frames: 0,
            last_wall: None,
            frame_stats: FrameStats::new(),
            physics_events: Vec::new(),
            expired: Vec::new(),
            title_buf: String::new(),
            quality,
            config,
        };
        engine.register_builtin_hashes();
        eprintln!(
            "[Prism] engine up: {}x{}, backend={}, fixed={:.0} Hz",
            engine.renderer.width(),
            engine.renderer.height(),
            engine.renderer.name(),
            1.0 / engine.fixed_dt
        );
        Ok(engine)
    }

    /// The engine's own components, in a fixed registration order (part of the hash).
    fn register_builtin_hashes(&mut self) {
        let w = &mut self.world;
        w.track::<Transform>(|t, h| {
            h.add_vec2(t.position);
            h.add_float(t.rotation);
            h.add_vec2(t.scale);
            h.add_vec2(t.prev_position);
        });
        w.track::<Velocity>(|v, h| {
            h.add_vec2(v.linear);
            h.add_float(v.angular);
        });
        w.track::<Collider>(|c, h| {
            h.add_u32(c.shape as u32);
            h.add_vec2(c.half_extents);
            h.add_float(c.radius);
            h.add_vec2(c.offset);
            h.add_u32(u32::from(c.is_trigger) | (u32::from(c.one_way) << 1));
            h.add_u32(c.layer);
            h.add_u32(c.mask);
        });
        w.track::<RigidBody>(|b, h| {
            h.add_u32(b.body_type as u32);
            h.add_float(b.mass);
            h.add_float(b.gravity_scale);
            h.add_float(b.friction);
            h.add_float(b.restitution);
            h.add_float(b.linear_damping);
            h.add_float(b.ignore_one_way_timer);
            h.add_u32(
                u32::from(b.on_ground)
                    | (u32::from(b.on_ceiling) << 1)
                    | (u32::from(b.on_wall_left) << 2)
                    | (u32::from(b.on_wall_right) << 3),
            );
            h.add_u64(b.ground_entity.pack());
            h.add_vec2(b.ground_velocity);
        });
        w.track::<Lifetime>(|l, h| h.add_float(l.remaining));
        w.track::<Tilemap>(|t, h| t.hash_into(h));
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    // ---- textures ----

    /// A [`Ui`](crate::ui::Ui) drawing on this engine's renderer and reading its input; call it from `Scene::on_render`.
    pub fn ui(&mut self, at: Vec2) -> crate::ui::Ui<'_> {
        crate::ui::Ui::new(self.renderer.as_mut(), &self.input, at)
    }

    pub fn add_texture(&mut self, img: &Image) -> TextureId {
        self.renderer.create_texture(img)
    }

    /// Create-once texture lookup: `make` runs only the first time `key` is requested, so scenes can
    /// be re-entered any number of times without uploading (and leaking) duplicates.
    pub fn cached_texture(&mut self, key: &str, make: impl FnOnce() -> Image) -> TextureId {
        if let Some(&id) = self.texture_cache.get(key) {
            return id;
        }
        let id = self.renderer.create_texture(&make());
        if id != 0 {
            self.texture_cache.insert(key.to_owned(), id); // a failed upload is retried next time
        }
        id
    }

    // ---- threads ----

    /// Worker threads for the parts of a frame that can use them (the rasteriser and the physics broadphase);
    /// `0` = automatic, `1` = everything inline. Never changes a result: the simulation state hash and the pixels are
    /// bit-identical at every thread count.
    pub fn set_thread_count(&mut self, threads: usize) {
        self.renderer.set_thread_count(threads);
        self.physics.set_thread_count(threads);
    }

    /// Where real controllers come from, from now on (see [`PadSource`]). A windowed game gets one from the harness;
    /// a headless engine has none unless a test sets one.
    pub fn set_pad_source(&mut self, source: Box<dyn PadSource>) {
        self.pad_source = Some(source);
    }

    // ---- scenes ----

    /// Queues a scene switch; it takes effect at the start of the next step.
    pub fn set_scene(&mut self, scene: Box<dyn Scene>) {
        self.pending_scene = Some(Some(scene));
    }

    /// Queues leaving the current scene without entering another.
    pub fn clear_scene(&mut self) {
        self.pending_scene = Some(None);
    }

    /// The active scene as a `T`. `None` while a scene callback is running (the scene is detached then).
    pub fn scene<T: Scene>(&self) -> Option<&T> {
        self.scene.as_deref()?.downcast_ref()
    }

    /// Destroys all entities and starts the camera, particles and physics settings from scratch.
    /// Scenes can call this to restart themselves. Input bindings, textures, loaded sounds, the RNG
    /// and the simulation clock are kept; sounds that are playing keep playing.
    pub fn reset_world(&mut self) {
        self.world.clear();
        self.particles.clear();
        self.physics.reset();
        self.physics.config = self.config.physics;
        let viewport = self.camera.viewport;
        self.camera = Camera2D::default();
        self.camera.viewport = viewport;
        self.camera_initialized = false;
    }

    /// Runs `f` with the scene detached from the engine, then reattaches it.
    fn with_scene(&mut self, f: impl FnOnce(&mut dyn Scene, &mut Engine)) {
        if let Some(mut scene) = self.scene.take() {
            f(scene.as_mut(), self);
            if self.scene.is_none() {
                self.scene = Some(scene);
            }
        }
    }

    fn apply_scene_change(&mut self) {
        let Some(next) = self.pending_scene.take() else { return };
        let clean = self.config.reset_world_on_scene_change;
        if let Some(mut old) = self.scene.take() {
            // Only a scene that is being left leaves anything behind to clean up. Whatever the host
            // set up before the first scene (entities, camera) belongs to the host.
            old.on_exit(self);
            drop(old);
            if clean {
                self.reset_world();
                self.audio.stop_all(); // a menu must not inherit the level's music
                self.time_scale = 1.0; // a scene that left the game paused or in slow motion must not leak that
                self.paused = false;
            }
        }
        self.scene = next;
        self.with_scene(|s, e| s.on_enter(e));
    }

    // ---- main loop ----

    /// Runs until [`quit`](Self::quit) is called or the window is closed.
    pub fn run(&mut self) {
        self.run_frames(u64::MAX);
    }

    /// Like [`run`](Self::run) but also stops after `frames` more frames. A windowed run that has to
    /// end by itself (a benchmark, a smoke test, `--frames N`) uses this.
    pub fn run_frames(&mut self, frames: u64) {
        let mut last = Instant::now();
        let mut pacer = Pacer::new(f64::from(self.config.target_fps.max(1.0)));
        let paced = self.config.target_fps > 0.0 && (!self.config.vsync || self.renderer.name() == "software");
        let mut left = frames;
        while !self.quit && left > 0 {
            let start = Instant::now();
            let dt = start.duration_since(last).as_secs_f32();
            last = start;
            if !self.step(dt) {
                break;
            }
            left -= 1;
            if paced {
                pacer.wait();
            }
        }
    }

    pub fn quit(&mut self) {
        self.quit = true;
    }

    pub fn quitting(&self) -> bool {
        self.quit
    }

    /// 0 while paused; non-finite values count as 1, negative ones as 0.
    pub fn effective_time_scale(&self) -> f32 {
        if self.paused {
            return 0.0;
        }
        if !self.time_scale.is_finite() {
            return 1.0;
        }
        clampf(self.time_scale, 0.0, 16.0)
    }

    /// One frame. `frame_dt <= 0` (or non-finite) advances exactly one fixed step. Returns `false`
    /// once the engine is quitting.
    pub fn step(&mut self, mut frame_dt: f32) -> bool {
        if self.quit {
            return false;
        }
        let step_started = Instant::now();
        self.apply_scene_change();

        if !frame_dt.is_finite() {
            frame_dt = 0.0; // NaN/inf (a timer bug upstream) must not reach the simulation
        }
        let max_dt = f64::from(self.config.max_frame_dt);
        let real_dt = if frame_dt <= 0.0 {
            self.fixed_dt
        } else if max_dt < f64::from(frame_dt) {
            max_dt
        } else {
            f64::from(frame_dt)
        };
        let dt = real_dt * f64::from(self.effective_time_scale()); // simulated time this frame

        self.input.begin_frame();
        while let Some(ev) = self.script.get(self.script_pos).copied().filter(|ev| ev.frame <= self.frame) {
            self.input.apply(ev.event);
            self.script_pos += 1;
        }
        if !self.renderer.poll_events(&mut self.input) {
            self.quit = true;
        }
        if let Some(pads) = &mut self.pad_source {
            pads.poll(&mut self.input);
        }
        if self.config.quit_on_escape && self.input.pressed(Key::Escape) {
            self.quit = true;
        }
        if self.input.pressed(Key::F1) {
            self.debug_overlay = !self.debug_overlay;
        }
        if self.input.pressed(Key::F2) {
            self.debug_colliders = !self.debug_colliders;
        }

        self.acc += dt;
        let mut steps = 0;
        while self.acc + 1e-9 >= self.fixed_dt && steps < self.config.max_steps_per_frame {
            self.fixed_step();
            self.acc -= self.fixed_dt;
            steps += 1;
        }
        if steps == self.config.max_steps_per_frame && self.acc >= self.fixed_dt {
            self.acc %= self.fixed_dt; // drop the backlog
        }
        if self.acc.is_nan() || self.acc <= 0.0 {
            self.acc = 0.0; // std::max(0.0, acc): keeps +0.0 (the accumulator is hashed by its bits)
        }
        self.alpha = clampf((self.acc / self.fixed_dt) as f32, 0.0, 1.0);

        self.with_scene(|s, e| s.on_update(e, real_dt as f32)); // UI time: unaffected by time_scale/pause
        let fdt = dt as f32;
        update_animations(&mut self.world, fdt);
        self.particles.update(fdt);
        self.update_camera(fdt);
        self.audio.advance(real_dt);

        self.render();
        self.frame += 1;

        // Wall-clock FPS (display only; never feeds the simulation).
        let now = Instant::now();
        let waited_ms = self.renderer.take_pacing_wait_ms();
        if let Some(last) = self.last_wall {
            let elapsed = now.duration_since(last).as_secs_f64();
            self.fps_timer += elapsed;
            self.frame_stats.record(elapsed * 1000.0);
            // The ladder judges the *work* of the frame, not the sleep that pads it to the refresh rate.
            let work_ms = work_time_ms(now.duration_since(step_started).as_secs_f64() * 1000.0, waited_ms);
            if self.quality.config().enabled && self.quality.observe(work_ms) {
                self.apply_quality();
            }
        }
        self.last_wall = Some(now);
        self.fps_frames += 1;
        if self.fps_timer >= 0.5 {
            self.fps = (f64::from(self.fps_frames) / self.fps_timer) as f32;
            self.fps_timer = 0.0;
            self.fps_frames = 0;
            self.title_buf.clear();
            let _ = write!(
                self.title_buf,
                "{} | {} FPS | entities: {}",
                self.config.title,
                self.fps as i32,
                self.world.len()
            );
            self.renderer.set_title(&self.title_buf);
        }
        !self.quit
    }

    fn apply_quality(&mut self) {
        self.renderer.set_render_scale(self.quality.render_scale());
        let cap = (self.base_particle_capacity as f32 * self.quality.particle_fraction()) as usize;
        self.particles.set_capacity(cap.max(16));
        eprintln!(
            "[Prism] quality level {} (render scale {:.2}, particles x{:.2})",
            self.quality.level(),
            self.quality.render_scale(),
            self.quality.particle_fraction()
        );
    }

    fn fixed_step(&mut self) {
        let dt = self.fixed_dt as f32;
        self.world.each::<&mut Transform>(|_, t| t.prev_position = t.position);
        self.with_scene(|s, e| s.on_fixed_update(e, dt));
        let mut events = std::mem::take(&mut self.physics_events);
        self.physics.step_into(&mut self.world, dt, &mut events);
        for ev in &events {
            // A fault is only worth reporting while its entity still exists: an earlier handler may have destroyed it.
            if let PhysicsEvent::Fault(f) = ev
                && !self.world.alive(f.entity)
            {
                continue;
            }
            self.with_scene(|s, e| s.on_physics_event(e, ev));
        }
        self.physics_events = events;
        let mut expired = std::mem::take(&mut self.expired);
        expired.clear();
        self.world.each::<&mut Lifetime>(|e, l| {
            l.remaining -= dt;
            if l.remaining <= 0.0 {
                expired.push(e);
            }
        });
        for &e in &expired {
            self.world.destroy(e);
        }
        self.expired = expired;
        self.sim_time += self.fixed_dt;
        self.fixed_steps += 1;
    }

    fn update_camera(&mut self, dt: f32) {
        if self.config.camera_follow_lambda > 0.0 {
            // the first CameraTarget in dense order wins
            let mut target = None;
            self.world.each_ref::<(&CameraTarget, &Transform)>(|_, (ct, t)| {
                if target.is_none() {
                    target = Some(Vec2::lerp(t.prev_position, t.position, self.alpha) + ct.offset);
                }
            });
            if let Some(p) = target {
                if self.camera_initialized {
                    self.camera.follow(p, self.config.camera_follow_lambda, dt);
                } else {
                    self.camera.snap_to(p);
                    self.camera_initialized = true;
                }
            }
        }
        self.camera.update(dt);
    }

    // ---- state hash ----

    /// 64-bit fingerprint of the whole simulation: entities, tracked components (the engine's own
    /// plus whatever the game registered with `world.track::<T>()`), physics history, the engine
    /// RNG, the simulation clock and the active scene's `on_hash`. Two runs that stay in sync produce
    /// the same value after every fixed step, on every compiler and CPU: the basis for replays,
    /// desync detection and rollback. Presentation state (camera, particles, textures) is excluded.
    pub fn state_hash(&mut self) -> u64 {
        let mut h = StateHasher::new();
        h.add_u64(self.fixed_steps);
        h.add_double(self.sim_time);
        h.add_double(self.acc);
        let rs = self.rng.save();
        h.add_u64(rs.state);
        h.add_u64(rs.inc);
        self.world.hash_into(&mut h);
        self.physics.hash_state(&mut h);
        if let Some(scene) = self.scene.take() {
            scene.on_hash(self, &mut h);
            self.scene = Some(scene);
        }
        h.value()
    }

    /// A readable JSON snapshot of the simulation right now: counters, camera, every live entity with its registered
    /// components ([`Engine::dump`]) and whatever the scene adds in `Scene::on_dump`. Reads only; the state hash is
    /// unchanged by calling it. Same state, same bytes.
    pub fn dump_state(&mut self) -> String {
        let hash = self.state_hash();
        let mut w = JsonWriter::new();
        w.begin_object();
        w.field_u64("format", 1);
        w.field_u64("frames_completed", self.frame);
        w.field_u64("fixed_steps", self.fixed_steps);
        w.field_f64("sim_time", self.sim_time);
        w.field_hex("state_hash", hash);
        w.field_vec2("camera_position", self.camera.position.x, self.camera.position.y);
        w.field_f32("camera_zoom", self.camera.zoom);
        w.field_bool("paused", self.paused);
        self.dump.write_entities(&self.world, &mut w);
        w.key("scene").begin_object();
        if let Some(scene) = self.scene.take() {
            scene.on_dump(self, &mut w);
            self.scene = Some(scene);
        }
        w.end_object();
        w.end_object();
        w.finish()
    }

    /// Fixed steps simulated so far.
    pub fn fixed_steps(&self) -> u64 {
        self.fixed_steps
    }

    /// Frames rendered so far.
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// Simulated seconds.
    pub fn time(&self) -> f64 {
        self.sim_time
    }

    pub fn fixed_dt(&self) -> f32 {
        self.fixed_dt as f32
    }

    /// Wall-clock frames per second (display only).
    pub fn fps(&self) -> f32 {
        self.fps
    }

    /// Wall-clock frame times since the engine started (or the last `clear`). Display and tuning only:
    /// the simulation never reads it.
    pub fn frame_stats(&self) -> &FrameStats {
        &self.frame_stats
    }

    /// Forgets the recorded frame times (to skip warm-up or a loading screen).
    pub fn clear_frame_stats(&mut self) {
        self.frame_stats.clear();
    }

    // ---- debugging / testing ----

    /// Scripted key events for headless runs and replays; events fire at the start of their frame.
    pub fn set_input_script(&mut self, script: Vec<ScriptedKey>) {
        self.set_input_events(script.into_iter().map(ScriptedInput::from).collect());
    }

    /// Scripted input of any kind (keys, gamepads, ...), same rules as [`set_input_script`](Engine::set_input_script).
    pub fn set_input_events(&mut self, mut script: Vec<ScriptedInput>) {
        script.sort_by_key(|k| k.frame); // stable: same-frame events keep their order
        self.script = script;
        self.script_pos = 0;
    }

    /// Saves a PNG during the next render.
    pub fn request_screenshot(&mut self, png_path: &str) {
        self.screenshot_path = Some(png_path.to_owned());
    }

    pub fn capture_frame(&mut self) -> Option<Image> {
        self.renderer.capture()
    }

    // ---- helpers ----

    pub fn screen_to_world(&self, s: Vec2) -> Vec2 {
        self.camera.screen_to_world(s)
    }

    /// Plays `id` as if it happened at world position `at`: panned by where that is on screen (hard left or right at
    /// the edge of the view, never past 70 %), at the volume and pitch in `params` (its `pan` is replaced). Like all
    /// audio this is presentation: it reads the camera and writes nothing the simulation can see.
    pub fn play_sound_at(&mut self, id: SoundId, at: Vec2, params: PlayParams) -> VoiceId {
        let half = maxf(1.0, self.camera.viewport.x * 0.5 / maxf(0.1, self.camera.zoom));
        let pan = clampf((at.x - self.camera.position.x) / half, -1.0, 1.0) * 0.7;
        self.audio.play(id, params.pan(pan))
    }

    pub fn spawn_static_rect(&mut self, pos: Vec2, size: Vec2, color: Color, z: i32) -> Entity {
        let e = self.world.create();
        self.world.insert(e, Transform::new(pos));
        self.world.insert(e, Collider::boxed(size * 0.5));
        self.world.insert(e, RigidBody::fixed(0.6));
        self.world.insert(e, Sprite::colored(color, size, z));
        e
    }

    pub fn spawn_dynamic_rect(&mut self, pos: Vec2, size: Vec2, color: Color, mass: f32) -> Entity {
        let e = self.world.create();
        self.world.insert(e, Transform::new(pos));
        self.world.insert(e, Velocity::default());
        self.world.insert(e, Collider::boxed(size * 0.5));
        self.world.insert(e, RigidBody::dynamic(mass));
        self.world.insert(e, Sprite::colored(color, size, 5));
        e
    }

    // ───────────────────────────── rendering ─────────────────────────────

    fn render(&mut self) {
        self.renderer.begin_frame(self.config.clear_color);
        self.draw_world();
        self.particles.render(self.renderer.as_mut(), &self.camera);
        if self.debug_colliders {
            self.draw_debug_colliders();
        }
        self.with_scene(|s, e| s.on_render(e));
        if self.debug_overlay {
            self.draw_debug_overlay();
        }
        if let Some(path) = self.screenshot_path.take() {
            match self.renderer.capture() {
                Some(img) => match img.save_png(&path) {
                    Ok(()) => eprintln!("[Prism] screenshot saved: {path}"),
                    Err(e) => eprintln!("[Prism] screenshot failed: {path}: {e}"),
                },
                None => eprintln!("[Prism] screenshot failed: {path}: the renderer cannot capture frames"),
            }
        }
        self.renderer.end_frame();
    }

    fn draw_world(&mut self) {
        self.draw_items.clear();
        let items = &mut self.draw_items;
        self.world.each_ref::<(&Sprite, &Transform)>(|e, (s, _)| {
            if s.visible {
                items.push(DrawItem { z: s.z_index, index: e.index, tilemap: false, entity: e });
            }
        });
        self.world.each_ref::<&Tilemap>(|e, t| {
            items.push(DrawItem { z: t.z_index, index: e.index, tilemap: true, entity: e });
        });
        items.sort_by_key(|it| (it.z, it.index, it.tilemap));

        let view = self.camera.visible_rect();
        self.sprite_batch.clear();
        for it in &self.draw_items {
            if it.tilemap {
                if let Some(tm) = self.world.get::<Tilemap>(it.entity) {
                    tm.draw_into(&mut self.sprite_batch, &self.camera);
                }
                continue;
            }
            let (Some(s), Some(t)) = (self.world.get::<Sprite>(it.entity), self.world.get::<Transform>(it.entity))
            else {
                continue;
            };

            let pos = Vec2::lerp(t.prev_position, t.position, self.alpha);
            let size = vec2((s.size.x * t.scale.x).abs(), (s.size.y * t.scale.y).abs());
            let wr = Rect::from_center(pos, size * 0.5);
            if t.rotation == 0.0 {
                if !wr.overlaps(&view) {
                    continue;
                }
            } else {
                // a rotated quad can reach its half-diagonal from the centre
                let reach = size.length() * 0.5;
                if !Rect::from_center(pos, vec2(reach, reach)).overlaps(&view) {
                    continue;
                }
            }

            let mut a = self.camera.world_to_screen(wr.min);
            let b = self.camera.world_to_screen(wr.max);
            let sz = b - a;
            a = vec2(a.x.round(), a.y.round()); // snap the corner so the size stays constant while moving
            let b = a + sz;

            let mut si = SpriteInstance {
                dst: Rect::new(a, b),
                rotation: t.rotation,
                tint: s.color,
                blend: s.blend,
                ..Default::default()
            };
            if s.texture != 0 {
                si.texture = s.texture;
                si.src = s.src;
                si.flip_x = s.flip_x != (t.scale.x < 0.0);
                si.flip_y = s.flip_y != (t.scale.y < 0.0);
            }
            self.sprite_batch.push(si);
        }
        if !self.sprite_batch.is_empty() {
            self.renderer.draw_sprites(&self.sprite_batch);
        }
    }

    fn draw_debug_colliders(&mut self) {
        let (world, cam, r) = (&self.world, &self.camera, self.renderer.as_mut());
        world.each_ref::<(&Collider, &Transform)>(|e, (c, t)| {
            let mut col = Color::from_hex(0x35D07F); // static
            if c.is_trigger {
                col = Color::from_hex(0xFFD23F);
            } else if let Some(rb) = world.get::<RigidBody>(e) {
                match rb.body_type {
                    BodyType::Dynamic => col = Color::from_hex(0x3FD6FF),
                    BodyType::Kinematic => col = Color::from_hex(0xFF9F40),
                    BodyType::Static => {}
                }
            }
            let ctr = cam.world_to_screen(t.position + c.offset);
            if c.shape == Shape::Box {
                let h = c.half_extents * cam.zoom;
                r.draw_rect(Rect::new(ctr - h, ctr + h), col, 1.0);
            } else {
                r.draw_circle(ctr, c.radius * cam.zoom, col, 28);
            }
        });
        for cp in self.physics.debug_contacts() {
            let s = cam.world_to_screen(cp.point);
            let red = Color::from_hex(0xFF4060);
            r.fill_rect(Rect::new(s - vec2(2.0, 2.0), s + vec2(2.0, 2.0)), red);
            r.draw_line(s, s + cp.normal * 10.0, red);
        }
    }

    fn draw_debug_overlay(&mut self) {
        let text = format!(
            "FPS {}\nENTITIES {}\nBODIES {}\nCONTACTS {}\nPARTICLES {}\nBACKEND {}",
            self.fps as i32,
            self.world.len(),
            self.physics.body_count(),
            self.physics.debug_contacts().len(),
            self.particles.alive(),
            self.renderer.name()
        );
        let r = self.renderer.as_mut();
        let sz = r.measure_text(&text, 2.0);
        let x = r.width() as f32 - sz.x - 12.0; // top-right, clear of the game's HUD
        r.fill_rect(Rect::new(vec2(x - 4.0, 4.0), vec2(x + sz.x + 4.0, 12.0 + sz.y)), Color::new(0.0, 0.0, 0.0, 0.55));
        r.draw_text(&text, vec2(x, 8.0), Color::from_hex(0xE8F0FF), 2.0);
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if let Some(mut scene) = self.scene.take() {
            scene.on_exit(self);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::*;
    use crate::animation::{AnimClip, Animator};
    use crate::components::PlayerTag;
    use crate::particles::ParticleBurst;
    use crate::tilemap::TileDef;

    fn soft_cfg(w: i32, h: i32) -> EngineConfig {
        EngineConfig { backend: Backend::Software, width: w, height: h, vsync: false, ..EngineConfig::default() }
    }

    fn engine() -> Engine {
        Engine::new(soft_cfg(320, 180)).expect("software engine")
    }

    #[test]
    fn scripted_pad_events_arrive_on_their_frame_with_the_same_edges_as_keys() {
        use crate::gamepad::{PadAxis, PadButton};
        let mut e = engine();
        e.set_scene(Box::new(CountScene::default()));
        let at = |frame, event| ScriptedInput { frame, event };
        e.set_input_events(vec![
            at(3, InputEvent::PadAxis { pad: 0, axis: PadAxis::LeftX, value: 1.0 }),
            at(2, InputEvent::PadButton { pad: 0, button: PadButton::South, down: true }),
            at(5, InputEvent::PadButton { pad: 0, button: PadButton::South, down: false }),
            at(4, InputEvent::Key { key: Key::D, down: true }),
        ]);
        let mut seen = Vec::new();
        for _ in 0..7 {
            e.step(0.0);
            let i = &e.input;
            seen.push((
                i.pad_down(0, PadButton::South),
                i.pad_pressed(0, PadButton::South),
                i.pad_released(0, PadButton::South),
                i.pad_axis(0, PadAxis::LeftX) > 0.9,
                i.down(Key::D),
            ));
        }
        let (t, f) = (true, false);
        assert_eq!(
            seen,
            [
                (f, f, f, f, f), // frame 0
                (f, f, f, f, f),
                (t, t, f, f, f), // frame 2: the button goes down, the edge lasts one frame
                (t, f, f, t, f), // frame 3: the stick is pushed
                (t, f, f, t, t), // frame 4: a key and a pad in one script
                (f, f, t, t, t), // frame 5: released
                (f, f, f, t, t),
            ]
        );
        // set_input_script is the same thing for keys alone
        let mut e = engine();
        e.set_scene(Box::new(CountScene::default()));
        e.set_input_script(vec![ScriptedKey { frame: 1, key: Key::A, down: true }]);
        e.step(0.0);
        assert!(!e.input.down(Key::A));
        e.step(0.0);
        assert!(e.input.down(Key::A));
    }

    #[test]
    fn scripted_fingers_arrive_on_their_frame_and_the_first_one_is_the_mouse() {
        use crate::input::{MouseButton, TouchPhase};
        let mut e = engine();
        e.set_scene(Box::new(CountScene::default()));
        let at = |frame, id, phase, x: f32, y: f32| ScriptedInput {
            frame,
            event: InputEvent::Touch { id, phase, pos: vec2(x, y) },
        };
        e.set_input_events(vec![
            at(3, 9, TouchPhase::Move, 80.0, 40.0),
            at(2, 9, TouchPhase::Down, 50.0, 40.0),
            at(5, 9, TouchPhase::Up, 80.0, 40.0),
        ]);
        let mut seen = Vec::new();
        for _ in 0..7 {
            e.step(0.0);
            let i = &e.input;
            let t = i.touch(9);
            seen.push((t.map(|t| (t.started, t.ended)), i.mouse_down(MouseButton::Left), i.mouse_pos().x as i32));
        }
        assert_eq!(
            seen,
            [
                (None, false, 0),
                (None, false, 0),
                (Some((true, false)), true, 50), // frame 2: lands, and the mouse button goes down with it
                (Some((false, false)), true, 80), // frame 3: moves, the pointer follows
                (Some((false, false)), true, 80),
                (Some((false, true)), false, 80), // frame 5: lifts, readable for this frame only
                (None, false, 80),
            ]
        );
    }

    fn beep(e: &mut Engine) -> crate::audio::SoundId {
        let s = crate::audio::Sound::from_pcm16(crate::audio::OUT_RATE, 1, vec![8000; 48_000 * 10]).unwrap();
        e.audio.add("beep", s)
    }

    #[test]
    fn every_step_mixes_its_share_of_sound_and_pause_does_not_silence_it() {
        let mut e = engine();
        e.set_scene(Box::new(CountScene::default()));
        let id = beep(&mut e);
        e.audio.play(id, crate::audio::PlayParams::default());
        for _ in 0..60 {
            e.step(0.0);
        }
        assert_eq!(e.audio.stats().frames, 48_000, "step(0.0) is one fixed step: 1/60 s = 800 frames, 60 times");
        e.paused = true;
        e.time_scale = 0.0;
        for _ in 0..60 {
            e.step(0.0);
        }
        assert_eq!(e.audio.stats().frames, 96_000, "audio runs on real time: a paused game keeps its music");
        assert!(e.audio.stats().peak > 0.1);
        // a frame of 20 ms mixes 20 ms, whatever the fixed rate (0.02 as an f32 is a hair short: the missing
        // fraction of a frame is owed to the next one, so nothing is lost)
        e.step(0.02);
        assert!((96_959..=96_960).contains(&e.audio.stats().frames), "{}", e.audio.stats().frames);
    }

    #[test]
    fn a_sound_in_the_world_is_panned_by_where_it_is_on_screen() {
        let mut e = engine(); // 320 wide, camera at the origin, zoom 1: the view spans -160..160
        let id = beep(&mut e);
        let left_of = |e: &mut Engine, x: f32| {
            let mut out = [0.0_f32; 2];
            e.audio.stop_all();
            e.play_sound_at(id, vec2(x, 0.0), PlayParams::default());
            e.audio.mixer().render(&mut out);
            (out[0], out[1])
        };
        let (l, r) = left_of(&mut e, 0.0);
        assert!((l - r).abs() < 1e-6 && l > 0.0, "straight ahead is centred: {l} {r}");
        let (l, r) = left_of(&mut e, -160.0);
        assert!(l > 0.2 && r < 0.1 && l > 3.0 * r, "at the left edge it is mostly left: {l} {r}");
        let (l2, r2) = left_of(&mut e, -10_000.0);
        assert!((l2 - l).abs() < 1e-6 && (r2 - r).abs() < 1e-6, "far away is no harder than the edge");
        e.camera.zoom = 2.0;
        let (l, r) = left_of(&mut e, 80.0); // the right edge of a zoomed-in view
        assert!(r > 3.0 * l, "zoom narrows the view: {l} {r}");
    }

    #[test]
    fn sound_is_not_part_of_the_state_hash_and_a_scene_change_stops_it() {
        let run = |sound: bool| {
            let mut e = engine();
            e.set_scene(Box::new(CountScene::default()));
            let id = beep(&mut e);
            let v = if sound {
                e.audio.play(id, crate::audio::PlayParams::default().music())
            } else {
                crate::audio::VoiceId::NONE
            };
            for _ in 0..30 {
                e.step(0.0);
            }
            (e.state_hash(), e, v)
        };
        let (quiet, ..) = run(false);
        let (loud, mut e, v) = run(true);
        assert_eq!(quiet, loud, "playing a sound cannot change the simulation");
        assert!(e.audio.is_playing(v));
        e.set_scene(Box::new(CountScene::default()));
        e.step(0.0);
        assert!(!e.audio.is_playing(v), "a new scene starts in silence");
        assert!(e.audio.id("beep").is_some(), "but the loaded sounds stay");
    }

    #[derive(Default, Clone, Copy, Debug)]
    struct Counters {
        enter: i32,
        exit: i32,
        fixed: i32,
        update: i32,
        render: i32,
    }

    #[derive(Default)]
    struct CountScene(Rc<RefCell<Counters>>);

    impl Scene for CountScene {
        fn on_enter(&mut self, _: &mut Engine) {
            self.0.borrow_mut().enter += 1;
        }
        fn on_exit(&mut self, _: &mut Engine) {
            self.0.borrow_mut().exit += 1;
        }
        fn on_fixed_update(&mut self, _: &mut Engine, _: f32) {
            self.0.borrow_mut().fixed += 1;
        }
        fn on_update(&mut self, _: &mut Engine, _: f32) {
            self.0.borrow_mut().update += 1;
        }
        fn on_render(&mut self, _: &mut Engine) {
            self.0.borrow_mut().render += 1;
        }
    }

    fn counted(e: &mut Engine) -> Rc<RefCell<Counters>> {
        let c = Rc::new(RefCell::new(Counters::default()));
        e.set_scene(Box::new(CountScene(c.clone())));
        c
    }

    fn animated(e: &mut Engine) -> Entity {
        let s = e.world.create();
        e.world.insert(s, Transform::default());
        e.world.insert(s, Sprite::default());
        let mut an = Animator { columns: 4, frame_w: 8, frame_h: 8, ..Animator::default() };
        an.add_clip(AnimClip::new("a", 0, 3, 8.0, true));
        e.world.insert(s, an);
        s
    }

    fn zero_gravity_body(e: &mut Engine, pos: Vec2, vel: Vec2) -> Entity {
        let m = e.world.create();
        e.world.insert(m, Transform::new(pos));
        e.world.insert(m, Velocity { linear: vel, angular: 0.0 });
        e.world.insert(m, RigidBody { gravity_scale: 0.0, ..RigidBody::dynamic(1.0) });
        m
    }

    // ───────── loop ─────────

    #[test]
    fn fixed_timestep_accounting() {
        let c;
        {
            let mut e = engine();
            c = counted(&mut e);
            for _ in 0..60 {
                e.step(0.0);
            }
            assert_eq!((c.borrow().fixed, c.borrow().update, c.borrow().render), (60, 60, 60));
            assert!((e.time() - 1.0).abs() < 1e-6);

            let before = c.borrow().fixed;
            for _ in 0..120 {
                e.step(1.0 / 120.0); // render at 2x the physics rate
            }
            assert!((c.borrow().fixed - before - 60).abs() <= 1);
            assert_eq!(c.borrow().update, 180);

            let before = c.borrow().fixed;
            e.step(1.0); // a one-second hitch is clamped to max_frame_dt (0.1 s)
            let steps = c.borrow().fixed - before;
            assert!((5..=7).contains(&steps), "{steps}");
        }
        assert_eq!((c.borrow().enter, c.borrow().exit), (1, 1), "dropping the engine exits the scene");

        let cfg = EngineConfig { max_frame_dt: 100.0, ..soft_cfg(320, 180) };
        let steps_cap = cfg.max_steps_per_frame;
        let mut e2 = Engine::new(cfg).unwrap();
        let c2 = counted(&mut e2);
        e2.step(5.0);
        assert_eq!(c2.borrow().fixed as u32, steps_cap, "spiral-of-death protection caps the catch-up");
    }

    #[test]
    fn scene_switching_order() {
        let (a, b);
        {
            let mut e = engine();
            a = counted(&mut e);
            e.step(0.0);
            assert_eq!((a.borrow().enter, a.borrow().exit), (1, 0));
            b = counted(&mut e);
            assert_eq!(a.borrow().exit, 0, "takes effect on the next step, not mid-frame");
            e.step(0.0);
            assert_eq!((a.borrow().exit, b.borrow().enter, b.borrow().update, a.borrow().update), (1, 1, 1, 1));
        }
        assert_eq!(b.borrow().exit, 1);
    }

    #[test]
    fn clear_scene_leaves_without_entering_another() {
        let mut e = engine();
        let c = counted(&mut e);
        e.step(0.0);
        e.clear_scene();
        e.step(0.0);
        assert_eq!(c.borrow().exit, 1);
        assert_eq!(c.borrow().update, 1, "no callbacks reach a scene that was left");
        assert!(e.scene::<CountScene>().is_none());
    }

    #[test]
    fn lifetime_destroys_entities() {
        let mut e = engine();
        let x = e.world.create();
        e.world.insert(x, Lifetime::new(0.5));
        for _ in 0..29 {
            e.step(0.0);
        }
        assert!(e.world.alive(x));
        for _ in 0..3 {
            e.step(0.0);
        }
        assert!(!e.world.alive(x));
    }

    #[test]
    fn quit_stops_the_loop_and_escape_quits() {
        let mut e = engine();
        assert!(e.step(0.0));
        e.quit();
        assert!(e.quitting());
        assert!(!e.step(0.0));

        let mut e = engine();
        e.set_input_script(vec![ScriptedKey { frame: 3, key: Key::Escape, down: true }]);
        let mut frames = 0;
        while e.step(0.0) {
            frames += 1;
            assert!(frames < 10, "Escape must end the run");
        }
        let cfg = EngineConfig { quit_on_escape: false, ..soft_cfg(64, 64) };
        let mut e = Engine::new(cfg).unwrap();
        e.set_input_script(vec![ScriptedKey { frame: 1, key: Key::Escape, down: true }]);
        for _ in 0..5 {
            assert!(e.step(0.0));
        }
    }

    #[test]
    fn invalid_configs_are_rejected_and_nonsense_is_repaired() {
        for (w, h) in [(0, 90), (160, 0), (-5, 10), (100_000, 90)] {
            let err = Engine::new(soft_cfg(w, h)).err().unwrap_or_else(|| panic!("{w}x{h} must be rejected"));
            assert!(matches!(err, EngineError::InvalidConfig(_)));
            assert!(err.to_string().contains("width/height"), "{err}");
        }

        let cfg = EngineConfig { fixed_hz: f32::NAN, max_steps_per_frame: 0, max_frame_dt: -1.0, ..soft_cfg(64, 64) };
        let mut e = Engine::new(cfg).unwrap();
        assert!((f64::from(e.fixed_dt()) - 1.0 / 60.0).abs() < 1e-7);
        let c = counted(&mut e);
        e.step(0.05);
        let fixed = c.borrow().fixed;
        assert!((1..=6).contains(&fixed), "{fixed}");
    }

    #[test]
    fn non_finite_frame_time_acts_like_step_zero() {
        let mut e = engine();
        let s = animated(&mut e);
        for dt in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -3.0] {
            e.step(dt);
        }
        assert_eq!(e.frame(), 4);
        assert!((e.time() - 4.0 / 60.0).abs() < 1e-6, "exactly one fixed step per bad value");
        assert!(e.world.get::<Animator>(s).unwrap().time.is_finite());
        assert!(e.camera.position.x.is_finite());
    }

    #[test]
    fn time_scale_and_pause() {
        let mut e = engine();
        let c = counted(&mut e);
        let s = animated(&mut e);

        e.time_scale = 0.5;
        for _ in 0..120 {
            e.step(0.0);
        }
        assert!((c.borrow().fixed - 60).abs() <= 1, "half speed: half the fixed steps");
        assert_eq!(c.borrow().update, 120, "on_update still runs every frame");
        assert!((e.time() - 1.0).abs() < 0.02);

        e.time_scale = 2.0;
        let before = c.borrow().fixed;
        for _ in 0..30 {
            e.step(0.0);
        }
        assert!((c.borrow().fixed - before - 60).abs() <= 1);

        e.time_scale = 1.0;
        e.paused = true;
        let t0 = e.time();
        let anim_t = e.world.get::<Animator>(s).unwrap().time;
        let before = c.borrow().fixed;
        let upd = c.borrow().update;
        for _ in 0..40 {
            e.step(0.0);
        }
        assert_eq!(c.borrow().fixed, before);
        assert_eq!(e.time(), t0, "frozen simulation");
        assert_eq!((c.borrow().update, c.borrow().render), (upd + 40, 120 + 30 + 40), "UI and rendering carry on");
        assert_eq!(e.world.get::<Animator>(s).unwrap().time, anim_t, "animation is frozen too");

        e.paused = false;
        e.time_scale = f32::NAN; // garbage counts as normal speed
        e.step(0.0);
        assert_eq!(c.borrow().fixed, before + 1);
        e.time_scale = -3.0; // negative counts as frozen
        e.step(0.0);
        assert_eq!(c.borrow().fixed, before + 1);
        e.time_scale = 1e9; // absurd values are clamped
        assert_eq!(e.effective_time_scale(), 16.0);
    }

    #[test]
    fn time_scale_is_deterministic() {
        // Mid-fall (frame 30) the scale matters.
        let run = |scale: f32| {
            let mut e = Engine::new(soft_cfg(160, 90)).unwrap();
            e.camera.snap_to(vec2(0.0, 40.0));
            e.spawn_static_rect(vec2(0.0, 160.0), vec2(800.0, 40.0), Color::from_hex(0x445566), -5);
            let b = e.spawn_dynamic_rect(vec2(0.0, -40.0), vec2(20.0, 20.0), Color::from_hex(0xFF8844), 1.0);
            e.time_scale = scale;
            for _ in 0..30 {
                e.step(0.0);
            }
            let img = e.capture_frame().unwrap();
            (img.hash(), e.world.get::<Transform>(b).unwrap().position.y, e.time())
        };
        let (a, b, c) = (run(0.5), run(0.5), run(1.0));
        assert_eq!((a.0, a.1), (b.0, b.1), "same scale gives a bit-identical run");
        assert_ne!(a.0, c.0, "a different scale gives a genuinely different run");
        assert!((a.2 - 0.25).abs() < 0.02 && (c.2 - 0.5).abs() < 0.02);
        assert!(a.1 < c.1 - 20.0, "the half-speed box has fallen far less");
    }

    // ───────── rendering ─────────

    #[test]
    fn renders_sprites_tiles_and_text() {
        let cfg = EngineConfig { clear_color: Color::new(0.0, 0.0, 0.0, 1.0), ..soft_cfg(320, 180) };
        let mut e = Engine::new(cfg).unwrap();
        let s = e.world.create();
        e.world.insert(s, Transform::new(vec2(0.0, 0.0)));
        e.world.insert(s, Sprite::colored(Color::new(1.0, 0.0, 0.0, 1.0), vec2(20.0, 20.0), 1));

        let green = TileDef { color: Color::new(0.0, 1.0, 0.0, 1.0), ..TileDef::default() };
        let t = e.world.create();
        e.world.insert(t, Tilemap::from_ascii(&["##", "##"], 16.0, vec2(-32.0, -32.0), &[('#', green)])); // covers (-32..0, -32..0)
        e.step(0.0);
        let px = |e: &mut Engine, x, y| e.capture_frame().unwrap().get_pixel(x, y);
        assert_eq!(px(&mut e, 160, 90), 0xFF0000FF, "sprite at the camera centre");
        assert_eq!(px(&mut e, 100, 30), 0x000000FF, "empty space");
        assert_eq!(px(&mut e, 140, 70), 0x00FF00FF, "inside the tilemap, outside the sprite");
        assert_eq!((px(&mut e, 129, 59), px(&mut e, 127, 59)), (0x00FF00FF, 0x000000FF), "the tile edge lands exactly");

        // z-order: lowering the sprite puts the tile on top, raising it puts the sprite on top.
        e.world.get_mut::<Sprite>(s).unwrap().z_index = -20;
        e.step(0.0);
        assert_eq!(px(&mut e, 155, 85), 0x00FF00FF);
        e.world.get_mut::<Sprite>(s).unwrap().z_index = 5;
        e.step(0.0);
        assert_eq!(px(&mut e, 155, 85), 0xFF0000FF);

        // HUD text through Scene::on_render
        struct Hud;
        impl Scene for Hud {
            fn on_render(&mut self, e: &mut Engine) {
                e.renderer.draw_text("SCORE 123", vec2(200.0, 150.0), Color::WHITE, 1.0);
            }
        }
        e.set_scene(Box::new(Hud));
        e.step(0.0);
        let img = e.capture_frame().unwrap();
        let lit = (150..158)
            .flat_map(|y| (200..260).map(move |x| (x, y)))
            .filter(|&(x, y)| img.get_pixel(x, y) == 0xFFFFFFFF)
            .count();
        assert!(lit > 40, "{lit}");
    }

    #[test]
    fn animated_textured_sprite() {
        let cfg = EngineConfig { clear_color: Color::new(0.0, 0.0, 0.0, 1.0), ..soft_cfg(320, 180) };
        let mut e = Engine::new(cfg).unwrap();
        let mut sheet = Image::new(16, 8, 0);
        sheet.fill_rect(0, 0, 8, 8, 0x0000FFFF); // frame 0: blue
        sheet.fill_rect(8, 0, 8, 8, 0xFFFF00FF); // frame 1: yellow
        let s = e.world.create();
        e.world.insert(s, Transform::new(vec2(0.0, 0.0)));
        let tex = e.add_texture(&sheet);
        e.world.insert(s, Sprite { texture: tex, ..Sprite::colored(Color::WHITE, vec2(16.0, 16.0), 1) });
        let mut an = Animator { columns: 2, frame_w: 8, frame_h: 8, ..Animator::default() };
        an.add_clip(AnimClip::new("blink", 0, 1, 10.0, true));
        e.world.insert(s, an);

        e.step(0.0);
        assert_eq!(e.capture_frame().unwrap().get_pixel(160, 90), 0x0000FFFF);
        for _ in 0..7 {
            e.step(0.0); // t = 0.117 s -> frame 1
        }
        assert_eq!(e.capture_frame().unwrap().get_pixel(160, 90), 0xFFFF00FF);
        e.world.get_mut::<Sprite>(s).unwrap().flip_x = true; // flipping must not change a uniform frame
        e.step(0.0);
        assert_ne!(e.capture_frame().unwrap().get_pixel(160, 90), 0x000000FF);
    }

    #[test]
    fn sprites_are_interpolated_between_fixed_steps() {
        let cfg = EngineConfig { clear_color: Color::new(0.0, 0.0, 0.0, 1.0), ..soft_cfg(320, 180) };
        let mut e = Engine::new(cfg).unwrap();
        let m = zero_gravity_body(&mut e, vec2(0.0, 0.0), vec2(600.0, 0.0));
        e.world.insert(m, Sprite::colored(Color::new(1.0, 0.0, 0.0, 1.0), vec2(4.0, 4.0), 1));

        e.step(1.0 / 120.0); // no fixed step yet
        e.step(1.0 / 120.0); // first fixed step: 0 -> 10, alpha ~ 0
        e.step(1.0 / 120.0); // halfway through the next interval -> drawn at ~5
        let t = *e.world.get::<Transform>(m).unwrap();
        assert!((t.position.x - 10.0).abs() < 1e-3 && t.prev_position.x.abs() < 1e-3);
        let img = e.capture_frame().unwrap();
        assert_eq!(img.get_pixel(165, 90), 0xFF0000FF, "x = 160 + 5");
        assert_eq!(img.get_pixel(172, 90), 0x000000FF, "not at the raw simulation position (170)");
        assert_eq!(img.get_pixel(155, 90), 0x000000FF);
    }

    #[test]
    fn camera_follows_a_target_with_the_expected_lag() {
        let mut e = engine();
        let t = zero_gravity_body(&mut e, vec2(0.0, 0.0), vec2(300.0, 0.0));
        e.world.insert(t, CameraTarget::default());
        for _ in 0..240 {
            e.step(0.0); // 4 s at 300 px/s
        }
        let lag = e.world.get::<Transform>(t).unwrap().position.x - e.camera.position.x;
        assert!(
            (lag - 300.0 / e.config().camera_follow_lambda).abs() < 12.0,
            "steady-state lag = v / lambda, got {lag}"
        );
        assert!(e.camera.position.x > 1000.0);
    }

    fn headless_game(seed: u64, press_keys: bool) -> u64 {
        let mut e = Engine::new(EngineConfig { seed, ..soft_cfg(240, 135) }).unwrap();
        e.camera.snap_to(vec2(0.0, 100.0));
        e.spawn_static_rect(vec2(0.0, 160.0), vec2(800.0, 40.0), Color::from_hex(0x445566), -5);
        for _ in 0..12 {
            let x = e.rng.range(-100.0, 100.0);
            let y = e.rng.range(-200.0, 0.0);
            e.spawn_dynamic_rect(vec2(x, y), vec2(14.0, 14.0), Color::from_hex(0xFF8844), 1.0);
        }
        struct S;
        impl Scene for S {
            fn on_update(&mut self, e: &mut Engine, _: f32) {
                if e.frame() == 80 {
                    e.particles.emit(&ParticleBurst {
                        position: vec2(0.0, 100.0),
                        count: 30,
                        ..ParticleBurst::default()
                    });
                    e.camera.add_trauma(0.8);
                }
                if e.input.down(Key::D) {
                    e.camera.position.x += 1.0;
                }
            }
        }
        e.set_scene(Box::new(S));
        if press_keys {
            e.set_input_script(vec![
                ScriptedKey { frame: 10, key: Key::D, down: true },
                ScriptedKey { frame: 50, key: Key::D, down: false },
            ]);
        }
        for _ in 0..90 {
            e.step(0.0);
        }
        e.capture_frame().unwrap().hash()
    }

    #[test]
    fn headless_runs_are_bit_identical() {
        let a = headless_game(5, true);
        assert_eq!(a, headless_game(5, true));
        assert_ne!(a, Image::new(240, 135, 0x12121CFF).hash(), "the frame actually contains something");
        assert_ne!(headless_game(5, false), a, "input changed the outcome");
        assert_ne!(headless_game(6, true), a, "the seed changed the outcome");
    }

    #[test]
    fn screenshot_roundtrip() {
        let mut e = Engine::new(soft_cfg(160, 90)).unwrap();
        e.spawn_static_rect(vec2(0.0, 0.0), vec2(50.0, 30.0), Color::new(1.0, 0.5, 0.0, 1.0), 0);
        let path = std::env::temp_dir().join(format!("prism_engine_shot_{}.png", std::process::id()));
        let _ = std::fs::remove_file(&path);
        e.request_screenshot(path.to_str().unwrap());
        e.step(0.0);
        let shot = Image::load_png(&path).expect("the screenshot was written");
        let live = e.capture_frame().unwrap();
        assert_eq!((shot.width, shot.height), (160, 90));
        assert_eq!(shot.hash(), live.hash());
        std::fs::remove_file(&path).unwrap();

        // An unwritable path is reported, not fatal.
        e.request_screenshot("/definitely/not/a/dir/shot.png");
        assert!(e.step(0.0));
    }

    #[test]
    fn debug_overlays_toggle_with_f1_and_f2() {
        let mut e = engine();
        let key = |frame, key, down| ScriptedKey { frame, key, down };
        e.set_input_script(vec![
            key(1, Key::F1, true),
            key(2, Key::F1, false),
            key(3, Key::F2, true),
            key(4, Key::F2, false),
            key(5, Key::F1, true),
            key(6, Key::F1, false),
        ]);
        e.spawn_static_rect(vec2(0.0, 0.0), vec2(20.0, 20.0), Color::WHITE, 0);
        e.step(0.0);
        assert!(!e.debug_overlay && !e.debug_colliders);
        e.step(0.0);
        assert!(e.debug_overlay && !e.debug_colliders);
        e.step(0.0);
        e.step(0.0);
        assert!(e.debug_overlay && e.debug_colliders);
        // The stats panel covers the middle of the screen at this size, dimming the outline under it.
        let img = e.capture_frame().unwrap();
        assert!(
            img.pixels.as_chunks::<4>().0.iter().any(|p| p[..3] == [0x18, 0x5E, 0x39]),
            "outline seen through the panel"
        );
        e.step(0.0);
        e.step(0.0);
        assert!(!e.debug_overlay && e.debug_colliders, "F1 toggles back off");
        let img = e.capture_frame().unwrap();
        let outline = img.pixels.as_chunks::<4>().0.iter().filter(|p| p[..3] == [0x35, 0xD0, 0x7F]).count();
        assert!(outline >= 4 * 19, "the static collider outline is drawn in the static colour ({outline})");
    }

    // ───────── scene lifecycle ─────────

    struct StartScene {
        target: Vec2,
        gravity_y: f32,
        bounded: bool,
    }

    impl StartScene {
        fn boxed(x: f32, gravity_y: f32, bounded: bool) -> Box<StartScene> {
            Box::new(StartScene { target: vec2(x, 0.0), gravity_y, bounded })
        }
    }

    impl Scene for StartScene {
        fn on_enter(&mut self, e: &mut Engine) {
            let t = e.world.create();
            e.world.insert(t, Transform::new(self.target));
            e.world.insert(t, Sprite::default());
            e.world.insert(t, CameraTarget::default());
            e.world.insert(t, PlayerTag);
            e.physics.config.gravity = vec2(0.0, self.gravity_y);
            e.particles.emit(&ParticleBurst {
                position: self.target,
                count: 20,
                life_min: 5.0,
                life_max: 5.0,
                ..ParticleBurst::default()
            });
            e.camera.add_trauma(1.0);
            if self.bounded {
                e.camera.use_bounds = true;
                e.camera.bounds = Rect::new(vec2(-1.0, -1.0), vec2(1.0, 1.0));
            }
        }
    }

    #[test]
    fn a_scene_switch_starts_clean() {
        let mut cfg = soft_cfg(320, 180);
        cfg.physics.gravity = vec2(0.0, 50.0); // the engine-wide default every scene starts from
        let mut e = Engine::new(cfg).unwrap();
        e.set_scene(StartScene::boxed(0.0, 0.0, false));
        e.step(0.0);
        assert_eq!(e.physics.config.gravity.y, 0.0, "the scene's own tweak is in effect");
        assert_eq!((e.particles.alive(), e.world.len()), (20, 1));

        e.set_scene(StartScene::boxed(5000.0, 123.0, false));
        e.step(0.0);
        assert_eq!((e.world.len(), e.world.count::<&PlayerTag>()), (1, 1), "the old scene's entity is gone");
        assert_eq!(e.particles.alive(), 20, "only the new burst");
        assert!((e.camera.position.x - 5000.0).abs() < 1e-3, "the camera snapped to the new target, not the old one");
        assert_eq!(e.physics.config.gravity.y, 123.0, "the new scene's setting, not left over");

        e.time_scale = 0.3; // a scene that exits mid slow-motion / paused must not leak either into the next
        e.paused = true;
        e.set_scene(StartScene::boxed(0.0, 0.0, true)); // leaves bounds, trauma and gravity behind
        e.step(0.0);
        assert!(e.time_scale == 1.0 && !e.paused);
        assert!(e.camera.use_bounds && e.camera.trauma > 0.0);

        struct Empty;
        impl Scene for Empty {}
        e.set_scene(Box::new(Empty));
        e.step(0.0);
        assert_eq!((e.world.len(), e.particles.alive()), (0, 0));
        assert_eq!(e.physics.config.gravity.y, 50.0, "restored to the engine-wide default");
        assert!(!e.camera.use_bounds && e.camera.trauma == 0.0);
    }

    #[test]
    fn the_first_scene_keeps_what_the_host_set_up() {
        struct Empty;
        impl Scene for Empty {}
        let mut e = engine();
        e.spawn_static_rect(vec2(0.0, 0.0), vec2(10.0, 10.0), Color::WHITE, 0);
        e.camera.snap_to(vec2(40.0, 40.0));
        e.set_scene(Box::new(Empty));
        e.step(0.0);
        assert_eq!(e.world.len(), 1, "nothing was left over: the host's entities are not wiped");
        assert!((e.camera.position.x - 40.0).abs() < 1e-6);
        e.set_scene(Box::new(Empty));
        e.step(0.0); // but switching away from a real scene does reset
        assert_eq!(e.world.len(), 0);
    }

    #[test]
    fn resetting_on_scene_change_can_be_disabled() {
        let cfg = EngineConfig { reset_world_on_scene_change: false, ..soft_cfg(320, 180) };
        let mut e = Engine::new(cfg).unwrap();
        e.set_scene(StartScene::boxed(0.0, 980.0, false));
        e.step(0.0);
        e.set_scene(StartScene::boxed(5000.0, 980.0, false));
        e.step(0.0);
        assert_eq!(e.world.len(), 2, "the scenes manage their own cleanup");
    }

    #[test]
    fn reset_world_keeps_bindings_clock_and_textures() {
        let mut e = engine();
        e.input.bind("go", &[Key::Space]);
        let tex = e.cached_texture("t", || Image::new(4, 4, 0xFFFF_FFFF));
        for _ in 0..10 {
            e.step(0.0);
        }
        e.spawn_static_rect(vec2(0.0, 0.0), vec2(10.0, 10.0), Color::WHITE, 0);
        e.camera.add_trauma(1.0);
        e.reset_world();
        assert!(e.world.is_empty() && e.camera.trauma == 0.0);
        assert_eq!((e.camera.viewport.x, e.camera.viewport.y), (320.0, 180.0), "the viewport survives");
        assert!((e.time() - 10.0 / 60.0).abs() < 1e-6);
        let frame = e.frame();
        e.set_input_script(vec![ScriptedKey { frame, key: Key::Space, down: true }]);
        e.step(0.0);
        assert!(e.input.action_down("go"));
        assert_eq!(e.cached_texture("t", || Image::new(4, 4, 0)), tex);
    }

    #[test]
    fn the_texture_cache_uploads_once() {
        let mut e = engine();
        let calls = Cell::new(0);
        let make = || {
            calls.set(calls.get() + 1);
            Image::new(4, 4, 0xFFFF_FFFF)
        };
        let a = e.cached_texture("a", make);
        let a2 = e.cached_texture("a", make);
        let b = e.cached_texture("b", make);
        assert!(a != 0 && a == a2 && b != a);
        assert_eq!(calls.get(), 2);
    }

    // ───────── what Rust adds: scene ownership and event delivery ─────────

    #[test]
    fn the_scene_is_detached_during_its_callbacks_and_set_scene_only_queues() {
        struct Probe {
            seen_self: Rc<Cell<Option<bool>>>,
            entered: Rc<Cell<u32>>,
        }
        impl Scene for Probe {
            fn on_enter(&mut self, _: &mut Engine) {
                self.entered.set(self.entered.get() + 1);
            }
            fn on_update(&mut self, e: &mut Engine, _: f32) {
                self.seen_self.set(Some(e.scene::<Probe>().is_some()));
                struct Next(Rc<Cell<u32>>);
                impl Scene for Next {
                    fn on_enter(&mut self, _: &mut Engine) {
                        self.0.set(self.0.get() + 100);
                    }
                }
                e.set_scene(Box::new(Next(self.entered.clone())));
            }
        }
        let (seen, entered) = (Rc::new(Cell::new(None)), Rc::new(Cell::new(0)));
        let mut e = engine();
        e.set_scene(Box::new(Probe { seen_self: seen.clone(), entered: entered.clone() }));
        e.step(0.0);
        assert_eq!(seen.get(), Some(false), "engine.scene() is None while the scene runs");
        assert_eq!(entered.get(), 1, "the queued scene has not been entered yet");
        e.step(0.0);
        assert_eq!(entered.get(), 101, "it is entered at the start of the next step");
        assert!(e.scene::<Probe>().is_none());
    }

    #[test]
    fn a_scene_can_be_downcast_from_outside_its_callbacks() {
        struct Score(i32);
        impl Scene for Score {}
        let mut e = engine();
        e.set_scene(Box::new(Score(7)));
        assert!(e.scene::<Score>().is_none(), "queued, not active yet");
        e.step(0.0);
        assert_eq!(e.scene::<Score>().map(|s| s.0), Some(7));
    }

    #[test]
    fn physics_events_arrive_in_order_before_lifetimes_expire() {
        #[derive(Default)]
        struct Recorder {
            kinds: Rc<RefCell<Vec<&'static str>>>,
            lifetime_alive: Rc<RefCell<Vec<bool>>>,
            watch: Entity,
        }
        impl Scene for Recorder {
            fn on_physics_event(&mut self, e: &mut Engine, ev: &PhysicsEvent) {
                self.kinds.borrow_mut().push(match ev {
                    PhysicsEvent::Collision(_) => "collision",
                    PhysicsEvent::Trigger(_) => "trigger",
                    PhysicsEvent::Fault(_) => "fault",
                });
                self.lifetime_alive.borrow_mut().push(e.world.alive(self.watch));
            }
        }
        let mut e = engine();
        e.physics.config.gravity = vec2(0.0, 0.0);
        // Two overlapping boxes (a collision), a trigger sitting on them, and a body gone NaN.
        let a = e.spawn_dynamic_rect(vec2(0.0, 0.0), vec2(20.0, 20.0), Color::WHITE, 1.0);
        e.spawn_dynamic_rect(vec2(10.0, 0.0), vec2(20.0, 20.0), Color::WHITE, 1.0);
        let zone = e.world.create();
        e.world.insert(zone, Transform::new(vec2(0.0, 0.0)));
        e.world.insert(zone, Collider { is_trigger: true, ..Collider::boxed(vec2(40.0, 40.0)) });
        let bad = e.spawn_dynamic_rect(vec2(500.0, 500.0), vec2(10.0, 10.0), Color::WHITE, 1.0);
        e.world.get_mut::<Transform>(bad).unwrap().position.x = f32::NAN;
        let doomed = e.world.create();
        e.world.insert(doomed, Lifetime::new(0.001));

        let rec = Recorder { watch: doomed, ..Recorder::default() };
        let (kinds, alive) = (rec.kinds.clone(), rec.lifetime_alive.clone());
        e.set_scene(Box::new(rec));
        e.step(0.0);
        let k = kinds.borrow().clone();
        assert!(k.contains(&"collision") && k.contains(&"trigger") && k.contains(&"fault"), "{k:?}");
        let rank = |s: &str| ["collision", "trigger", "fault"].iter().position(|&x| x == s).unwrap();
        assert!(k.windows(2).all(|w| rank(w[0]) <= rank(w[1])), "collisions, then triggers, then faults: {k:?}");
        assert!(alive.borrow().iter().all(|&x| x), "handlers run before lifetimes expire");
        assert!(!e.world.alive(doomed), "the lifetime ran out in the same step");
        assert!(e.world.alive(a));
    }

    #[test]
    fn a_fault_for_an_entity_destroyed_by_an_earlier_handler_is_not_reported() {
        struct Reaper(Rc<Cell<u32>>);
        impl Scene for Reaper {
            fn on_physics_event(&mut self, e: &mut Engine, ev: &PhysicsEvent) {
                if let PhysicsEvent::Fault(f) = ev {
                    self.0.set(self.0.get() + 1);
                    e.world.destroy(f.entity);
                }
            }
        }
        let mut e = engine();
        let hits = Rc::new(Cell::new(0));
        e.set_scene(Box::new(Reaper(hits.clone())));
        e.step(0.0);
        let bad = e.spawn_dynamic_rect(vec2(0.0, 0.0), vec2(10.0, 10.0), Color::WHITE, 1.0);
        e.world.get_mut::<Velocity>(bad).unwrap().linear.y = f32::INFINITY;
        e.step(0.0);
        assert_eq!(hits.get(), 1);
        assert!(!e.world.alive(bad));
        e.step(0.0);
        assert_eq!(hits.get(), 1);
    }

    #[test]
    fn the_state_hash_follows_the_simulation_and_the_scene() {
        struct Counter(u32);
        impl Scene for Counter {
            fn on_fixed_update(&mut self, _: &mut Engine, _: f32) {
                self.0 += 1;
            }
            fn on_hash(&self, _: &Engine, h: &mut StateHasher) {
                h.add_u32(self.0);
            }
        }
        let run = |frames: u32, bias: u32| {
            let mut e = engine();
            e.set_scene(Box::new(Counter(bias)));
            for _ in 0..frames {
                e.step(0.0);
            }
            e.state_hash()
        };
        assert_eq!(run(30, 0), run(30, 0));
        assert_ne!(run(30, 0), run(31, 0), "time advances the hash");
        assert_ne!(run(30, 0), run(30, 1), "scene state is part of it");
    }

    #[test]
    fn the_state_hash_ignores_presentation() {
        let hash = |shake: bool, zoom: f32| {
            let mut e = engine();
            let b = e.spawn_dynamic_rect(vec2(0.0, 0.0), vec2(10.0, 10.0), Color::WHITE, 1.0);
            let _ = b;
            if shake {
                e.camera.add_trauma(1.0);
                e.particles.emit(&ParticleBurst { count: 10, ..ParticleBurst::default() });
            }
            e.camera.zoom = zoom;
            for _ in 0..20 {
                e.step(0.0);
            }
            e.state_hash()
        };
        assert_eq!(hash(false, 1.0), hash(true, 2.0));
    }

    #[test]
    fn adaptive_quality_never_changes_the_simulation() {
        let run = |adaptive: bool| {
            let cfg = EngineConfig { adaptive_quality: adaptive, quality_target_fps: 1000.0, ..soft_cfg(160, 90) };
            let mut e = Engine::new(cfg).unwrap();
            let floor = e.spawn_static_rect(vec2(0.0, 80.0), vec2(400.0, 20.0), Color::WHITE, 0);
            let _ = floor;
            for i in 0..8 {
                e.spawn_dynamic_rect(vec2(i as f32 * 12.0 - 40.0, -30.0), vec2(8.0, 8.0), Color::WHITE, 1.0);
            }
            for _ in 0..200 {
                e.step(0.0);
            }
            e.state_hash()
        };
        assert_eq!(run(false), run(true));
    }

    #[test]
    fn spawn_helpers_build_working_bodies() {
        let mut e = engine();
        let floor = e.spawn_static_rect(vec2(0.0, 100.0), vec2(200.0, 20.0), Color::WHITE, -1);
        let boxed = e.spawn_dynamic_rect(vec2(0.0, 0.0), vec2(10.0, 10.0), Color::WHITE, 2.0);
        assert_eq!(e.world.get::<RigidBody>(floor).unwrap().body_type, BodyType::Static);
        assert_eq!(e.world.get::<RigidBody>(boxed).unwrap().mass, 2.0);
        for _ in 0..120 {
            e.step(0.0);
        }
        let y = e.world.get::<Transform>(boxed).unwrap().position.y;
        assert!((y - 85.0).abs() < 1.5, "the box rests on the floor top (y = 90 minus half its height), got {y}");
        assert!(e.world.get::<RigidBody>(boxed).unwrap().on_ground);
    }

    #[test]
    fn work_time_excludes_the_deliberate_wait() {
        assert_eq!(work_time_ms(16.7, 6.7), 10.0);
        assert_eq!(work_time_ms(16.7, 0.0), 16.7);
        assert_eq!(work_time_ms(5.0, 9.0), 0.0, "a wait longer than the frame (clock skew) cannot go negative");
        assert_eq!(work_time_ms(5.0, -3.0), 5.0, "a negative wait is ignored");
    }
}
