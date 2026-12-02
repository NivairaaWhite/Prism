//! Backend-agnostic input state. Window backends call `set_key` / `set_mouse_*`; game code reads
//! `down` / `pressed` / `released` or named actions.

use std::collections::HashMap;

use crate::types::Vec2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Key {
    #[default]
    Unknown = 0,
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    Num0,
    Num1,
    Num2,
    Num3,
    Num4,
    Num5,
    Num6,
    Num7,
    Num8,
    Num9,
    Left,
    Right,
    Up,
    Down,
    Space,
    Enter,
    Escape,
    Tab,
    Backspace,
    LShift,
    RShift,
    LCtrl,
    RCtrl,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    /// Not a key: the number of variants.
    Count,
}

impl Key {
    /// Case-insensitive name lookup (`"a"`, `"space"`, `"f1"`, `"esc"` ...), for command lines and config.
    pub fn from_name(name: &str) -> Option<Key> {
        let n = name.to_ascii_lowercase();
        if n.len() == 1 {
            let c = n.as_bytes()[0];
            if c.is_ascii_lowercase() {
                return Some(Key::LETTERS[usize::from(c - b'a')]);
            }
            if c.is_ascii_digit() {
                return Some(Key::DIGITS[usize::from(c - b'0')]);
            }
        }
        if let Some(num) = n.strip_prefix('f').and_then(|d| d.parse::<usize>().ok()) {
            return (1..=12).contains(&num).then(|| Key::FUNCTION[num - 1]);
        }
        Some(match n.as_str() {
            "left" => Key::Left,
            "right" => Key::Right,
            "up" => Key::Up,
            "down" => Key::Down,
            "space" => Key::Space,
            "enter" | "return" => Key::Enter,
            "escape" | "esc" => Key::Escape,
            "tab" => Key::Tab,
            "backspace" => Key::Backspace,
            "lshift" | "shift" => Key::LShift,
            "rshift" => Key::RShift,
            "lctrl" | "ctrl" => Key::LCtrl,
            "rctrl" => Key::RCtrl,
            _ => return None,
        })
    }

    const LETTERS: [Key; 26] = [
        Key::A,
        Key::B,
        Key::C,
        Key::D,
        Key::E,
        Key::F,
        Key::G,
        Key::H,
        Key::I,
        Key::J,
        Key::K,
        Key::L,
        Key::M,
        Key::N,
        Key::O,
        Key::P,
        Key::Q,
        Key::R,
        Key::S,
        Key::T,
        Key::U,
        Key::V,
        Key::W,
        Key::X,
        Key::Y,
        Key::Z,
    ];
    const DIGITS: [Key; 10] =
        [Key::Num0, Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
    const FUNCTION: [Key; 12] =
        [Key::F1, Key::F2, Key::F3, Key::F4, Key::F5, Key::F6, Key::F7, Key::F8, Key::F9, Key::F10, Key::F11, Key::F12];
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

#[derive(Clone, Debug)]
pub struct Input {
    down: [bool; KEYS],
    pressed: [bool; KEYS],
    released: [bool; KEYS],
    mouse_down: [bool; 3],
    mouse_pressed: [bool; 3],
    mouse_released: [bool; 3],
    mouse_pos: Vec2,
    actions: HashMap<String, Vec<Key>>,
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

    // ---- action mapping ----

    /// Binds (or rebinds) a named action to any of `keys`.
    pub fn bind(&mut self, action: &str, keys: &[Key]) {
        self.actions.insert(action.to_owned(), keys.to_vec());
    }

    pub fn action_down(&self, action: &str) -> bool {
        self.any(action, &self.down)
    }
    pub fn action_pressed(&self, action: &str) -> bool {
        self.any(action, &self.pressed)
    }
    pub fn action_released(&self, action: &str) -> bool {
        self.any(action, &self.released)
    }

    /// -1 / 0 / +1 from two actions.
    pub fn axis(&self, negative: &str, positive: &str) -> f32 {
        f32::from(u8::from(self.action_down(positive))) - f32::from(u8::from(self.action_down(negative)))
    }

    fn any(&self, action: &str, state: &[bool; KEYS]) -> bool {
        self.actions.get(action).is_some_and(|keys| keys.iter().any(|&k| state[k as usize]))
    }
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

    #[test]
    fn key_names() {
        assert_eq!(Key::from_name("a"), Some(Key::A));
        assert_eq!(Key::from_name("Z"), Some(Key::Z));
        assert_eq!(Key::from_name("7"), Some(Key::Num7));
        assert_eq!(Key::from_name("F12"), Some(Key::F12));
        assert_eq!(Key::from_name("f13"), None);
        assert_eq!(Key::from_name("Space"), Some(Key::Space));
        assert_eq!(Key::from_name("esc"), Some(Key::Escape));
        assert_eq!(Key::from_name("bogus"), None);
        assert_eq!(Key::from_name(""), None);
    }
}
