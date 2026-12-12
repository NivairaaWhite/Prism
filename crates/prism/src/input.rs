//! Backend-agnostic input state. Whoever has input (a window backend, a script, a test) calls `set_key`,
//! `set_mouse_*`, `set_pad_*` or [`Input::apply`]; game code reads `down` / `pressed` / `released` or named actions.
//!
//! * Keys and the mouse as before.
//! * Gamepads ([`crate::gamepad`]): up to four, each with buttons, two sticks and two triggers, a radial dead zone and
//!   edges that last one frame like keys.
//! * Touch: up to [`MAX_TOUCHES`] fingers, each with an id, its position, where it started and one-frame `started` /
//!   `ended` flags. By default the first finger also acts as the left mouse button (see
//!   [`Input::set_touch_mouse`]), so menus and [`crate::ui::Ui::button`] work with a tap. [`crate::touch`] has the
//!   virtual stick and button helpers games build on.
//! * Actions are named bindings to any mix of keys, pad buttons and stick or trigger directions
//!   ([`Source`]); [`Input::action_value`] is analog (0 to 1), [`Input::axis`] and [`Input::move_vector`] combine
//!   actions into a -1 to 1 axis or a stick-like vector. With only keys bound, every answer is exactly what it was
//!   before pads existed.

use std::collections::HashMap;

use crate::diag::did_you_mean;
use crate::gamepad::{
    AXIS_PRESS, DEFAULT_DEADZONE, MAX_PADS, PAD_AXES, PAD_BUTTONS, PadAxis, PadButton, Stick, apply_deadzone,
};
use crate::types::{Vec2, clampf, maxf};

/// One table is the single source of truth for [`Key`]: the variant, every name `--input` scripts and action files
/// accept for it (the first name is the canonical one), and the list [`KEY_NAMES`] used for suggestions. Adding a key
/// is one entry here (plus its window mapping in `window.rs`).
macro_rules! keys {
    ($($var:ident $($name:literal)+;)*) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub enum Key {
            #[default]
            Unknown = 0,
            $($var,)*
            /// Not a key: the number of variants.
            Count,
        }

        /// Every key name the parser accepts (aliases included), for suggestions and documentation.
        pub const KEY_NAMES: &[&str] = &[$($($name),+),*];

        impl Key {
            /// Case-insensitive name lookup (`"a"`, `"space"`, `"f1"`, `"esc"` ...), for command lines and data files.
            pub fn from_name(name: &str) -> Option<Key> {
                match name.to_ascii_lowercase().as_str() {
                    $($($name)|+ => Some(Key::$var),)*
                    _ => None,
                }
            }
        }
    };
}

impl Key {
    /// The `fix:` text for a word that is not a key name: a suggestion when it looks like a typo, then what is allowed.
    pub fn name_hint(word: &str) -> String {
        let guess =
            did_you_mean(word, KEY_NAMES.iter().copied()).map_or(String::new(), |k| format!("did you mean '{k}'? "));
        format!(
            "{guess}use a letter or digit, f1 to f12, left/right/up/down, space, enter, escape, tab, backspace, shift or ctrl"
        )
    }
}

keys! {
    A "a"; B "b"; C "c"; D "d"; E "e"; F "f"; G "g"; H "h"; I "i"; J "j"; K "k"; L "l"; M "m";
    N "n"; O "o"; P "p"; Q "q"; R "r"; S "s"; T "t"; U "u"; V "v"; W "w"; X "x"; Y "y"; Z "z";
    Num0 "0"; Num1 "1"; Num2 "2"; Num3 "3"; Num4 "4"; Num5 "5"; Num6 "6"; Num7 "7"; Num8 "8"; Num9 "9";
    Left "left"; Right "right"; Up "up"; Down "down"; Space "space"; Enter "enter" "return";
    Escape "escape" "esc"; Tab "tab"; Backspace "backspace";
    LShift "lshift" "shift"; RShift "rshift"; LCtrl "lctrl" "ctrl"; RCtrl "rctrl";
    F1 "f1"; F2 "f2"; F3 "f3"; F4 "f4"; F5 "f5"; F6 "f6"; F7 "f7"; F8 "f8"; F9 "f9"; F10 "f10"; F11 "f11"; F12 "f12";
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MouseButton {
    #[default]
    Left = 0,
    Middle,
    Right,
}

const KEYS: usize = Key::Count as usize;

/// One thing an action can be bound to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Key(Key),
    /// A button on any connected pad.
    Pad(PadButton),
    /// One direction of an axis on any connected pad: `negative` is the half below zero (left, up). The value is how
    /// far the stick is pushed that way after the dead zone; a trigger has only its positive half.
    PadAxis {
        axis: PadAxis,
        negative: bool,
    },
}

impl From<Key> for Source {
    fn from(k: Key) -> Source {
        Source::Key(k)
    }
}

/// How many fingers are tracked at once. A finger that lands while all slots are taken is ignored.
pub const MAX_TOUCHES: usize = 10;

/// Where the emulated mouse is parked when the system takes a finger away ([`TouchPhase::Cancel`]): far outside any
/// screen, so the release is not a click on whatever the finger was over.
const PARKED: Vec2 = Vec2 { x: -1.0e6, y: -1.0e6 };

/// What a finger did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchPhase {
    /// Landed. A `Down` for a finger that is already down counts as a `Move`.
    Down,
    Move,
    /// Lifted, at the position the event carries.
    Up,
    /// The system took the finger away (a palm, a gesture, an interruption). Like `Up`, but the emulated mouse does
    /// not click.
    Cancel,
}

/// One finger on the screen, in screen (logical) pixels. A finger that lifts stays readable for the rest of that
/// frame with `ended` set, then it is gone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Touch {
    /// The id the backend or script gave the finger; it identifies it until it lifts.
    pub id: u64,
    pub pos: Vec2,
    /// Where it landed.
    pub start: Vec2,
    /// Landed this frame.
    pub started: bool,
    /// Lifted (or was cancelled) this frame.
    pub ended: bool,
}

