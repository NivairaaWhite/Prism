//! A native window (winit) presenting the CPU rasteriser through softbuffer.
//!
//! [`WindowRenderer`] wraps a [`SoftwareRenderer`], so the picture is exactly the headless one; this
//! type only owns the window, turns window events into [`Input`] state and stretches the finished
//! frame onto the window (nearest-neighbour, aspect ratio kept, letterboxed). It keeps the engine's
//! synchronous model: [`poll_events`](Renderer::poll_events) pumps the OS event queue once and returns.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use softbuffer::{Context, Surface};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton as WinitButton, TouchPhase as WinitPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::platform::pump_events::EventLoopExtPumpEvents;
use winit::window::{Window, WindowId};

use crate::image::Image;
use crate::input::{Input, InputEvent, Key, MouseButton, TouchPhase};
use crate::pacing::Pacer;
use crate::renderer::{RenderStats, Renderer, RendererError, SpriteInstance};
use crate::software_renderer::SoftwareRenderer;
use crate::types::{Color, IRect, Rect, TextureId, Vec2, vec2};

/// How long the window may take to appear before the backend gives up.
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);

/// Where the frame lands inside the window: `(x, y, width, height)` in physical pixels.
type Fit = (u32, u32, u32, u32);

/// The largest `w : h` rectangle that fits a `pw x ph` window, centred (letterboxed).
fn fit(pw: u32, ph: u32, w: u32, h: u32) -> Fit {
    if w == 0 || h == 0 || pw == 0 || ph == 0 {
        return (0, 0, 0, 0);
    }
    let (dw, dh) = if u64::from(pw) * u64::from(h) <= u64::from(ph) * u64::from(w) {
        (pw, (u64::from(pw) * u64::from(h) / u64::from(w)).max(1) as u32)
    } else {
        ((u64::from(ph) * u64::from(w) / u64::from(h)).max(1) as u32, ph)
    };
    ((pw - dw) / 2, (ph - dh) / 2, dw, dh)
}

/// Stretches the premultiplied RGBA `src` (`iw x ih`) onto `dst` (`pw x ph`, `0x00RRGGBB`) inside
/// `fit`; everything outside it is black.
fn blit(dst: &mut [u32], pw: u32, src: &[u32], iw: u32, ih: u32, (fx, fy, dw, dh): Fit) {
    dst.fill(0);
    if dw == 0 || dh == 0 || iw == 0 || ih == 0 {
        return;
    }
    let xs: Vec<usize> = (0..dw).map(|x| (u64::from(x) * u64::from(iw) / u64::from(dw)) as usize).collect();
    for y in 0..dh {
        let sy = (u64::from(y) * u64::from(ih) / u64::from(dh)) as usize;
        let srow = &src[sy * iw as usize..][..iw as usize];
        let start = (fy + y) as usize * pw as usize + fx as usize;
        for (d, &sx) in dst[start..start + dw as usize].iter_mut().zip(&xs) {
            let p = srow[sx];
            *d = (p & 0xFF) << 16 | (p & 0xFF00) | (p >> 16 & 0xFF);
        }
    }
}

/// Window pixel position to renderer ("logical") coordinates, through the letterbox.
fn to_logical(pos: PhysicalPosition<f64>, (fx, fy, dw, dh): Fit, w: i32, h: i32) -> Vec2 {
    if dw == 0 || dh == 0 {
        return vec2(pos.x as f32, pos.y as f32);
    }
    vec2((pos.x as f32 - fx as f32) * w as f32 / dw as f32, (pos.y as f32 - fy as f32) * h as f32 / dh as f32)
}

