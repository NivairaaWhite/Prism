//! An unchanged picture must not be copied to the window again. A separate test file because winit allows one
//! event loop per process, so two window tests cannot share a binary. Needs a display, so it is ignored by default:
//!
//! ```text
//! xvfb-run -a cargo test -p prism --test window_idle -- --ignored
//! ```
#![cfg(feature = "window")]

use prism::input::Input;
use prism::renderer::Renderer;
use prism::types::{Color, Rect, vec2};
use prism::window::WindowRenderer;

#[test]
#[ignore = "needs a display server"]
fn an_unchanged_picture_is_not_presented_again() {
    let mut r = WindowRenderer::new("Prism idle test", 320, 180, false).expect("window");
    let mut input = Input::default();
    let mut draw = |r: &mut WindowRenderer, x: f32| {
        input.begin_frame();
        assert!(r.poll_events(&mut input));
        r.begin_frame(Color::new(0.0, 0.0, 0.3, 1.0));
        r.fill_rect(Rect::new(vec2(x, 10.0), vec2(60.0, 40.0)), Color::WHITE);
        r.end_frame();
    };
    for _ in 0..60 {
        draw(&mut r, 10.0); // 60 identical frames
    }
    assert!(r.present_count() <= 3, "a static scene was presented {} times in 60 frames", r.present_count());
    let before = r.present_count();
    draw(&mut r, 50.0); // the picture changes: it must reach the window
    assert_eq!(r.present_count(), before + 1);
}
