//! The smallest useful Prism program: a controllable box on the ground.
//!
//! Run it with `cargo run -p prism-games --bin prism_hello`. Move with A/D or the arrow keys, jump
//! with Space/W/Up. Without a display it renders two seconds to `hello.png` instead.

use prism::prelude::*;

struct Hello {
    player: Entity,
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

fn main() {
    let make =
        |backend| Engine::new(EngineConfig { title: "Hello Prism".to_owned(), backend, ..EngineConfig::default() });
    let mut engine = make(Backend::Auto).unwrap_or_else(|e| {
        eprintln!("No window available ({e}); rendering 2 s headless to hello.png instead");
        make(Backend::Software).expect("the software renderer always starts")
    });
    engine.set_scene(Box::new(Hello { player: NULL_ENTITY }));
    if engine.renderer.name() == "software" {
        // headless: render a couple of seconds to a PNG instead
        for frame in 0..120 {
            if frame == 119 {
                engine.request_screenshot("hello.png");
            }
            engine.step(0.0);
        }
        println!("wrote hello.png");
    } else {
        engine.run();
    }
}
