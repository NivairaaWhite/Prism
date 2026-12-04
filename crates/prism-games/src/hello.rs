//! The scene of the smallest useful Prism program: a controllable box on the ground. The `prism_hello` binary
//! runs it; it lives in the library so tests (the allocation counter) can run the same scene.

use prism::harness::{CommonOptions, Game};
use prism::prelude::*;

/// `prism_hello` as a [`Game`], so it has the same command line as the other games (`--headless`, `--frames`,
/// `--shot`, `--report`, `--dump-state`, ...). Headless it runs two seconds (120 frames) unless told otherwise.
pub struct HelloGame;

impl Game for HelloGame {
    type Options = ();
    const BINARY: &'static str = "prism_hello";
    const TITLE: &'static str = "Hello Prism";
    const TAG: &'static str = "hello";
    const DEFAULT_FRAMES: i32 = 120;

    fn make_scene(_: &CommonOptions, _: &()) -> Result<Box<dyn Scene>, String> {
        Ok(Box::new(Hello::new()))
    }
}

pub struct Hello {
    pub player: Entity,
}

impl Hello {
    pub fn new() -> Self {
        Hello { player: NULL_ENTITY }
    }
}

impl Default for Hello {
    fn default() -> Self {
        Self::new()
    }
}

impl Scene for Hello {
    fn on_enter(&mut self, e: &mut Engine) {
        e.spawn_static_rect(vec2(0.0, 200.0), vec2(2000.0, 80.0), Color::from_hex(0x3A5A40), 0);
        self.player = e.spawn_dynamic_rect(vec2(0.0, -100.0), vec2(40.0, 40.0), Color::from_hex(0xFFB703), 1.0);
        e.world.insert(self.player, CameraTarget::default());
        e.input.bind("left", &[Key::A, Key::Left]);
        e.input.bind("right", &[Key::D, Key::Right]);
        e.input.bind("jump", &[Key::Space, Key::W, Key::Up]);
    }

    fn on_update(&mut self, e: &mut Engine, _dt: f32) {
        let walk = 300.0 * e.input.axis("left", "right");
        let jump = e.input.action_pressed("jump");
        let on_ground = e.world.get::<RigidBody>(self.player).is_some_and(|b| b.on_ground);
        if let Some(vel) = e.world.get_mut::<Velocity>(self.player) {
            vel.linear.x = walk;
            if on_ground && jump {
                vel.linear.y = -620.0;
            }
        }
    }

    fn on_render(&mut self, e: &mut Engine) {
        e.renderer.draw_text("HELLO PRISM", vec2(16.0, 16.0), Color::WHITE, 3.0);
    }
}
