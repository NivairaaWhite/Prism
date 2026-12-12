//! A small immediate-mode UI: [`label`](Ui::label), [`button`](Ui::button), [`panel`](Ui::panel), and
//! [`row`](Ui::row) / [`column`](Ui::column) layout, drawn with the built-in font.
//!
//! You describe the UI again every frame, in `Scene::on_render`, and a button is just a `bool` that is `true` on the frame
//! it was clicked:
//!
//! ```
//! use prism::prelude::*;
//! # let cfg = EngineConfig { backend: Backend::Software, width: 160, height: 90, ..Default::default() };
//! # let mut e = Engine::new(cfg).unwrap();
//! let mut ui = e.ui(vec2(8.0, 8.0));
//! ui.label("COINS 3");
//! ui.row(|ui| {
//!     if ui.button("Resume") {
//!         // what a click means is the game's business: `Ui` cannot touch the world
//!     }
//!     ui.button("Quit");
//! });
//! ```
//!
//! **A `Ui` reads input and draws; it never writes simulation state.** It holds only the renderer and a shared reference to
//! the [`Input`], so it cannot reach the `World`: the game acts on the `bool` a button returns, in its own code, and the
//! UI is not part of the state hash. Layout is by hand-sized containers: widgets stack down a column or along a row, a
//! row or column is as big as what is in it, and a panel has the size you give it.
//!
//! A button is clicked when the left mouse button is *released* over it. Mouse only; the positions are the renderer's
//! (logical) pixels, which is what [`Input::mouse_pos`] reports.

use crate::input::{Input, MouseButton};
use crate::renderer::Renderer;
use crate::types::{Color, Rect, Vec2, maxf, vec2};

/// How a [`Ui`] looks. Change the fields you want on [`Ui::style`], before the widgets they apply to.
#[derive(Clone, Debug)]
pub struct UiStyle {
    /// Text size: `1.0` is the font's 6x8 pixel cell.
    pub scale: f32,
    /// Space between a panel's or button's edge and what is in it.
    pub padding: f32,
    /// Space between neighbours in a row or column.
    pub spacing: f32,
    pub text: Color,
    pub panel: Color,
    pub border: Color,
    pub button: Color,
    pub button_hover: Color,
    pub button_down: Color,
}

impl Default for UiStyle {
    fn default() -> Self {
        let rgb = Color::from_hex;
        UiStyle {
            scale: 2.0,
            padding: 6.0,
            spacing: 4.0,
            text: rgb(0xF1_F5_F9),
            panel: Color::from_hex_a(0x1B_26_3B, 0.9),
            border: rgb(0x5C_6B_8A),
            button: rgb(0x33_41_5C),
            button_hover: rgb(0x4A_5C_80),
            button_down: rgb(0x25_30_47),
        }
    }
}

/// Where the next widget goes in one row or column.
struct Frame {
    origin: Vec2,
    row: bool,
    cursor: Vec2,
    /// How far the widgets placed so far reach from `origin`.
    used: Vec2,
}

pub struct Ui<'a> {
    r: &'a mut dyn Renderer,
    input: &'a Input,
    pub style: UiStyle,
    stack: Vec<Frame>,
    last: Rect,
}

impl<'a> Ui<'a> {
    /// A UI whose widgets start at `at` and stack downwards. [`Engine::ui`](crate::engine::Engine::ui) is the usual way in.
    pub fn new(r: &'a mut dyn Renderer, input: &'a Input, at: Vec2) -> Self {
        let root = Frame { origin: at, row: false, cursor: at, used: Vec2::ZERO };
        Ui { r, input, style: UiStyle::default(), stack: vec![root], last: Rect::new(at, at) }
    }

    /// The rectangle the latest widget took (a container's, once it is finished).
    pub fn last(&self) -> Rect {
        self.last
    }

    fn cursor(&self) -> Vec2 {
        self.stack.last().map_or(Vec2::ZERO, |f| f.cursor)
    }

    /// Reserves `size` at the cursor and moves the cursor on.
    fn place(&mut self, size: Vec2) -> Rect {
        let spacing = self.style.spacing;
        let f = self.stack.last_mut().expect("the root frame is never popped");
        let rect = Rect::new(f.cursor, f.cursor + size);
        f.used = vec2(maxf(f.used.x, rect.max.x - f.origin.x), maxf(f.used.y, rect.max.y - f.origin.y));
        if f.row {
            f.cursor.x += size.x + spacing;
        } else {
            f.cursor.y += size.y + spacing;
        }
        self.last = rect;
        rect
    }

    /// Runs `f` with a new row or column starting at `origin`; the size it came to.
    fn group(&mut self, row: bool, origin: Vec2, f: impl FnOnce(&mut Self)) -> Vec2 {
        self.stack.push(Frame { origin, row, cursor: origin, used: Vec2::ZERO });
        f(self);
        self.stack.pop().map_or(Vec2::ZERO, |frame| frame.used)
    }

