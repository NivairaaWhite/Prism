//! The smallest useful Prism program: a controllable box on the ground.
//!
//! Run it with `cargo run -p prism-games --bin prism_hello`. Move with A/D or the arrow keys, jump
//! with Space/W/Up. Without a display it renders two seconds to `hello.png` instead.

use prism::prelude::*;
use prism_games::hello::Hello;

fn main() {
    let make =
        |backend| Engine::new(EngineConfig { title: "Hello Prism".to_owned(), backend, ..EngineConfig::default() });
    let mut engine = make(Backend::Auto).unwrap_or_else(|e| {
        eprintln!("No window available ({e}); rendering 2 s headless to hello.png instead");
        make(Backend::Software).expect("the software renderer always starts")
    });
    engine.set_scene(Box::new(Hello::new()));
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
