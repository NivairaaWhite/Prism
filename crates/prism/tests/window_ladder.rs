//! The quality ladder in a real window, with vsync pacing on: a deliberately heavy scene must push the
//! render scale down, and once the load goes away the scale must climb back to 1.0.
//!
//! This is the regression test for a bug the roadmap's "verify on a real window" step found: the governor used to
//! be fed wall-clock frame time, which vsync pacing pads to the refresh interval, so it never saw headroom
//! and never recovered. Needs a display, so it is ignored by default (about 30 seconds):
//!
//! ```text
//! xvfb-run -a -s "-screen 0 1400x900x24" cargo test -p prism --test window_ladder -- --ignored --nocapture
//! ```
#![cfg(feature = "window")]

use prism::prelude::*;

const HEAVY_FRAMES: u64 = 300;
const TOTAL_FRAMES: u64 = 2200;

#[derive(Default)]
struct Load {
    scales: Vec<f32>,
}

impl Scene for Load {
    fn on_update(&mut self, e: &mut Engine, _dt: f32) {
        self.scales.push(e.renderer.render_scale());
    }

    fn on_render(&mut self, e: &mut Engine) {
        let wobble = (e.frame() % 50) as f32 * 0.00001; // a changing picture: identical frames are skipped, not drawn
        if e.frame() < HEAVY_FRAMES {
            // 400 full-screen translucent layers: tens of milliseconds per frame at full resolution
            for i in 0..400 {
                let a = 0.01 + 0.0002 * i as f32 + wobble;
                e.renderer.fill_rect(Rect::new(vec2(0.0, 0.0), vec2(1280.0, 720.0)), Color::new(0.2, 0.4, 0.8, a));
            }
        }
    }
}

#[test]
#[ignore = "needs a display server"]
fn heavy_scene_steps_down_and_light_scene_recovers() {
    let cfg = EngineConfig {
        backend: Backend::Window,
        width: 1280,
        height: 720,
        vsync: true,
        adaptive_quality: true,
        quality_target_fps: 60.0,
        ..EngineConfig::default()
    };
    let mut engine = Engine::new(cfg).expect("window");
    engine.set_scene(Box::new(Load::default()));
    engine.run_frames(TOTAL_FRAMES);

    let scales = &engine.scene::<Load>().expect("scene").scales;
    let during_heavy = scales[..HEAVY_FRAMES as usize].iter().copied().fold(1.0_f32, f32::min);
    let end = *scales.last().expect("frames ran");
    println!("lowest render scale while heavy: {during_heavy}, final render scale: {end}");
    println!("frame times: {}", engine.frame_stats().summary());
    assert!(during_heavy <= 0.5, "the ladder never stepped down (lowest scale {during_heavy})");
    assert_eq!(end, 1.0, "the ladder never recovered after the load went away");
}