    /// Text on one or more lines (`\n`).
    pub fn label(&mut self, text: &str) -> Rect {
        let rect = self.place(self.r.measure_text(text, self.style.scale));
        self.r.draw_text(text, rect.min, self.style.text, self.style.scale);
        rect
    }

    /// A button; `true` on the frame the left mouse button is released over it.
    pub fn button(&mut self, text: &str) -> bool {
        let pad = vec2(self.style.padding, self.style.padding);
        let rect = self.place(self.r.measure_text(text, self.style.scale) + pad * 2.0);
        let hover = rect.contains(self.input.mouse_pos());
        let fill = match (hover, self.input.mouse_down(MouseButton::Left)) {
            (true, true) => self.style.button_down,
            (true, false) => self.style.button_hover,
            _ => self.style.button,
        };
        self.r.fill_rect(rect, fill);
        self.r.draw_rect(rect, self.style.border, 2.0);
        self.r.draw_text(text, rect.min + pad, self.style.text, self.style.scale);
        hover && self.input.mouse_released(MouseButton::Left)
    }

    /// A box of `size`, with `f`'s widgets stacked inside it (inset by the padding).
    pub fn panel(&mut self, size: Vec2, f: impl FnOnce(&mut Self)) {
        let rect = self.place(size);
        self.r.fill_rect(rect, self.style.panel);
        self.r.draw_rect(rect, self.style.border, 2.0);
        let inset = vec2(self.style.padding, self.style.padding);
        self.group(false, rect.min + inset, f);
        self.last = rect;
    }

    /// Widgets side by side. The row is as big as they are, and is one item in whatever contains it.
    pub fn row(&mut self, f: impl FnOnce(&mut Self)) {
        let size = self.group(true, self.cursor(), f);
        self.place(size);
    }