/// A change of input state, as a script or a backend reports it. [`Input::apply`] performs it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputEvent {
    Key {
        key: Key,
        down: bool,
    },
    /// Also connects the pad if it was not.
    PadButton {
        pad: u8,
        button: PadButton,
        down: bool,
    },
    /// Also connects the pad if it was not. Sticks -1 to 1 (+Y down), triggers 0 to 1; other values are clamped.
    PadAxis {
        pad: u8,
        axis: PadAxis,
        value: f32,
    },
    /// Unplugging releases everything the pad held and centres its sticks.
    PadConnected {
        pad: u8,
        connected: bool,
    },
    /// A finger. `pos` is in screen (logical) pixels. `Down` and `Move` with a position that is not finite are
    /// ignored; an `Up` or `Cancel` with one lifts the finger where it was.
    Touch {
        id: u64,
        phase: TouchPhase,
        pos: Vec2,
    },
}

/// One gamepad's state.
#[derive(Clone, Copy, Debug)]
struct Pad {
    connected: bool,
    down: [bool; PAD_BUTTONS],
    pressed: [bool; PAD_BUTTONS],
    released: [bool; PAD_BUTTONS],
    axes: [f32; PAD_AXES],
    /// The axes as they were at the start of this frame, for the edges of axis-bound actions.
    prev_axes: [f32; PAD_AXES],
}

impl Default for Pad {
    fn default() -> Self {
        Pad {
            connected: false,
            down: [false; PAD_BUTTONS],
            pressed: [false; PAD_BUTTONS],
            released: [false; PAD_BUTTONS],
            axes: [0.0; PAD_AXES],
            prev_axes: [0.0; PAD_AXES],
        }
    }
}

#[derive(Clone, Debug)]
pub struct Input {
    down: [bool; KEYS],
    pressed: [bool; KEYS],
    released: [bool; KEYS],
    mouse_down: [bool; 3],
    mouse_pressed: [bool; 3],
    mouse_released: [bool; 3],
    mouse_pos: Vec2,
    pads: [Pad; MAX_PADS],
    deadzone: f32,
    touches: [Option<Touch>; MAX_TOUCHES],
    /// A finger has been seen since this `Input` was made: the device has a touch screen.
    touch_seen: bool,
    /// Whether the first finger also plays the left mouse button.
    touch_mouse: bool,
    /// The finger that is playing the mouse right now.
    mouse_finger: Option<u64>,
    actions: HashMap<String, Vec<Source>>,
}

impl Default for Input {
    fn default() -> Self {
        Input {
            down: [false; KEYS],
            pressed: [false; KEYS],
            released: [false; KEYS],
            mouse_down: [false; 3],
            mouse_pressed: [false; 3],
            mouse_released: [false; 3],
            mouse_pos: Vec2::ZERO,
            pads: [Pad::default(); MAX_PADS],
            deadzone: DEFAULT_DEADZONE,
            touches: [None; MAX_TOUCHES],
            touch_seen: false,
            touch_mouse: true,
            mouse_finger: None,
            actions: HashMap::new(),
        }
    }
}

impl Input {
    /// Clears the per-frame edge flags (pressed / released). The engine calls this once per frame.
    pub fn begin_frame(&mut self) {
        self.pressed = [false; KEYS];
        self.released = [false; KEYS];
        self.mouse_pressed = [false; 3];
        self.mouse_released = [false; 3];
        for pad in &mut self.pads {
            pad.pressed = [false; PAD_BUTTONS];
            pad.released = [false; PAD_BUTTONS];
            pad.prev_axes = pad.axes;
        }
        for slot in &mut self.touches {
            match slot {
                Some(t) if t.ended => *slot = None,
                Some(t) => t.started = false,
                None => {}
            }
        }
    }

    /// Performs one [`InputEvent`].
    pub fn apply(&mut self, event: InputEvent) {
        match event {
            InputEvent::Key { key, down } => self.set_key(key, down),
            InputEvent::PadButton { pad, button, down } => self.set_pad_button(usize::from(pad), button, down),
            InputEvent::PadAxis { pad, axis, value } => self.set_pad_axis(usize::from(pad), axis, value),
            InputEvent::PadConnected { pad, connected } => self.set_pad_connected(usize::from(pad), connected),
            InputEvent::Touch { id, phase, pos } => self.set_touch(id, phase, pos),
        }
    }

    pub fn set_key(&mut self, k: Key, is_down: bool) {
        let i = k as usize;
        if k == Key::Unknown || i >= KEYS {
            return;
        }
        if is_down && !self.down[i] {
            self.pressed[i] = true;
        }
        if !is_down && self.down[i] {
            self.released[i] = true;
        }
        self.down[i] = is_down;
    }

    pub fn set_mouse_button(&mut self, b: MouseButton, is_down: bool) {
        let i = b as usize;
        if is_down && !self.mouse_down[i] {
            self.mouse_pressed[i] = true;
        }
        if !is_down && self.mouse_down[i] {
            self.mouse_released[i] = true;
        }
        self.mouse_down[i] = is_down;
    }

    pub fn set_mouse_pos(&mut self, p: Vec2) {
        self.mouse_pos = p;
    }

    pub fn down(&self, k: Key) -> bool {
        self.down[k as usize]
    }
    pub fn pressed(&self, k: Key) -> bool {
        self.pressed[k as usize]
    }
    pub fn released(&self, k: Key) -> bool {
        self.released[k as usize]
    }
    pub fn mouse_down(&self, b: MouseButton) -> bool {
        self.mouse_down[b as usize]
    }
    pub fn mouse_pressed(&self, b: MouseButton) -> bool {
        self.mouse_pressed[b as usize]
    }
    pub fn mouse_released(&self, b: MouseButton) -> bool {
        self.mouse_released[b as usize]
    }
    /// In screen (logical) pixels.
    pub fn mouse_pos(&self) -> Vec2 {
        self.mouse_pos
    }

