//! Opens a real window. Needs a display (run under `xvfb-run -a` on a headless Linux box), so it is
//! ignored by default:
//!
//! ```text
//! xvfb-run -a cargo test -p prism --test window_smoke -- --ignored
//! ```
#![cfg(feature = "window")]

use prism::input::Input;
use prism::renderer::{Backend, create_renderer};
use prism::types::{Color, Rect, vec2};

#[test]
#[ignore = "needs a display server"]
fn window_opens_draws_and_polls() {
    let mut r = create_renderer(Backend::Window, "Prism smoke test", 320, 180, false).expect("window");
    assert_eq!(r.name(), "software-window");
    let mut input = Input::default();
    for frame in 0..5 {
        input.begin_frame();
        assert!(r.poll_events(&mut input), "window must stay open");
        r.begin_frame(Color::new(0.0, 0.0, 0.3, 1.0));
        r.fill_rect(Rect::new(vec2(10.0 + frame as f32, 10.0), vec2(60.0, 40.0)), Color::WHITE);
        r.draw_text("Prism", vec2(8.0, 100.0), Color::WHITE, 2.0);
        r.end_frame();
    }
    let img = r.capture().expect("capture");
    assert_eq!((img.width, img.height), (320, 180));
    assert_eq!(*img.px(30, 20), [255, 255, 255, 255]);
    r.set_title("renamed");
}

// `DISPLAY` / `WAYLAND_DISPLAY` only tell whether a display server exists on X11 and Wayland platforms (the same ones
// `allow_any_thread` in window.rs covers). Windows always has a desktop, so a window really opens there, and on macOS
// winit insists on the main thread, which test threads are not.
#[test]
#[cfg(all(unix, not(any(target_os = "macos", target_os = "android", target_os = "ios"))))]
fn headless_fallback_error_mentions_the_flag() {
    // With no display the window backend must fail with a helpful message instead of panicking.
    if std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return; // a display exists: the success path is covered by the ignored test
    }
    match create_renderer(Backend::Window, "t", 64, 64, false) {
        Ok(_) => panic!("no display, yet a window opened"),
        Err(e) => assert!(e.to_string().contains("--headless"), "unhelpful error: {e}"),
    }
}
