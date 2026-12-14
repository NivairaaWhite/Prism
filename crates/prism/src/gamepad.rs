//! Gamepad vocabulary: the buttons and axes of a standard controller, their names in `--input` scripts and `.inputmap`
//! files, and the stick dead zone.
//!
//! The layout is the one every modern controller shares (an Xbox pad is the reference): four face buttons named by
//! position (`south` is A on an Xbox pad and cross on a PlayStation pad), two shoulders, two stick clicks, `back` and
//! `start`, a d-pad, two sticks and two analog triggers. Sticks run from -1 to 1 with **+Y down**, like everything
//! else in Prism; triggers run from 0 to 1.
//!
//! This module holds no device code. Prism's input state ([`Input`]) takes pad events from
//! whoever has them: a script (`--input`), a test, or a [`PadSource`] that reads real controllers (the `gamepad`
//! feature provides one, `gamepad_device::GilrsPads`).

use crate::input::Input;
use crate::types::{Vec2, minf};

/// Somewhere real controllers come from. The engine asks it once per frame, right after the window's own events, to
/// put whatever the pads did into [`Input`] (as `Input::apply` events: connected, button, axis). Headless runs never
/// have one, so what a game does with a pad in a test is exactly what its `--input` script says.
pub trait PadSource {
    fn poll(&mut self, input: &mut Input);
}

/// How many gamepads are tracked at once.
pub const MAX_PADS: usize = 4;

/// The stick dead zone a new [`Input`] starts with.
pub const DEFAULT_DEADZONE: f32 = 0.2;

/// An action bound to a stick direction or a trigger counts as down from this value up.
pub const AXIS_PRESS: f32 = 0.5;

macro_rules! named {
    ($(#[$meta:meta])* $ty:ident, $count:ident, $names:ident: $($var:ident $($name:literal)+;)*) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub enum $ty {
            $($var,)*
        }

        /// How many variants there are.
        pub const $count: usize = [$($ty::$var),*].len();

        /// Every accepted name (aliases included), the first of each variant being the canonical one.
        pub const $names: &[&str] = &[$($($name),+),*];

        impl $ty {
            /// Every variant, in declaration order.
            pub const ALL: [$ty; $count] = [$($ty::$var),*];

            /// Case-insensitive lookup by any of its names.
            pub fn from_name(name: &str) -> Option<$ty> {
                match name.to_ascii_lowercase().as_str() {
                    $($($name)|+ => Some($ty::$var),)*
                    _ => None,
                }
            }

            /// The canonical name.
            pub fn name(self) -> &'static str {
                match self {
                    $($ty::$var => [$($name),+][0],)*
                }
            }
        }
    };
}

named! {
    /// A button of a standard gamepad. The four face buttons are named by where they are, not by what is printed
    /// on them.
    PadButton, PAD_BUTTONS, PAD_BUTTON_NAMES:
    South "south" "a";
    East "east" "b";
    West "west" "x";
    North "north" "y";
    LeftShoulder "lb" "leftshoulder";
    RightShoulder "rb" "rightshoulder";
    Back "back" "select";
    Start "start";
    LeftStick "l3" "leftstick";
    RightStick "r3" "rightstick";
    DPadUp "dpadup";
    DPadDown "dpaddown";
    DPadLeft "dpadleft";
    DPadRight "dpadright";
}

named! {
    /// An analog axis: two sticks (x and y each) and two triggers.
    PadAxis, PAD_AXES, PAD_AXIS_NAMES:
    LeftX "leftx";
    LeftY "lefty";
    RightX "rightx";
    RightY "righty";
    LeftTrigger "lt" "lefttrigger";
    RightTrigger "rt" "righttrigger";
}

/// Which stick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stick {
    Left,
    Right,
}

impl PadAxis {
    /// The stick this axis belongs to, `None` for a trigger.
    pub fn stick(self) -> Option<Stick> {
        match self {
            PadAxis::LeftX | PadAxis::LeftY => Some(Stick::Left),
            PadAxis::RightX | PadAxis::RightY => Some(Stick::Right),
            PadAxis::LeftTrigger | PadAxis::RightTrigger => None,
        }
    }

    /// Whether this is the horizontal axis of its stick.
    pub fn is_x(self) -> bool {
        matches!(self, PadAxis::LeftX | PadAxis::RightX)
    }
}

/// What a bad name should be replaced with: a suggestion when it looks like a typo, then what is allowed.
pub fn button_hint(word: &str) -> String {
    let guess = crate::diag::did_you_mean(word, PAD_BUTTON_NAMES.iter().copied())
        .map_or(String::new(), |k| format!("did you mean '{k}'? "));
    format!(
        "{guess}use south, east, west, north (or a, b, x, y), lb, rb, back, start, l3, r3, dpadup, dpaddown, dpadleft \
         or dpadright"
    )
}