/// A finger of the window as the [`InputEvent`] the engine understands (the position goes through the letterbox).
fn touch_event(id: u64, phase: WinitPhase, pos: PhysicalPosition<f64>, fit: Fit, w: i32, h: i32) -> InputEvent {
    let phase = match phase {
        WinitPhase::Started => TouchPhase::Down,
        WinitPhase::Moved => TouchPhase::Move,
        WinitPhase::Ended => TouchPhase::Up,
        WinitPhase::Cancelled => TouchPhase::Cancel,
    };
    InputEvent::Touch { id, phase, pos: to_logical(pos, fit, w, h) }
}

/// winit's physical key to Prism's [`Key`] (anything not listed is `Key::Unknown`).
fn map_key(code: KeyCode) -> Key {
    macro_rules! table {
        ($($code:ident => $key:ident),* $(,)?) => {
            match code { $(KeyCode::$code => Key::$key,)* _ => Key::Unknown }
        };
    }
    table! {
        KeyA => A, KeyB => B, KeyC => C, KeyD => D, KeyE => E, KeyF => F, KeyG => G, KeyH => H, KeyI => I,
        KeyJ => J, KeyK => K, KeyL => L, KeyM => M, KeyN => N, KeyO => O, KeyP => P, KeyQ => Q, KeyR => R,
        KeyS => S, KeyT => T, KeyU => U, KeyV => V, KeyW => W, KeyX => X, KeyY => Y, KeyZ => Z,
        Digit0 => Num0, Digit1 => Num1, Digit2 => Num2, Digit3 => Num3, Digit4 => Num4,
        Digit5 => Num5, Digit6 => Num6, Digit7 => Num7, Digit8 => Num8, Digit9 => Num9,
        F1 => F1, F2 => F2, F3 => F3, F4 => F4, F5 => F5, F6 => F6, F7 => F7, F8 => F8, F9 => F9, F10 => F10,
        F11 => F11, F12 => F12,
        ArrowLeft => Left, ArrowRight => Right, ArrowUp => Up, ArrowDown => Down, Space => Space, Enter => Enter,
        Escape => Escape, Tab => Tab, Backspace => Backspace, ShiftLeft => LShift, ShiftRight => RShift,
        ControlLeft => LCtrl, ControlRight => RCtrl,
    }
}

/// An input event waiting to be applied to [`Input`] (positions are still in window pixels).
enum Event {
    Key(Key, bool),
    Button(MouseButton, bool),
    Cursor(PhysicalPosition<f64>),
    Touch(u64, WinitPhase, PhysicalPosition<f64>),
    /// The window lost focus: release everything so no key stays "stuck" down.
    Blur,
}