    // ---- gamepads ----

    /// A pad is plugged in or unplugged. Unplugging releases its buttons (with the release edge) and centres its axes.
    /// A pad number past [`MAX_PADS`] is ignored.
    pub fn set_pad_connected(&mut self, pad: usize, connected: bool) {
        let Some(p) = self.pads.get_mut(pad) else { return };
        if !connected {
            for i in 0..PAD_BUTTONS {
                if p.down[i] {
                    p.released[i] = true;
                }
            }
            p.down = [false; PAD_BUTTONS];
            p.axes = [0.0; PAD_AXES];
        }
        p.connected = connected;
    }

    pub fn set_pad_button(&mut self, pad: usize, button: PadButton, is_down: bool) {
        let Some(p) = self.pads.get_mut(pad) else { return };
        p.connected = true;
        let i = button as usize;
        if is_down && !p.down[i] {
            p.pressed[i] = true;
        }
        if !is_down && p.down[i] {
            p.released[i] = true;
        }
        p.down[i] = is_down;
    }

    /// Sticks -1 to 1, triggers 0 to 1. NaN reads as 0 and anything outside the range is clamped.
    pub fn set_pad_axis(&mut self, pad: usize, axis: PadAxis, value: f32) {
        let Some(p) = self.pads.get_mut(pad) else { return };
        p.connected = true;
        let (lo, v) = if axis.stick().is_some() { (-1.0, value) } else { (0.0, value) };
        p.axes[axis as usize] = if v.is_nan() { 0.0 } else { clampf(v, lo, 1.0) };
    }

    /// The radius of the stick dead zone, 0 to 0.95 (a new `Input` has [`DEFAULT_DEADZONE`]). Values outside that
    /// range, and NaN, leave it unchanged.
    pub fn set_pad_deadzone(&mut self, deadzone: f32) {
        if (0.0..=0.95).contains(&deadzone) {
            self.deadzone = deadzone;
        }
    }

    pub fn pad_deadzone(&self) -> f32 {
        self.deadzone
    }

    pub fn pad_connected(&self, pad: usize) -> bool {
        self.pads.get(pad).is_some_and(|p| p.connected)
    }

    /// How many pads are plugged in.
    pub fn pads_connected(&self) -> usize {
        self.pads.iter().filter(|p| p.connected).count()
    }

    pub fn pad_down(&self, pad: usize, b: PadButton) -> bool {
        self.pads.get(pad).is_some_and(|p| p.down[b as usize])
    }

    pub fn pad_pressed(&self, pad: usize, b: PadButton) -> bool {
        self.pads.get(pad).is_some_and(|p| p.pressed[b as usize])
    }

    pub fn pad_released(&self, pad: usize, b: PadButton) -> bool {
        self.pads.get(pad).is_some_and(|p| p.released[b as usize])
    }

    /// A stick with the dead zone applied: length 0 to 1, +Y down.
    pub fn pad_stick(&self, pad: usize, stick: Stick) -> Vec2 {
        self.pads.get(pad).map_or(Vec2::ZERO, |p| stick_of(&p.axes, stick, self.deadzone))
    }

    /// A trigger, 0 to 1.
    pub fn pad_trigger(&self, pad: usize, axis: PadAxis) -> f32 {
        match (axis.stick(), self.pads.get(pad)) {
            (None, Some(p)) => p.axes[axis as usize],
            _ => 0.0,
        }
    }

    /// An axis as games read it: a stick component after the dead zone, or a trigger.
    pub fn pad_axis(&self, pad: usize, axis: PadAxis) -> f32 {
        self.pads.get(pad).map_or(0.0, |p| axis_of(&p.axes, axis, self.deadzone))
    }

    // ---- touch ----

    /// A finger lands, moves or lifts. While [`Input::touch_mouse`] is on (the default) the first finger to land
    /// also moves the mouse and holds the left button until it lifts; fingers that land meanwhile do not touch the
    /// mouse.
    pub fn set_touch(&mut self, id: u64, phase: TouchPhase, pos: Vec2) {
        let finite = pos.x.is_finite() && pos.y.is_finite();
        let live = self.touches.iter().position(|t| t.is_some_and(|t| t.id == id && !t.ended));
        match (phase, live) {
            (TouchPhase::Down | TouchPhase::Move, _) if !finite => {}
            (TouchPhase::Down, None) => {
                self.touch_seen = true;
                // a finger that lifted this frame and lands again under the same id replaces its old slot
                let slot = self
                    .touches
                    .iter()
                    .position(|t| t.is_some_and(|t| t.id == id))
                    .or_else(|| self.touches.iter().position(Option::is_none));
                let Some(slot) = slot else { return };
                self.touches[slot] = Some(Touch { id, pos, start: pos, started: true, ended: false });
                if self.touch_mouse && self.mouse_finger.is_none() {
                    self.mouse_finger = Some(id);
                    self.set_mouse_pos(pos);
                    self.set_mouse_button(MouseButton::Left, true);
                }
            }
            (TouchPhase::Down | TouchPhase::Move, Some(i)) => {
                if let Some(t) = &mut self.touches[i] {
                    t.pos = pos;
                }
                if self.mouse_finger == Some(id) {
                    self.set_mouse_pos(pos);
                }
            }
            (TouchPhase::Up | TouchPhase::Cancel, Some(i)) => {
                let Some(t) = &mut self.touches[i] else { return };
                if finite {
                    t.pos = pos;
                }
                t.ended = true;
                let at = t.pos;
                if self.mouse_finger == Some(id) {
                    self.mouse_finger = None;
                    self.set_mouse_pos(if phase == TouchPhase::Cancel { PARKED } else { at });
                    self.set_mouse_button(MouseButton::Left, false);
                }
            }
            (TouchPhase::Move | TouchPhase::Up | TouchPhase::Cancel, None) => {}
        }
    }