    /// Widgets one above the other, as one item.
    pub fn column(&mut self, f: impl FnOnce(&mut Self)) {
        let size = self.group(false, self.cursor(), f);
        self.place(size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Engine, EngineConfig};
    use crate::renderer::Backend;

    fn engine() -> Engine {
        let cfg =
            EngineConfig { backend: Backend::Software, width: 200, height: 120, vsync: false, ..Default::default() };
        Engine::new(cfg).unwrap()
    }

    #[test]
    fn a_column_stacks_and_a_row_goes_sideways_and_both_are_one_item() {
        let mut e = engine();
        let mut ui = e.ui(vec2(10.0, 20.0));
        ui.style.scale = 1.0; // a 6x8 cell
        let (gap, pad) = (ui.style.spacing, ui.style.padding);
        let a = ui.label("AB"); // 12 x 8
        assert_eq!((a.min, a.max), (vec2(10.0, 20.0), vec2(22.0, 28.0)));
        let b = ui.label("C\nD"); // 6 x 16
        assert_eq!(b.min, vec2(10.0, 28.0 + gap), "the next one is below, with the gap");

        let (mut x, mut y) = (Rect::new(Vec2::ZERO, Vec2::ZERO), Rect::new(Vec2::ZERO, Vec2::ZERO));
        ui.row(|ui| {
            x = ui.label("E");
            ui.button("FG"); // 12 + 2 padding, 8 + 2 padding
            y = ui.last();
        });
        assert_eq!(x.min, vec2(10.0, b.max.y + gap), "the row starts below `b`");
        assert_eq!(y.min, vec2(x.max.x + gap, x.min.y), "the button is beside the label, top aligned");
        assert_eq!(y.max - y.min, vec2(12.0 + 2.0 * pad, 8.0 + 2.0 * pad));
        let row = ui.last();
        assert_eq!((row.min, row.max), (vec2(10.0, b.max.y + gap), vec2(y.max.x, y.max.y)), "as big as what is in it");
        let after = ui.label("H");
        assert_eq!(after.min, vec2(10.0, row.max.y + gap), "and the row counted as one item");

        let mut inner = after;
        ui.row(|ui| ui.column(|ui| inner = ui.label("I")));
        assert_eq!(inner.min.x, 10.0, "containers nest");
    }

    #[test]
    fn a_panel_is_the_size_you_give_it_and_its_children_are_inset() {
        let mut e = engine();
        let mut ui = e.ui(vec2(0.0, 0.0));
        ui.style.scale = 1.0;
        let (gap, pad) = (ui.style.spacing, ui.style.padding);
        let mut inside = ui.last();
        ui.panel(vec2(100.0, 50.0), |ui| inside = ui.label("X"));
        assert_eq!((ui.last().min, ui.last().max), (vec2(0.0, 0.0), vec2(100.0, 50.0)));
        assert_eq!(inside.min, vec2(pad, pad));
        assert_eq!(ui.label("Y").min, vec2(0.0, 50.0 + gap), "the panel took 100 x 50 from its parent");
    }

    #[test]
    fn a_click_is_a_release_over_the_button_and_the_button_shows_its_state() {
        let mut e = engine();
        let corner = |e: &mut Engine, at: Vec2| {
            // draws one button at (20, 20) and reads the colour of a pixel in its padding, and whether it was clicked
            e.renderer.begin_frame(Color::BLACK);
            let clicked = {
                let mut ui = e.ui(vec2(20.0, 20.0));
                ui.button("GO")
            };
            e.renderer.flush();
            let pixel = e.renderer.capture().unwrap().get_pixel(at.x as i32, at.y as i32);
            e.renderer.end_frame();
            (clicked, pixel)
        };
        let colour = |hex: u32| hex << 8 | 0xFF; // the default style's colours, as the pixels they make
        let inside = vec2(26.0, 26.0); // inside the padding, left of the text, clear of the border
        e.input.set_mouse_pos(vec2(100.0, 100.0));
        assert_eq!(corner(&mut e, inside), (false, colour(0x33_41_5C)), "mouse elsewhere");

        e.input.set_mouse_pos(vec2(30.0, 30.0));
        assert_eq!(corner(&mut e, inside), (false, colour(0x4A_5C_80)), "hovered");
        e.input.set_mouse_button(MouseButton::Left, true);
        assert_eq!(corner(&mut e, inside), (false, colour(0x25_30_47)), "pressed is not a click yet");

        e.input.begin_frame();
        e.input.set_mouse_pos(vec2(100.0, 100.0)); // slid off, then released: no click
        e.input.set_mouse_button(MouseButton::Left, false);
        assert!(!corner(&mut e, inside).0, "released elsewhere");

        e.input.begin_frame();
        e.input.set_mouse_pos(vec2(30.0, 30.0));
        e.input.set_mouse_button(MouseButton::Left, true);
        e.input.begin_frame();
        e.input.set_mouse_button(MouseButton::Left, false);
        assert!(corner(&mut e, inside).0, "released over it");
        e.input.begin_frame();
        assert!(!corner(&mut e, inside).0, "a click lasts one frame");
    }

    #[test]
    fn text_is_drawn_in_the_text_colour_and_the_ui_leaves_the_simulation_alone() {
        let mut e = engine();
        let hash = e.state_hash();
        e.renderer.begin_frame(Color::BLACK);
        let rect = {
            let mut ui = e.ui(vec2(10.0, 10.0));
            ui.style.text = Color::from_hex(0xFF0000);
            ui.label("HELLO")
        };
        e.renderer.flush();
        let frame = e.renderer.capture().unwrap();
        let (w, h) = ((rect.max.x - rect.min.x) as i32, (rect.max.y - rect.min.y) as i32);
        let lit = (0..w * h).filter(|i| frame.get_pixel(10 + i % w, 10 + i / w) == 0xFF00_00FF).count();
        assert!(lit > 40, "{lit} red pixels in the label's rectangle");
        assert_eq!(frame.get_pixel(rect.max.x as i32 + 5, 10), 0x0000_00FF, "nothing outside it");
        assert_eq!(e.state_hash(), hash, "drawing UI is not simulation state");
    }

    #[test]
    fn a_tap_clicks_a_button_and_a_finger_the_system_took_away_does_not() {
        use crate::input::TouchPhase;
        let mut e = engine();
        let clicked = |e: &mut Engine| {
            e.renderer.begin_frame(Color::BLACK);
            let c = {
                let mut ui = e.ui(vec2(20.0, 20.0));
                ui.button("GO")
            };
            e.renderer.flush();
            e.renderer.end_frame();
            c
        };
        let on = vec2(30.0, 30.0);
        e.input.set_touch(1, TouchPhase::Down, on);
        assert!(!clicked(&mut e), "a finger down is a press, not a click");
        e.input.begin_frame();
        e.input.set_touch(1, TouchPhase::Up, on);
        assert!(clicked(&mut e), "lifting over the button clicks it");

        e.input.begin_frame();
        e.input.set_touch(2, TouchPhase::Down, on);
        e.input.begin_frame();
        e.input.set_touch(2, TouchPhase::Cancel, on);
        assert!(!clicked(&mut e), "a cancelled finger is not a click");

        e.input.begin_frame();
        e.input.set_touch(3, TouchPhase::Down, vec2(300.0, 300.0));
        e.input.begin_frame();
        e.input.set_touch(3, TouchPhase::Move, on); // slid onto the button and lifted
        e.input.set_touch(3, TouchPhase::Up, on);
        assert!(clicked(&mut e), "the click is where the finger lifts, like a mouse");

        // a second finger does not click, even over the button: only the first one plays the mouse
        e.input.begin_frame();
        e.input.set_touch(4, TouchPhase::Down, vec2(300.0, 300.0));
        e.input.set_touch(5, TouchPhase::Down, on);
        e.input.begin_frame();
        e.input.set_touch(5, TouchPhase::Up, on);
        assert!(!clicked(&mut e));
    }
}