/// Like [`button_hint`], for axes.
pub fn axis_hint(word: &str) -> String {
    let guess = crate::diag::did_you_mean(word, PAD_AXIS_NAMES.iter().copied())
        .map_or(String::new(), |k| format!("did you mean '{k}'? "));
    format!("{guess}use leftx, lefty, rightx, righty, lt or rt")
}

/// A stick position with a radial dead zone: inside `deadzone` nothing, outside it the length is stretched so that the
/// edge of the dead zone reads 0 and the rim reads 1 (so a stick eases in from rest instead of jumping). The
/// direction is kept, which is what makes diagonals work; two separate per-axis zones would not.
pub fn apply_deadzone(raw: Vec2, deadzone: f32) -> Vec2 {
    let len = raw.length();
    if len <= deadzone || len == 0.0 {
        return Vec2::ZERO;
    }
    let scaled = minf(1.0, (len - deadzone) / (1.0 - deadzone));
    raw * (scaled / len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_name_parses_to_its_variant_and_the_first_is_canonical() {
        for name in PAD_BUTTON_NAMES {
            assert!(PadButton::from_name(name).is_some(), "{name}");
        }
        for name in PAD_AXIS_NAMES {
            assert!(PadAxis::from_name(name).is_some(), "{name}");
        }
        for b in PadButton::ALL {
            assert_eq!(PadButton::from_name(b.name()), Some(b), "{b:?}");
        }
        for a in PadAxis::ALL {
            assert_eq!(PadAxis::from_name(a.name()), Some(a), "{a:?}");
        }
        assert_eq!((PAD_BUTTONS, PAD_AXES), (14, 6));
        assert_eq!(PadButton::from_name("A"), Some(PadButton::South), "case does not matter, Xbox names are aliases");
        assert_eq!(PadButton::from_name("Select"), Some(PadButton::Back));
        assert_eq!(PadAxis::from_name("RT"), Some(PadAxis::RightTrigger));
        assert_eq!(PadButton::from_name("z"), None);
        assert_eq!(PadAxis::from_name("leftz"), None);
        assert_eq!(PadButton::South as usize, 0, "the discriminant indexes the state arrays");
    }

    #[test]
    fn hints_suggest_and_list() {
        assert!(button_hint("sout").starts_with("did you mean 'south'?"), "{}", button_hint("sout"));
        assert!(button_hint("zzzzzz").starts_with("use south"));
        assert!(axis_hint("leftxx").contains("did you mean 'leftx'?"));
    }

    #[test]
    fn the_dead_zone_is_radial_and_eases_in() {
        let dz = 0.2;
        assert_eq!(apply_deadzone(Vec2::new(0.1, 0.1), dz), Vec2::ZERO, "inside");
        assert_eq!(apply_deadzone(Vec2::new(0.2, 0.0), dz), Vec2::ZERO, "on the edge reads zero");
        assert_eq!(apply_deadzone(Vec2::ZERO, dz), Vec2::ZERO);
        let v = apply_deadzone(Vec2::new(0.6, 0.0), dz);
        assert!((v.x - 0.5).abs() < 1e-6 && v.y == 0.0, "(0.6 - 0.2) / 0.8 = 0.5, got {v:?}");
        let full = apply_deadzone(Vec2::new(1.0, 0.0), dz);
        assert!((full.x - 1.0).abs() < 1e-6, "the rim reads 1: {full:?}");
        // a diagonal keeps its direction and a corner reading (1, 1) is clamped to the unit circle
        let d = apply_deadzone(Vec2::new(0.5, 0.5), dz);
        assert!((d.x - d.y).abs() < 1e-6 && d.length() > 0.0);
        let corner = apply_deadzone(Vec2::new(1.0, 1.0), dz);
        assert!((corner.length() - 1.0).abs() < 1e-5, "{corner:?}");
        // a stick pushed hard in x with a little y keeps the y
        assert!(apply_deadzone(Vec2::new(0.9, 0.15), dz).y > 0.0, "an axis-wise zone would have cut it");
    }

    #[test]
    fn axes_know_their_stick() {
        assert_eq!(PadAxis::LeftX.stick(), Some(Stick::Left));
        assert_eq!(PadAxis::RightY.stick(), Some(Stick::Right));
        assert_eq!(PadAxis::LeftTrigger.stick(), None);
        assert!(PadAxis::RightX.is_x() && !PadAxis::RightY.is_x());
    }
}