/// The winit side: creates the window on `resumed` and queues what happens to it.
struct App {
    title: String,
    size: (i32, i32),
    window: Option<Arc<Window>>,
    error: Option<String>,
    events: Vec<Event>,
    close_requested: bool,
    /// The window needs presenting again (resized, exposed...).
    dirty: bool,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title(self.title.clone())
            .with_inner_size(LogicalSize::new(f64::from(self.size.0), f64::from(self.size.1)))
            .with_resizable(true);
        match event_loop.create_window(attrs) {
            Ok(w) => self.window = Some(Arc::new(w)),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.close_requested = true,
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } | WindowEvent::RedrawRequested => {
                self.dirty = true;
            }
            WindowEvent::Focused(false) => self.events.push(Event::Blur),
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    let down = event.state == ElementState::Pressed;
                    if !(down && event.repeat) {
                        self.events.push(Event::Key(map_key(code), down));
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => self.events.push(Event::Cursor(position)),
            WindowEvent::Touch(t) => self.events.push(Event::Touch(t.id, t.phase, t.location)),
            WindowEvent::MouseInput { state, button, .. } => {
                let down = state == ElementState::Pressed;
                match button {
                    WinitButton::Left => self.events.push(Event::Button(MouseButton::Left, down)),
                    WinitButton::Middle => self.events.push(Event::Button(MouseButton::Middle, down)),
                    WinitButton::Right => self.events.push(Event::Button(MouseButton::Right, down)),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// The CPU rasteriser presented in a native window.
pub struct WindowRenderer {
    inner: SoftwareRenderer,
    surface: Surface<Arc<Window>, Arc<Window>>,
    _context: Context<Arc<Window>>,
    window: Arc<Window>,
    app: App,
    event_loop: EventLoop<()>,
    /// Keys and buttons currently held (to release them on focus loss).
    held_keys: Vec<Key>,
    held_buttons: Vec<MouseButton>,
    /// Fingers currently down (to cancel them on focus loss).
    held_touches: Vec<u64>,
    cursor: PhysicalPosition<f64>,
    vsync: bool,
    pacer: Pacer,
    /// The monitor's refresh rate in Hz, re-queried every 120 frames (the query is not free everywhere).
    refresh_hz: f64,
    frames_since_refresh_query: u32,
    /// Something has been shown at least once since the window opened.
    presented: bool,
    /// Time spent in `pace()` since `take_pacing_wait_ms` was last called.
    waited: Duration,
    presents: u64,
    present_error_logged: bool,
}

impl WindowRenderer {
    /// Opens a `width x height` window titled `title`.
    ///
    /// `vsync` paces `end_frame` to the monitor's refresh rate (softbuffer cannot ask the display to).
    ///
    /// # Errors
    /// If no window can be opened (no display server, for instance).
    pub fn new(title: &str, width: i32, height: i32, vsync: bool) -> Result<Self, RendererError> {
        let fail = |what: &str, e: &dyn std::fmt::Display| {
            RendererError(format!(
                "could not open a window ({what}: {e}); run with --headless to render without a display"
            ))
        };
        let mut builder = EventLoop::builder();
        allow_any_thread(&mut builder);
        let mut event_loop = builder.build().map_err(|e| fail("event loop", &e))?;
        let mut app = App {
            title: title.to_owned(),
            size: (width.max(1), height.max(1)),
            window: None,
            error: None,
            events: Vec::new(),
            close_requested: false,
            dirty: true,
        };
        let started = Instant::now();
        while app.window.is_none() && app.error.is_none() {
            let _ = event_loop.pump_app_events(Some(Duration::from_millis(5)), &mut app);
            if started.elapsed() > OPEN_TIMEOUT {
                return Err(fail("window", &"timed out waiting for the window system"));
            }
        }
        if let Some(e) = app.error.take() {
            return Err(fail("window", &e));
        }
        let window = app.window.clone().ok_or_else(|| fail("window", &"none was created"))?;
        let context = Context::new(window.clone()).map_err(|e| fail("display context", &e))?;
        let surface = Surface::new(&context, window.clone()).map_err(|e| fail("surface", &e))?;
        Ok(WindowRenderer {
            inner: SoftwareRenderer::new(width, height),
            surface,
            _context: context,
            window,
            app,
            event_loop,
            held_keys: Vec::new(),
            held_buttons: Vec::new(),
            held_touches: Vec::new(),
            cursor: PhysicalPosition::new(0.0, 0.0),
            vsync,
            pacer: Pacer::new(60.0),
            refresh_hz: 60.0,
            frames_since_refresh_query: u32::MAX, // query on the first frame
            presented: false,
            waited: Duration::ZERO,
            presents: 0,
            present_error_logged: false,
        })
    }

    /// How many times the picture has been copied to the window. A static scene stops adding to it.
    pub fn present_count(&self) -> u64 {
        self.presents
    }

    /// Where the frame sits inside the window right now.
    fn current_fit(&self) -> Fit {
        let size = self.window.inner_size();
        fit(size.width, size.height, self.inner.width() as u32, self.inner.height() as u32)
    }

    fn present(&mut self) {
        let size = self.window.inner_size();
        let (Some(pw), Some(ph)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return; // minimised
        };
        let geometry = fit(pw.get(), ph.get(), self.inner.width() as u32, self.inner.height() as u32);
        let result = self.surface.resize(pw, ph).and_then(|()| {
            let (src, iw, ih) = self.inner.target();
            let mut buffer = self.surface.buffer_mut()?;
            blit(&mut buffer, pw.get(), src, iw as u32, ih as u32, geometry);
            buffer.present()
        });
        if let Err(e) = result
            && !self.present_error_logged
        {
            eprintln!("[Prism] presenting to the window failed: {e}");
            self.present_error_logged = true;
        }
        self.presented = true;
        self.presents += 1;
        self.app.dirty = false;
    }

    fn minimised(&self) -> bool {
        let size = self.window.inner_size();
        size.width == 0 || size.height == 0 || self.window.is_minimized() == Some(true)
    }

    /// Sleeps off the rest of the refresh interval when `vsync` was requested. A minimised window is
    /// always held to 30 frames per second, even without vsync, so a hidden game does not spin a core.
    fn pace(&mut self) {
        let minimised = self.minimised();
        if !self.vsync && !minimised {
            self.pacer.reset();
            return;
        }
        let hz = if minimised {
            30.0
        } else {
            if self.frames_since_refresh_query >= 120 {
                self.frames_since_refresh_query = 0;
                let millihertz =
                    self.window.current_monitor().and_then(|m| m.refresh_rate_millihertz()).unwrap_or(60_000);
                self.refresh_hz = f64::from(millihertz.clamp(24_000, 360_000)) / 1000.0;
            }
            self.frames_since_refresh_query += 1;
            self.refresh_hz
        };
        self.pacer.set_hz(hz);
        let t = Instant::now();
        self.pacer.wait();
        self.waited += t.elapsed();
    }
}

/// Linux and Windows refuse an event loop off the main thread unless told otherwise; games and
/// tests both run theirs wherever they like.
fn allow_any_thread(builder: &mut winit::event_loop::EventLoopBuilder<()>) {
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android", target_os = "ios"))))]
    {
        use winit::platform::{wayland::EventLoopBuilderExtWayland, x11::EventLoopBuilderExtX11};
        EventLoopBuilderExtX11::with_any_thread(builder, true);
        EventLoopBuilderExtWayland::with_any_thread(builder, true);
    }
    #[cfg(windows)]
    {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        builder.with_any_thread(true);
    }
    #[cfg(not(any(windows, all(unix, not(any(target_os = "macos", target_os = "android", target_os = "ios"))))))]
    let _ = builder;
}

impl Renderer for WindowRenderer {
    fn name(&self) -> &'static str {
        "software-window"
    }

    fn width(&self) -> i32 {
        self.inner.width()
    }

    fn height(&self) -> i32 {
        self.inner.height()
    }

    fn create_texture(&mut self, img: &Image) -> TextureId {
        self.inner.create_texture(img)
    }

    fn destroy_texture(&mut self, id: TextureId) {
        self.inner.destroy_texture(id);
    }

    fn update_texture(&mut self, id: TextureId, img: &Image) -> bool {
        self.inner.update_texture(id, img)
    }

    fn begin_frame(&mut self, clear: Color) {
        self.inner.begin_frame(clear);
    }

    fn end_frame(&mut self) {
        self.inner.end_frame();
        // An unchanged picture is not copied and presented again (an idle scene costs almost nothing);
        // exposing or resizing the window, or the first frame, still presents.
        if !self.inner.stats().skipped_unchanged || self.app.dirty || !self.presented {
            self.present();
        }
        self.pace();
    }

    fn fill_rect(&mut self, r: Rect, c: Color) {
        self.inner.fill_rect(r, c);
    }

    fn draw_line(&mut self, a: Vec2, b: Vec2, c: Color) {
        self.inner.draw_line(a, b, c);
    }

    fn fill_circle(&mut self, center: Vec2, radius: f32, c: Color) {
        self.inner.fill_circle(center, radius, c);
    }

    fn draw_texture(&mut self, tex: TextureId, src: IRect, dst: Rect, tint: Color, flip_x: bool, flip_y: bool) {
        self.inner.draw_texture(tex, src, dst, tint, flip_x, flip_y);
    }

    fn draw_sprites(&mut self, sprites: &[SpriteInstance]) {
        self.inner.draw_sprites(sprites);
    }

    fn set_render_scale(&mut self, scale: f32) {
        self.inner.set_render_scale(scale);
    }

    fn render_scale(&self) -> f32 {
        self.inner.render_scale()
    }

    fn set_thread_count(&mut self, threads: usize) {
        self.inner.set_thread_count(threads);
    }

    fn stats(&self) -> RenderStats {
        self.inner.stats()
    }

    fn take_pacing_wait_ms(&mut self) -> f64 {
        std::mem::take(&mut self.waited).as_secs_f64() * 1000.0
    }

    fn flush(&mut self) {
        self.inner.flush();
    }

    fn capture(&mut self) -> Option<Image> {
        self.inner.capture()
    }

    fn poll_events(&mut self, input: &mut Input) -> bool {
        let _ = self.event_loop.pump_app_events(Some(Duration::ZERO), &mut self.app);
        let geometry = self.current_fit();
        let (w, h) = (self.inner.width(), self.inner.height());
        for ev in std::mem::take(&mut self.app.events) {
            match ev {
                Event::Key(key, down) => {
                    input.set_key(key, down);
                    if down && !self.held_keys.contains(&key) {
                        self.held_keys.push(key);
                    } else if !down {
                        self.held_keys.retain(|&k| k != key);
                    }
                }
                Event::Button(button, down) => {
                    input.set_mouse_pos(to_logical(self.cursor, geometry, w, h));
                    input.set_mouse_button(button, down);
                    if down && !self.held_buttons.contains(&button) {
                        self.held_buttons.push(button);
                    } else if !down {
                        self.held_buttons.retain(|&b| b != button);
                    }
                }
                Event::Cursor(pos) => {
                    self.cursor = pos;
                    input.set_mouse_pos(to_logical(pos, geometry, w, h));
                }
                Event::Touch(id, phase, pos) => {
                    match phase {
                        WinitPhase::Started if !self.held_touches.contains(&id) => self.held_touches.push(id),
                        WinitPhase::Ended | WinitPhase::Cancelled => self.held_touches.retain(|&t| t != id),
                        _ => {}
                    }
                    input.apply(touch_event(id, phase, pos, geometry, w, h));
                }
                Event::Blur => {
                    // the window lost focus: fingers the system will no longer report are cancelled, not lifted
                    for id in self.held_touches.drain(..) {
                        input.set_touch(id, TouchPhase::Cancel, Vec2::new(f32::NAN, f32::NAN));
                    }
                    for key in self.held_keys.drain(..) {
                        input.set_key(key, false);
                    }
                    for button in self.held_buttons.drain(..) {
                        input.set_mouse_button(button, false);
                    }
                }
            }
        }
        if self.app.dirty {
            self.present(); // exposed or resized between frames: show the last picture again
        }
        !self.app.close_requested
    }

    fn set_title(&mut self, title: &str) {
        self.window.set_title(title);
    }

    fn font_texture(&self) -> TextureId {
        self.inner.font_texture()
    }

    fn set_font_texture(&mut self, id: TextureId) {
        self.inner.set_font_texture(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_letterboxes_and_centres() {
        assert_eq!(fit(640, 360, 640, 360), (0, 0, 640, 360));
        assert_eq!(fit(1280, 720, 640, 360), (0, 0, 1280, 720));
        // a taller window: bars above and below
        assert_eq!(fit(640, 480, 640, 360), (0, 60, 640, 360));
        // a wider window: bars left and right
        assert_eq!(fit(1000, 360, 640, 360), (180, 0, 640, 360));
        assert_eq!(fit(0, 100, 640, 360), (0, 0, 0, 0));
        assert_eq!(fit(100, 100, 0, 5), (0, 0, 0, 0));
    }

    #[test]
    fn blit_converts_rgba_to_xrgb_and_stretches() {
        // 2x1 source: red, green. Destination 4x2 with the whole window as the fit.
        let src = [0xFF00_00FF_u32, 0xFF00_FF00];
        let mut dst = vec![0xDEAD_BEEF_u32; 8];
        blit(&mut dst, 4, &src, 2, 1, (0, 0, 4, 2));
        // memory layout R,G,B,A in the low byte first: 0xFF00_00FF is R = 0xFF, A = 0xFF
        assert_eq!(dst[0], 0x00FF_0000);
        assert_eq!(dst[1], 0x00FF_0000);
        assert_eq!(dst[2], 0x0000_FF00);
        assert_eq!(dst[7], 0x0000_FF00);
    }

    #[test]
    fn blit_blacks_out_the_bars() {
        let src = [0xFFFF_FFFF_u32; 4];
        let mut dst = vec![0xFFFF_FFFF_u32; 4 * 4];
        blit(&mut dst, 4, &src, 2, 2, fit(4, 4, 4, 2));
        assert_eq!(&dst[0..4], &[0; 4], "top bar");
        assert_eq!(&dst[4..12], &[0x00FF_FFFF; 8], "picture");
        assert_eq!(&dst[12..16], &[0; 4], "bottom bar");
    }

    #[test]
    fn mouse_positions_map_back_through_the_letterbox() {
        let geometry = fit(1000, 360, 640, 360); // (180, 0, 640, 360)
        let p = to_logical(PhysicalPosition::new(180.0, 0.0), geometry, 640, 360);
        assert_eq!((p.x, p.y), (0.0, 0.0));
        let p = to_logical(PhysicalPosition::new(500.0, 180.0), geometry, 640, 360);
        assert_eq!((p.x, p.y), (320.0, 180.0));
        let double = fit(1280, 720, 640, 360);
        let p = to_logical(PhysicalPosition::new(1280.0, 720.0), double, 640, 360);
        assert_eq!((p.x, p.y), (640.0, 360.0));
    }

    #[test]
    fn fingers_map_through_the_letterbox_and_keep_their_phase() {
        let geometry = fit(1000, 360, 640, 360); // (180, 0, 640, 360)
        let at = PhysicalPosition::new(500.0, 180.0);
        let ev = |phase| touch_event(7, phase, at, geometry, 640, 360);
        let want = |phase| InputEvent::Touch { id: 7, phase, pos: vec2(320.0, 180.0) };
        assert_eq!(ev(WinitPhase::Started), want(TouchPhase::Down));
        assert_eq!(ev(WinitPhase::Moved), want(TouchPhase::Move));
        assert_eq!(ev(WinitPhase::Ended), want(TouchPhase::Up));
        assert_eq!(ev(WinitPhase::Cancelled), want(TouchPhase::Cancel));
    }

    #[test]
    fn keys_map_like_the_sdl_table() {
        assert_eq!(map_key(KeyCode::KeyA), Key::A);
        assert_eq!(map_key(KeyCode::KeyZ), Key::Z);
        assert_eq!(map_key(KeyCode::Digit0), Key::Num0);
        assert_eq!(map_key(KeyCode::Digit9), Key::Num9);
        assert_eq!(map_key(KeyCode::F12), Key::F12);
        assert_eq!(map_key(KeyCode::ArrowLeft), Key::Left);
        assert_eq!(map_key(KeyCode::Space), Key::Space);
        assert_eq!(map_key(KeyCode::ShiftRight), Key::RShift);
        assert_eq!(map_key(KeyCode::ControlLeft), Key::LCtrl);
        assert_eq!(map_key(KeyCode::Insert), Key::Unknown);
    }
}