    /// Whether the first finger also plays the left mouse button (default: yes). A game with its own touch controls
    /// switches this off while they are on screen, so a finger on the steering stick does not also click and aim.
    /// Switching it off while that finger is down lifts the emulated button where it stands.
    pub fn set_touch_mouse(&mut self, on: bool) {
        self.touch_mouse = on;
        if !on && self.mouse_finger.take().is_some() {
            self.set_mouse_button(MouseButton::Left, false);
        }
    }

    pub fn touch_mouse(&self) -> bool {
        self.touch_mouse
    }

    /// A finger has touched the screen at least once: the player has a touch screen. Games show touch controls only
    /// then.
    pub fn touch_used(&self) -> bool {
        self.touch_seen
    }

    /// How many fingers are down (one that lifted this frame no longer counts).
    pub fn touch_count(&self) -> usize {
        self.touches.iter().flatten().filter(|t| !t.ended).count()
    }

    /// Every finger down, plus those that lifted this frame (`ended`). A new finger takes the first free slot, so the
    /// order is stable for as long as a finger is down.
    pub fn touches(&self) -> impl Iterator<Item = Touch> + '_ {
        self.touches.iter().flatten().copied()
    }

    pub fn touch(&self, id: u64) -> Option<Touch> {
        self.touches().find(|t| t.id == id)
    }

    // ---- action mapping ----

    /// Binds (or rebinds) a named action to any of `keys`.
    pub fn bind(&mut self, action: &str, keys: &[Key]) {
        self.actions.insert(action.to_owned(), keys.iter().map(|&k| Source::Key(k)).collect());
    }

    /// Binds (or rebinds) a named action to any mix of keys, pad buttons and stick or trigger directions.
    pub fn bind_sources(&mut self, action: &str, sources: &[Source]) {
        self.actions.insert(action.to_owned(), sources.to_vec());
    }

    /// Whether any source of the action is down (a stick direction or trigger counts from [`AXIS_PRESS`]).
    pub fn action_down(&self, action: &str) -> bool {
        self.actions.get(action).is_some_and(|src| src.iter().any(|&s| self.source_down(s)))
    }

    /// Went down this frame.
    pub fn action_pressed(&self, action: &str) -> bool {
        self.actions.get(action).is_some_and(|src| src.iter().any(|&s| self.source_edge(s, true)))
    }

    /// Went up this frame.
    pub fn action_released(&self, action: &str) -> bool {
        self.actions.get(action).is_some_and(|src| src.iter().any(|&s| self.source_edge(s, false)))
    }

    /// 0 to 1: 1 while a key or button is down, how far a stick is pushed or a trigger pulled, the largest over every
    /// source of the action. An unbound action is 0.
    pub fn action_value(&self, action: &str) -> f32 {
        self.actions.get(action).map_or(0.0, |src| src.iter().fold(0.0, |v, &s| maxf(v, self.source_value(s))))
    }

    /// -1 to 1 from two actions: `positive - negative`. Keys give exactly -1, 0 or 1; a stick gives everything between.
    pub fn axis(&self, negative: &str, positive: &str) -> f32 {
        clampf(self.action_value(positive) - self.action_value(negative), -1.0, 1.0)
    }

    /// Two axes as a vector whose length never exceeds 1: `(axis(left, right), axis(up, down))`, shortened to length 1
    /// when it is longer (so four keys give a diagonal as fast as a straight line, and a stick gives its own length).
    pub fn move_vector(&self, left: &str, right: &str, up: &str, down: &str) -> Vec2 {
        let v = Vec2::new(self.axis(left, right), self.axis(up, down));
        if v.length() > 1.0 { v.normalized() } else { v }
    }

    fn source_down(&self, s: Source) -> bool {
        match s {
            Source::Key(k) => self.down[k as usize],
            Source::Pad(b) => self.pads.iter().any(|p| p.down[b as usize]),
            Source::PadAxis { .. } => self.source_value(s) >= AXIS_PRESS,
        }
    }

    /// Whether the source went down (`press`) or up this frame.
    fn source_edge(&self, s: Source, press: bool) -> bool {
        match s {
            Source::Key(k) => {
                let flags = if press { &self.pressed } else { &self.released };
                flags[k as usize]
            }
            Source::Pad(b) => self.pads.iter().any(|p| {
                let flags = if press { &p.pressed } else { &p.released };
                flags[b as usize]
            }),
            Source::PadAxis { axis, negative } => self.pads.iter().any(|p| {
                let now = direction(&p.axes, axis, negative, self.deadzone) >= AXIS_PRESS;
                let before = direction(&p.prev_axes, axis, negative, self.deadzone) >= AXIS_PRESS;
                now != before && now == press
            }),
        }
    }

    fn source_value(&self, s: Source) -> f32 {
        match s {
            Source::Key(k) => f32::from(u8::from(self.down[k as usize])),
            Source::Pad(b) => f32::from(u8::from(self.pads.iter().any(|p| p.down[b as usize]))),
            Source::PadAxis { axis, negative } => {
                self.pads.iter().fold(0.0, |v, p| maxf(v, direction(&p.axes, axis, negative, self.deadzone)))
            }
        }
    }
}

/// A stick of `axes` with the dead zone applied.
fn stick_of(axes: &[f32; PAD_AXES], stick: Stick, deadzone: f32) -> Vec2 {
    let (x, y) = match stick {
        Stick::Left => (PadAxis::LeftX, PadAxis::LeftY),
        Stick::Right => (PadAxis::RightX, PadAxis::RightY),
    };
    apply_deadzone(Vec2::new(axes[x as usize], axes[y as usize]), deadzone)
}

fn axis_of(axes: &[f32; PAD_AXES], axis: PadAxis, deadzone: f32) -> f32 {
    match axis.stick() {
        Some(stick) => {
            let v = stick_of(axes, stick, deadzone);
            if axis.is_x() { v.x } else { v.y }
        }
        None => axes[axis as usize],
    }
}

/// How far `axes` push one way along `axis`, 0 to 1.
fn direction(axes: &[f32; PAD_AXES], axis: PadAxis, negative: bool, deadzone: f32) -> f32 {
    let v = axis_of(axes, axis, deadzone);
    maxf(0.0, if negative { -v } else { v })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_last_one_frame() {
        let mut i = Input::default();
        i.set_key(Key::A, true);
        assert!(i.down(Key::A) && i.pressed(Key::A) && !i.released(Key::A));
        i.set_key(Key::A, true); // auto-repeat: no new edge
        i.begin_frame();
        assert!(i.down(Key::A) && !i.pressed(Key::A));
        i.set_key(Key::A, false);
        assert!(!i.down(Key::A) && i.released(Key::A));
        i.begin_frame();
        assert!(!i.released(Key::A));
        i.set_key(Key::Unknown, true);
        assert!(!i.down(Key::Unknown));
    }

    #[test]
    fn mouse_edges_and_position() {
        let mut i = Input::default();
        i.set_mouse_pos(Vec2::new(10.0, 20.0));
        i.set_mouse_button(MouseButton::Right, true);
        assert!(i.mouse_pressed(MouseButton::Right) && i.mouse_down(MouseButton::Right));
        assert!(!i.mouse_down(MouseButton::Left));
        i.begin_frame();
        i.set_mouse_button(MouseButton::Right, false);
        assert!(i.mouse_released(MouseButton::Right));
        assert_eq!(i.mouse_pos(), Vec2::new(10.0, 20.0));
    }

    #[test]
    fn actions_and_axes() {
        let mut i = Input::default();
        i.bind("left", &[Key::A, Key::Left]);
        i.bind("right", &[Key::D, Key::Right]);
        assert_eq!(i.axis("left", "right"), 0.0);
        i.set_key(Key::Left, true);
        assert!(i.action_down("left") && i.action_pressed("left"));
        assert_eq!(i.axis("left", "right"), -1.0);
        i.set_key(Key::D, true);
        assert_eq!(i.axis("left", "right"), 0.0, "both held cancel out");
        assert!(!i.action_down("unbound"));
        i.bind("left", &[Key::Q]); // rebinding replaces
        assert!(!i.action_down("left"));
        i.begin_frame();
        i.set_key(Key::Left, false);
        i.bind("left", &[Key::Left]);
        assert!(i.action_released("left"));
    }

    // ---- touch ----

    fn v(x: f32, y: f32) -> Vec2 {
        Vec2::new(x, y)
    }

    #[test]
    fn a_finger_lands_moves_and_lifts_with_one_frame_flags() {
        let mut i = Input::default();
        assert!(!i.touch_used() && i.touch_count() == 0 && i.touch(1).is_none());
        i.set_touch(1, TouchPhase::Down, v(10.0, 20.0));
        let t = i.touch(1).unwrap();
        assert_eq!((t.pos, t.start, t.started, t.ended), (v(10.0, 20.0), v(10.0, 20.0), true, false));
        assert!(i.touch_used() && i.touch_count() == 1);

        i.begin_frame();
        i.set_touch(1, TouchPhase::Move, v(30.0, 40.0));
        let t = i.touch(1).unwrap();
        assert_eq!((t.pos, t.start, t.started), (v(30.0, 40.0), v(10.0, 20.0), false));

        i.begin_frame();
        i.set_touch(1, TouchPhase::Up, v(31.0, 41.0));
        let t = i.touch(1).unwrap();
        assert!(t.ended && t.pos == v(31.0, 41.0), "readable for the frame it lifted in");
        assert_eq!(i.touch_count(), 0, "but no longer down");
        i.begin_frame();
        assert!(i.touch(1).is_none() && i.touches().count() == 0);
        assert!(i.touch_used(), "the screen has been touched, so it stays a touch device");
    }

    #[test]
    fn touches_that_make_no_sense_change_nothing() {
        let mut i = Input::default();
        i.set_touch(1, TouchPhase::Move, v(1.0, 1.0)); // never landed
        i.set_touch(1, TouchPhase::Up, v(1.0, 1.0));
        i.set_touch(1, TouchPhase::Down, v(f32::NAN, 0.0)); // not a place
        i.set_touch(1, TouchPhase::Down, v(0.0, f32::INFINITY));
        assert!(i.touches().count() == 0 && !i.touch_used());

        i.set_touch(2, TouchPhase::Down, v(5.0, 5.0));
        i.set_touch(2, TouchPhase::Move, v(f32::NAN, 9.0)); // ignored: it stays where it was
        assert_eq!(i.touch(2).unwrap().pos, v(5.0, 5.0));
        i.set_touch(2, TouchPhase::Down, v(6.0, 6.0)); // a second Down is a Move
        assert_eq!((i.touches().count(), i.touch(2).unwrap().pos), (1, v(6.0, 6.0)));
        i.set_touch(2, TouchPhase::Up, v(f32::NAN, f32::NAN)); // a lift with no place keeps the last one
        assert_eq!(i.touch(2).unwrap().pos, v(6.0, 6.0));
    }

    #[test]
    fn ten_fingers_fit_and_the_eleventh_is_ignored() {
        let mut i = Input::default();
        for id in 0..12u64 {
            i.set_touch(id, TouchPhase::Down, v(id as f32, 0.0));
        }
        assert_eq!(i.touch_count(), MAX_TOUCHES);
        assert!(i.touch(9).is_some() && i.touch(10).is_none() && i.touch(11).is_none());
        i.set_touch(3, TouchPhase::Up, v(3.0, 0.0));
        i.begin_frame(); // the slot is free again
        i.set_touch(10, TouchPhase::Down, v(10.0, 0.0));
        assert!(i.touch(10).is_some() && i.touch_count() == MAX_TOUCHES);
        // a lifted finger's id can come back in the same frame
        i.set_touch(10, TouchPhase::Up, v(10.0, 0.0));
        i.set_touch(10, TouchPhase::Down, v(50.0, 0.0));
        let again = i.touch(10).unwrap();
        assert!(again.started && !again.ended && again.start == v(50.0, 0.0));
        assert_eq!(i.touches().filter(|t| t.id == 10).count(), 1);
    }

    #[test]
    fn the_first_finger_plays_the_mouse_and_later_ones_do_not() {
        let mut i = Input::default();
        i.set_touch(1, TouchPhase::Down, v(100.0, 50.0));
        assert!(i.mouse_down(MouseButton::Left) && i.mouse_pressed(MouseButton::Left));
        assert_eq!(i.mouse_pos(), v(100.0, 50.0));

        i.set_touch(2, TouchPhase::Down, v(300.0, 300.0)); // a second finger leaves the mouse alone
        i.set_touch(2, TouchPhase::Move, v(310.0, 300.0));
        assert_eq!(i.mouse_pos(), v(100.0, 50.0));
        i.set_touch(1, TouchPhase::Move, v(110.0, 60.0));
        assert_eq!(i.mouse_pos(), v(110.0, 60.0));

        i.begin_frame();
        i.set_touch(1, TouchPhase::Up, v(112.0, 61.0)); // the mouse button follows the first finger, not the last
        assert!(!i.mouse_down(MouseButton::Left) && i.mouse_released(MouseButton::Left));
        assert_eq!(i.mouse_pos(), v(112.0, 61.0), "released where the finger lifted: a click on what was under it");
        i.set_touch(2, TouchPhase::Move, v(5.0, 5.0));
        assert_eq!(i.mouse_pos(), v(112.0, 61.0), "finger 2 never became the mouse");

        // a new finger is the mouse again once the first one is gone
        i.begin_frame();
        i.set_touch(3, TouchPhase::Down, v(7.0, 8.0));
        assert!(i.mouse_down(MouseButton::Left) && i.mouse_pos() == v(7.0, 8.0));
    }

    #[test]
    fn a_cancelled_finger_lifts_the_mouse_without_a_click_target() {
        let mut i = Input::default();
        i.set_touch(1, TouchPhase::Down, v(100.0, 50.0));
        i.begin_frame();
        i.set_touch(1, TouchPhase::Cancel, v(100.0, 50.0));
        assert!(i.mouse_released(MouseButton::Left) && !i.mouse_down(MouseButton::Left));
        let p = i.mouse_pos();
        assert!(p.x < -1000.0 && p.y < -1000.0 && p.x.is_finite(), "parked far off screen, not over a button: {p:?}");
        assert!(i.touch(1).unwrap().ended);
    }

    #[test]
    fn touch_can_be_kept_away_from_the_mouse() {
        let mut i = Input::default();
        i.set_touch_mouse(false);
        assert!(!i.touch_mouse());
        i.set_touch(1, TouchPhase::Down, v(100.0, 50.0));
        i.set_touch(1, TouchPhase::Move, v(120.0, 50.0));
        i.set_touch(1, TouchPhase::Up, v(120.0, 50.0));
        assert!(!i.mouse_pressed(MouseButton::Left) && !i.mouse_released(MouseButton::Left));
        assert_eq!(i.mouse_pos(), Vec2::ZERO);
        assert!(i.touch_used());

        // switching it off under a finger that is playing the mouse lifts the button, so nothing stays pressed
        let mut i = Input::default();
        i.set_touch(1, TouchPhase::Down, v(100.0, 50.0));
        i.begin_frame();
        i.set_touch_mouse(false);
        assert!(!i.mouse_down(MouseButton::Left) && i.mouse_released(MouseButton::Left));
        i.set_touch(1, TouchPhase::Move, v(300.0, 50.0)); // the finger no longer drags the pointer
        i.set_touch(1, TouchPhase::Up, v(300.0, 50.0));
        assert_eq!(i.mouse_pos(), v(100.0, 50.0));
        i.begin_frame();
        i.set_touch_mouse(true);
        i.set_touch(2, TouchPhase::Down, v(1.0, 2.0));
        assert!(i.mouse_down(MouseButton::Left));
    }

    #[test]
    fn touch_events_apply_like_calls() {
        let mut i = Input::default();
        i.apply(InputEvent::Touch { id: 4, phase: TouchPhase::Down, pos: v(1.0, 2.0) });
        assert_eq!(i.touch(4).unwrap().pos, v(1.0, 2.0));
        i.apply(InputEvent::Touch { id: 4, phase: TouchPhase::Up, pos: v(1.0, 2.0) });
        assert!(i.touch(4).unwrap().ended);
    }

    #[test]
    fn key_names() {
        assert_eq!(Key::from_name("a"), Some(Key::A));
        assert_eq!(Key::from_name("Z"), Some(Key::Z));
        assert_eq!(Key::from_name("7"), Some(Key::Num7));
        assert_eq!(Key::from_name("F12"), Some(Key::F12));
        assert_eq!(Key::from_name("f13"), None);
        assert_eq!(Key::from_name("f01"), None, "exact names only");
        assert_eq!(Key::from_name("f+1"), None);
        assert_eq!(Key::from_name("rctrl"), Some(Key::RCtrl));
        assert_eq!(Key::from_name("Ctrl"), Some(Key::LCtrl));
        assert_eq!(Key::from_name("Space"), Some(Key::Space));
        assert_eq!(Key::from_name("esc"), Some(Key::Escape));
        assert_eq!(Key::from_name("bogus"), None);
        assert_eq!(Key::from_name(""), None);
    }

    fn pad_input() -> Input {
        let mut i = Input::default();
        i.bind_sources("jump", &[Source::Key(Key::Space), Source::Pad(PadButton::South)]);
        i.bind_sources(
            "left",
            &[
                Source::Key(Key::A),
                Source::PadAxis { axis: PadAxis::LeftX, negative: true },
                Source::Pad(PadButton::DPadLeft),
            ],
        );
        i.bind_sources(
            "right",
            &[
                Source::Key(Key::D),
                Source::PadAxis { axis: PadAxis::LeftX, negative: false },
                Source::Pad(PadButton::DPadRight),
            ],
        );
        i.bind_sources("up", &[Source::Key(Key::W), Source::PadAxis { axis: PadAxis::LeftY, negative: true }]);
        i.bind_sources("down", &[Source::Key(Key::S), Source::PadAxis { axis: PadAxis::LeftY, negative: false }]);
        i.bind_sources(
            "fire",
            &[Source::Pad(PadButton::RightShoulder), Source::PadAxis { axis: PadAxis::RightTrigger, negative: false }],
        );
        i
    }

    #[test]
    fn pad_buttons_have_edges_and_an_event_plugs_the_pad_in() {
        let mut i = Input::default();
        assert!(!i.pad_connected(0) && i.pads_connected() == 0);
        i.apply(InputEvent::PadButton { pad: 0, button: PadButton::South, down: true });
        assert!(i.pad_connected(0) && i.pad_down(0, PadButton::South) && i.pad_pressed(0, PadButton::South));
        assert!(!i.pad_down(1, PadButton::South), "another pad is another pad");
        i.begin_frame();
        assert!(i.pad_down(0, PadButton::South) && !i.pad_pressed(0, PadButton::South));
        i.set_pad_button(0, PadButton::South, true); // repeat: no new edge
        assert!(!i.pad_pressed(0, PadButton::South));
        i.set_pad_button(0, PadButton::South, false);
        assert!(!i.pad_down(0, PadButton::South) && i.pad_released(0, PadButton::South));
        i.begin_frame();
        assert!(!i.pad_released(0, PadButton::South));
        // out-of-range pads are ignored, not a crash
        i.set_pad_button(MAX_PADS, PadButton::South, true);
        i.set_pad_axis(99, PadAxis::LeftX, 1.0);
        i.set_pad_connected(MAX_PADS, true);
        assert_eq!(i.pads_connected(), 1);
        assert!(!i.pad_down(MAX_PADS, PadButton::South) && i.pad_stick(MAX_PADS, Stick::Left) == Vec2::ZERO);
    }

    #[test]
    fn unplugging_releases_buttons_and_centres_sticks() {
        let mut i = pad_input();
        i.set_pad_button(0, PadButton::South, true);
        i.set_pad_axis(0, PadAxis::LeftX, 1.0);
        assert!(i.action_down("jump") && i.action_down("right"));
        i.begin_frame();
        i.apply(InputEvent::PadConnected { pad: 0, connected: false });
        assert!(!i.pad_connected(0) && !i.pad_down(0, PadButton::South));
        assert!(i.pad_released(0, PadButton::South) && i.action_released("jump"), "the release is seen once");
        assert!(!i.action_down("right") && i.action_released("right"), "the stick is back in the middle");
        assert_eq!(i.axis("left", "right"), 0.0);
        i.begin_frame();
        assert!(!i.action_released("jump") && !i.action_released("right"));
    }

    #[test]
    fn sticks_have_a_radial_dead_zone_and_triggers_are_raw() {
        let mut i = Input::default();
        assert_eq!(i.pad_deadzone(), 0.2);
        i.set_pad_axis(0, PadAxis::LeftX, 0.1);
        i.set_pad_axis(0, PadAxis::LeftY, 0.1);
        assert_eq!(i.pad_stick(0, Stick::Left), Vec2::ZERO, "length 0.14 is inside the radius of 0.2");
        i.set_pad_axis(0, PadAxis::LeftX, 0.19);
        i.set_pad_axis(0, PadAxis::LeftY, 0.19);
        assert!(i.pad_stick(0, Stick::Left).x > 0.0, "length 0.27 is outside, though each axis alone is inside 0.2");
        i.set_pad_axis(0, PadAxis::LeftX, 0.6);
        i.set_pad_axis(0, PadAxis::LeftY, 0.0);
        assert!((i.pad_axis(0, PadAxis::LeftX) - 0.5).abs() < 1e-6);
        assert_eq!(i.pad_axis(0, PadAxis::LeftY), 0.0);
        i.set_pad_axis(0, PadAxis::RightTrigger, 0.1);
        assert_eq!(i.pad_trigger(0, PadAxis::RightTrigger), 0.1, "a trigger is not dead-zoned");
        assert_eq!(i.pad_trigger(0, PadAxis::LeftX), 0.0, "and a stick axis is not a trigger");
        i.set_pad_deadzone(0.5);
        let v = i.pad_stick(0, Stick::Left);
        assert!((v.x - 0.2).abs() < 1e-5 && v.y == 0.0, "(0.6 - 0.5) / 0.5 = 0.2, got {v:?}");
        i.set_pad_deadzone(f32::NAN);
        i.set_pad_deadzone(1.5);
        i.set_pad_deadzone(-1.0);
        assert_eq!(i.pad_deadzone(), 0.5, "nonsense leaves it alone");
    }

    #[test]
    fn nonsense_axis_values_are_made_sane() {
        let mut i = Input::default();
        i.set_pad_axis(0, PadAxis::RightX, f32::NAN);
        assert_eq!(i.pad_axis(0, PadAxis::RightX), 0.0);
        i.set_pad_axis(0, PadAxis::RightX, 7.0);
        assert!((i.pad_axis(0, PadAxis::RightX) - 1.0).abs() < 1e-6, "clamped to the rim");
        i.set_pad_axis(0, PadAxis::LeftTrigger, -3.0);
        assert_eq!(i.pad_trigger(0, PadAxis::LeftTrigger), 0.0, "a trigger cannot be pulled backwards");
        i.set_pad_axis(0, PadAxis::LeftTrigger, f32::INFINITY);
        assert_eq!(i.pad_trigger(0, PadAxis::LeftTrigger), 1.0);
    }

    #[test]
    fn actions_mix_keys_buttons_and_sticks_and_are_analog() {
        let mut i = pad_input();
        assert_eq!((i.action_value("jump"), i.axis("left", "right")), (0.0, 0.0));
        i.set_pad_axis(0, PadAxis::LeftX, 0.6);
        assert!((i.axis("left", "right") - 0.5).abs() < 1e-6, "half pushed is half speed");
        i.set_pad_axis(0, PadAxis::LeftX, 0.55);
        assert!(!i.action_down("right"), "0.44 after the dead zone: pushed, but not far enough to count as pressed");
        assert!(i.action_value("right") > 0.4);
        i.set_pad_axis(0, PadAxis::LeftX, 0.7);
        assert!(i.action_down("right") && !i.action_down("left"));
        i.set_pad_axis(0, PadAxis::LeftX, -1.0);
        assert!((i.axis("left", "right") + 1.0).abs() < 1e-6 && i.action_down("left"));
        // a key and a stick together: the larger wins, they do not add
        i.set_pad_axis(0, PadAxis::LeftX, 0.7);
        i.set_key(Key::D, true);
        assert_eq!(i.action_value("right"), 1.0);
        // the d-pad is a button: full value
        i.set_key(Key::D, false);
        i.set_pad_axis(0, PadAxis::LeftX, 0.0);
        i.set_pad_button(0, PadButton::DPadLeft, true);
        assert_eq!(i.axis("left", "right"), -1.0);
        // either pad drives an action
        i.set_pad_button(0, PadButton::DPadLeft, false);
        i.set_pad_button(2, PadButton::South, true);
        assert!(i.action_down("jump") && i.action_pressed("jump"));
        // a trigger as a button
        i.set_pad_axis(1, PadAxis::RightTrigger, 0.4);
        assert!(!i.action_down("fire") && (i.action_value("fire") - 0.4).abs() < 1e-6);
        i.set_pad_axis(1, PadAxis::RightTrigger, 0.9);
        assert!(i.action_down("fire") && i.action_pressed("fire"));
    }

    #[test]
    fn an_action_bound_to_a_stick_has_edges_that_last_one_frame() {
        let mut i = pad_input();
        i.set_pad_axis(0, PadAxis::LeftX, 0.4); // 0.25 after the dead zone: below the threshold
        assert!(!i.action_pressed("right"));
        i.begin_frame();
        i.set_pad_axis(0, PadAxis::LeftX, 1.0);
        assert!(i.action_pressed("right") && i.action_down("right") && !i.action_released("right"));
        i.begin_frame();
        assert!(!i.action_pressed("right") && i.action_down("right"), "held: no new edge");
        i.set_pad_axis(0, PadAxis::LeftX, 0.8);
        assert!(!i.action_pressed("right") && !i.action_released("right"), "wobbling above the threshold");
        i.set_pad_axis(0, PadAxis::LeftX, 0.0);
        assert!(i.action_released("right") && !i.action_down("right"));
        i.begin_frame();
        assert!(!i.action_released("right"));
        // pushed and let go inside one frame: no edge is seen at all, like a key tapped between two polls
        i.set_pad_axis(0, PadAxis::LeftX, 1.0);
        i.set_pad_axis(0, PadAxis::LeftX, 0.0);
        assert!(!i.action_pressed("right"));
    }

    #[test]
    fn with_only_keys_nothing_changed() {
        let mut i = Input::default();
        i.bind("left", &[Key::A]);
        i.bind("right", &[Key::D]);
        i.bind("up", &[Key::W]);
        i.bind("down", &[Key::S]);
        assert_eq!(i.move_vector("left", "right", "up", "down"), Vec2::ZERO);
        i.set_key(Key::D, true);
        assert_eq!(i.move_vector("left", "right", "up", "down"), Vec2::new(1.0, 0.0), "exactly 1, not 0.9999");
        i.set_key(Key::S, true);
        assert_eq!(
            i.move_vector("left", "right", "up", "down"),
            Vec2::new(1.0, 1.0).normalized(),
            "a diagonal is the unit diagonal, the same value `normalized()` always gave"
        );
        i.set_key(Key::A, true);
        assert_eq!(i.axis("left", "right"), 0.0, "both held cancel");
        assert_eq!(i.pads_connected(), 0);
    }

    #[test]
    fn a_stick_vector_keeps_its_own_length_up_to_one() {
        let mut i = pad_input();
        i.set_pad_axis(0, PadAxis::LeftX, 0.6);
        let v = i.move_vector("left", "right", "up", "down");
        assert!((v.x - 0.5).abs() < 1e-6 && v.y == 0.0, "slow, not normalised up to full speed: {v:?}");
        i.set_pad_axis(0, PadAxis::LeftX, 1.0);
        i.set_pad_axis(0, PadAxis::LeftY, 1.0);
        let v = i.move_vector("left", "right", "up", "down");
        assert!((v.length() - 1.0).abs() < 1e-5 && (v.x - v.y).abs() < 1e-6, "a corner is the unit diagonal: {v:?}");
        i.set_pad_axis(0, PadAxis::LeftX, 0.0);
        i.set_pad_axis(0, PadAxis::LeftY, -1.0);
        assert!((i.move_vector("left", "right", "up", "down").y + 1.0).abs() < 1e-6, "up is -y");
    }

    #[test]
    fn key_events_apply_like_set_key() {
        let mut i = Input::default();
        i.apply(InputEvent::Key { key: Key::Space, down: true });
        assert!(i.down(Key::Space) && i.pressed(Key::Space));
        i.apply(InputEvent::Key { key: Key::Space, down: false });
        assert!(!i.down(Key::Space) && i.released(Key::Space));
    }
}
