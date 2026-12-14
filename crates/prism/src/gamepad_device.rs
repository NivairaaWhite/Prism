//! Real controllers, read with `gilrs-core`: a [`PadSource`] for the engine.
//!
//! `gilrs-core` is the small, event-based layer under `gilrs` (evdev on Linux, Windows Gaming Input on Windows, IOKit
//! on macOS). The full `gilrs` crate adds a database of controller layouts that is about 200 KB of text compiled into
//! every executable, so Prism skips it and does the little mapping it needs itself, from the layout every platform
//! already reports in: the "native event codes" for a standard pad. That covers Xbox-style pads everywhere (on
//! Windows: every pad Windows treats as an Xbox controller, plus pads laid out like a DualShock 4), and pads whose
//! Linux kernel driver follows the standard layout (Xbox, PlayStation, Switch Pro and most others). A pad this
//! misreads is not harmful: its buttons just do the wrong thing, and the keyboard still works.
//!
//! Each frame [`GilrsPads::poll`] turns what the pads did into [`InputEvent`]s on pad slots `0` to
//! [`MAX_PADS`]` - 1`, in the order the pads were plugged in, using the layout in [`crate::gamepad`]: face buttons by
//! position, sticks `-1..1` with **+Y down**, triggers `0..1`, the d-pad as four buttons.
//!
//! What a native code means is plain functions and a small slot table, tested without a controller. Presentation of a
//! real pad is not deterministic and is never part of a headless run.

use gilrs_core::{AxisInfo, EvCode, EventType, Gamepad, Gilrs, IS_Y_AXIS_REVERSED, native_ev_codes as nec};

use crate::gamepad::{MAX_PADS, PadAxis, PadButton, PadSource};
use crate::input::{Input, InputEvent};

/// The most events handled in one frame. A pad that floods the queue cannot stall the game.
const MAX_EVENTS_PER_POLL: usize = 1024;

/// How many pad ids are looked at when listing the connected pads. (The backend only gives a hint of the highest.)
const MAX_PAD_IDS: usize = 32;

/// What a native event means to Prism, once the device is out of the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Raw {
    Connected,
    Disconnected,
    Button(PadButton, bool),
    Axis(PadAxis, f32),
}

/// The buttons of the standard layout, by native code. The guide button, the extra face buttons and the digital halves
/// of the triggers are not here (see [`button_event`] for the triggers).
const BUTTONS: [(EvCode, PadButton); 14] = [
    (nec::BTN_SOUTH, PadButton::South),
    (nec::BTN_EAST, PadButton::East),
    (nec::BTN_WEST, PadButton::West),
    (nec::BTN_NORTH, PadButton::North),
    (nec::BTN_LT, PadButton::LeftShoulder),
    (nec::BTN_RT, PadButton::RightShoulder),
    (nec::BTN_SELECT, PadButton::Back),
    (nec::BTN_START, PadButton::Start),
    (nec::BTN_LTHUMB, PadButton::LeftStick),
    (nec::BTN_RTHUMB, PadButton::RightStick),
    (nec::BTN_DPAD_UP, PadButton::DPadUp),
    (nec::BTN_DPAD_DOWN, PadButton::DPadDown),
    (nec::BTN_DPAD_LEFT, PadButton::DPadLeft),
    (nec::BTN_DPAD_RIGHT, PadButton::DPadRight),
];

/// What the backend knows about one pad: which axes it has and their ranges.
trait PadInfo {
    fn axes(&self) -> &[EvCode];
    fn axis_info(&self, code: EvCode) -> Option<AxisInfo>;
}

impl PadInfo for Gamepad {
    fn axes(&self) -> &[EvCode] {
        Gamepad::axes(self)
    }
    fn axis_info(&self, code: EvCode) -> Option<AxisInfo> {
        Gamepad::axis_info(self, code).copied()
    }
}

/// What an axis is for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Role {
    /// A stick axis, `-1..1`.
    Stick(PadAxis),
    /// A trigger, `0..1`.
    Trigger(PadAxis),
    /// One axis of the d-pad (a "hat"): `-1`, `0` or `1`. `true` is the vertical one.
    Hat(bool),
}

/// Whether the backend has two different codes for the left and right `Z` axes. Linux does (`ABS_Z`, `ABS_RZ`). macOS
/// gives both the same placeholder (usage 0, "unconfirmed" in `gilrs-core`), so there they say nothing about which
/// trigger moved and are ignored: macOS pads report their triggers as `AXIS_LT2` / `AXIS_RT2`.
fn z_axes_are_distinct() -> bool {
    nec::AXIS_LEFTZ != nec::AXIS_RIGHTZ
}

/// The job of an axis, or `None` for one Prism has no use for. The `Z` axes are the triggers of Xbox and PlayStation
/// pads on Linux, where they rest at their minimum; on a pad where they swing both ways (`min < 0`) they are
/// something else (a second stick, a throttle) and are left alone.
fn role(code: EvCode, info: &AxisInfo) -> Option<Role> {
    let z = z_axes_are_distinct();
    Some(match code {
        c if c == nec::AXIS_LSTICKX => Role::Stick(PadAxis::LeftX),
        c if c == nec::AXIS_LSTICKY => Role::Stick(PadAxis::LeftY),
        c if c == nec::AXIS_RSTICKX => Role::Stick(PadAxis::RightX),
        c if c == nec::AXIS_RSTICKY => Role::Stick(PadAxis::RightY),
        c if c == nec::AXIS_LT2 => Role::Trigger(PadAxis::LeftTrigger),
        c if c == nec::AXIS_RT2 => Role::Trigger(PadAxis::RightTrigger),
        c if z && c == nec::AXIS_LEFTZ && info.min >= 0 => Role::Trigger(PadAxis::LeftTrigger),
        c if z && c == nec::AXIS_RIGHTZ && info.min >= 0 => Role::Trigger(PadAxis::RightTrigger),
        c if c == nec::AXIS_DPADX => Role::Hat(false),
        c if c == nec::AXIS_DPADY => Role::Hat(true),
        _ => return None,
    })
}

/// A value of an axis as `-1..1` (the middle of the range is 0). Even and odd ranges both centre exactly, the way the
/// `gilrs` crate does it, and no range can overflow.
fn centred(value: i32, info: &AxisInfo) -> f32 {
    let (min, max, value) = (i64::from(info.min), i64::from(info.max), i64::from(value));
    let (mut range, mut v) = ((max - min) as f64, (value - min) as f64);
    if max <= min {
        return 0.0;
    }
    if (max - min) % 2 == 1 {
        // 0..=255 has 256 steps and its middle is 127.5, which should read 0
        range += 1.0;
        v += 1.0;
    }
    ((v / range) * 2.0 - 1.0).clamp(-1.0, 1.0) as f32
}

/// A value of an axis as `0..1` (the lowest of the range is 0).
fn fraction(value: i32, info: &AxisInfo) -> f32 {
    let (min, max, value) = (i64::from(info.min), i64::from(info.max), i64::from(value));
    if max <= min {
        return 0.0;
    }
    (((value - min) as f64) / ((max - min) as f64)).clamp(0.0, 1.0) as f32
}

/// A press or release.
///
/// A pad with digital triggers only (a Switch Pro pad has ZL and ZR as buttons) gets them as triggers that are all the
/// way in or all the way out; a pad with analog triggers reports those as axes and its digital halves are ignored.
fn button_event(code: EvCode, down: bool, pad: &dyn PadInfo, emit: &mut dyn FnMut(Raw)) {
    if let Some(&(_, button)) = BUTTONS.iter().find(|(c, _)| *c == code) {
        emit(Raw::Button(button, down));
        return;
    }
    let digital = if code == nec::BTN_LT2 {
        Some((PadAxis::LeftTrigger, nec::AXIS_LEFTZ, nec::AXIS_LT2))
    } else if code == nec::BTN_RT2 {
        Some((PadAxis::RightTrigger, nec::AXIS_RIGHTZ, nec::AXIS_RT2))
    } else {
        None
    };
    if let Some((axis, z, lt2)) = digital {
        let z_analog = |a: EvCode| a == z && z_axes_are_distinct() && pad.axis_info(a).is_some_and(|i| i.min >= 0);
        let analog = pad.axes().iter().any(|&a| a == lt2 || z_analog(a));
        if !analog {
            emit(Raw::Axis(axis, if down { 1.0 } else { 0.0 }));
        }
    }
}

/// A new value of an axis. `y_down_positive`: the backend reports vertical axes as +Y down, like Prism
/// (`gilrs_core::IS_Y_AXIS_REVERSED`: true on Linux, macOS and Windows Gaming Input).
fn axis_event(value: i32, code: EvCode, y_down_positive: bool, pad: &dyn PadInfo, emit: &mut dyn FnMut(Raw)) {
    let Some(info) = pad.axis_info(code) else { return };
    let y = if y_down_positive { 1.0 } else { -1.0 };
    match role(code, &info) {
        Some(Role::Stick(axis)) => {
            let v = centred(value, &info);
            emit(Raw::Axis(axis, if axis == PadAxis::LeftY || axis == PadAxis::RightY { v * y } else { v }));
        }
        Some(Role::Trigger(axis)) => emit(Raw::Axis(axis, fraction(value, &info))),
        Some(Role::Hat(vertical)) => {
            // the d-pad is four buttons in Prism: both halves are reported every time, which changes nothing for the
            // one that did not move
            let v = centred(value, &info) * if vertical { y } else { 1.0 };
            let (less, more) = if vertical {
                (PadButton::DPadUp, PadButton::DPadDown)
            } else {
                (PadButton::DPadLeft, PadButton::DPadRight)
            };
            emit(Raw::Button(less, v < -0.5));
            emit(Raw::Button(more, v > 0.5));
        }
        None => {}
    }
}

/// One backend event in, the Prism events it means out (none, one, or two for a d-pad).
fn translate(ev: &EventType, y_down_positive: bool, pad: Option<&dyn PadInfo>, emit: &mut dyn FnMut(Raw)) {
    match *ev {
        EventType::Connected => emit(Raw::Connected),
        EventType::Disconnected => emit(Raw::Disconnected),
        EventType::ButtonPressed(code) => {
            if let Some(pad) = pad {
                button_event(code, true, pad, emit);
            }
        }
        EventType::ButtonReleased(code) => {
            if let Some(pad) = pad {
                button_event(code, false, pad, emit);
            }
        }
        EventType::AxisValueChanged(value, code) => {
            if let Some(pad) = pad {
                axis_event(value, code, y_down_positive, pad, emit);
            }
        }
        // whatever the backend adds later: nothing for Prism
        _ => {}
    }
}

/// Which pad slot each device has. A pad takes the lowest free slot when it first speaks (or connects) and gives it
/// back when it disconnects, so player 1 stays player 1 while player 2 comes and goes.
struct Slots<I> {
    ids: [Option<I>; MAX_PADS],
}

impl<I: Copy + PartialEq> Slots<I> {
    fn new() -> Self {
        Slots { ids: [None; MAX_PADS] }
    }

    /// The slot of `id`, giving it one if it has none. `None`: every slot is taken by another pad.
    fn slot(&mut self, id: I) -> Option<usize> {
        if let Some(i) = self.ids.iter().position(|&s| s == Some(id)) {
            return Some(i);
        }
        let free = self.ids.iter().position(Option::is_none)?;
        self.ids[free] = Some(id);
        Some(free)
    }

    fn release(&mut self, id: I) -> Option<usize> {
        let i = self.ids.iter().position(|&s| s == Some(id))?;
        self.ids[i] = None;
        Some(i)
    }
}

/// The device-independent half: events in, [`InputEvent`]s out.
struct Bridge<I> {
    slots: Slots<I>,
}

impl<I: Copy + PartialEq> Bridge<I> {
    fn new() -> Self {
        Bridge { slots: Slots::new() }
    }

    fn handle(&mut self, id: I, ev: Raw, input: &mut Input) {
        let event = match ev {
            Raw::Connected => {
                self.slots.slot(id).map(|pad| InputEvent::PadConnected { pad: pad as u8, connected: true })
            }
            Raw::Disconnected => {
                self.slots.release(id).map(|pad| InputEvent::PadConnected { pad: pad as u8, connected: false })
            }
            Raw::Button(button, down) => {
                self.slots.slot(id).map(|pad| InputEvent::PadButton { pad: pad as u8, button, down })
            }
            Raw::Axis(axis, value) => {
                self.slots.slot(id).map(|pad| InputEvent::PadAxis { pad: pad as u8, axis, value })
            }
        };
        if let Some(event) = event {
            input.apply(event);
        }
    }
}

/// Reads every controller the system can see.
pub struct GilrsPads {
    gilrs: Gilrs,
    bridge: Bridge<usize>,
}

impl GilrsPads {
    /// Starts looking for controllers, and takes the ones already plugged in.
    ///
    /// # Errors
    /// The system's controller service could not be started (no `libudev` access, for instance, or a platform without
    /// controller support). The game carries on with the keyboard.
    pub fn open() -> Result<GilrsPads, String> {
        let gilrs = Gilrs::new().map_err(|e| format!("could not start controller support: {e}"))?;
        Ok(GilrsPads { gilrs, bridge: Bridge::new() })
    }

    /// The names of the controllers connected right now, for the start-up line.
    pub fn names(&self) -> Vec<String> {
        let ids = self.gilrs.last_gamepad_hint().min(MAX_PAD_IDS);
        (0..ids)
            .filter_map(|id| self.gilrs.gamepad(id))
            .filter(|g| g.is_connected())
            .map(|g| g.name().to_owned())
            .collect()
    }
}

impl PadSource for GilrsPads {
    fn poll(&mut self, input: &mut Input) {
        for _ in 0..MAX_EVENTS_PER_POLL {
            let Some(ev) = self.gilrs.next_event() else { break };
            let pad = self.gilrs.gamepad(ev.id).map(|g| g as &dyn PadInfo);
            let bridge = &mut self.bridge;
            translate(&ev.event, IS_Y_AXIS_REVERSED, pad, &mut |raw| bridge.handle(ev.id, raw, input));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gamepad::Stick;

    /// A pad made of a list of axes and their ranges.
    struct Fake(Vec<(EvCode, AxisInfo)>);

    impl PadInfo for Fake {
        fn axes(&self) -> &[EvCode] {
            &[]
        }
        fn axis_info(&self, code: EvCode) -> Option<AxisInfo> {
            self.0.iter().find(|(c, _)| *c == code).map(|&(_, i)| i)
        }
    }

    /// A [`Fake`] that also says which axes it has (the real thing derives this from the same list).
    struct Listed {
        axes: Vec<EvCode>,
        pad: Fake,
    }

    impl PadInfo for Listed {
        fn axes(&self) -> &[EvCode] {
            &self.axes
        }
        fn axis_info(&self, code: EvCode) -> Option<AxisInfo> {
            self.pad.axis_info(code)
        }
    }

    fn listed(axes: &[(EvCode, i32, i32)]) -> Listed {
        let list: Vec<(EvCode, AxisInfo)> =
            axes.iter().map(|&(c, min, max)| (c, AxisInfo { min, max, deadzone: None })).collect();
        Listed { axes: list.iter().map(|&(c, _)| c).collect(), pad: Fake(list) }
    }

    fn run(ev: EventType, y_down: bool, pad: &Listed) -> Vec<Raw> {
        let mut out = Vec::new();
        translate(&ev, y_down, Some(pad), &mut |r| out.push(r));
        out
    }

    /// The codes of the left and right analog trigger as this platform reports them: the `Z` axes where they are
    /// two different codes (Linux), the simulation-page `LT2` / `RT2` axes where they are not (macOS).
    fn triggers() -> (EvCode, EvCode) {
        if z_axes_are_distinct() { (nec::AXIS_LEFTZ, nec::AXIS_RIGHTZ) } else { (nec::AXIS_LT2, nec::AXIS_RT2) }
    }

    fn xbox() -> [(EvCode, i32, i32); 6] {
        let (left, right) = triggers();
        [
            (nec::AXIS_LSTICKX, -32768, 32767),
            (nec::AXIS_LSTICKY, -32768, 32767),
            (nec::AXIS_RSTICKX, -32768, 32767),
            (nec::AXIS_RSTICKY, -32768, 32767),
            (left, 0, 255),
            (right, 0, 255),
        ]
    }

    #[test]
    fn every_button_of_the_standard_layout_is_mapped_exactly_once() {
        use std::collections::HashSet;
        let mapped: HashSet<PadButton> = BUTTONS.iter().map(|&(_, b)| b).collect();
        assert_eq!(BUTTONS.len(), crate::gamepad::PAD_BUTTONS);
        assert_eq!(mapped.len(), crate::gamepad::PAD_BUTTONS, "no two codes share a Prism button, none is missing");
        let pad = listed(&xbox());
        assert_eq!(
            run(EventType::ButtonPressed(nec::BTN_SOUTH), true, &pad),
            [Raw::Button(PadButton::South, true)],
            "south is south, whatever is printed on it"
        );
        assert_eq!(
            run(EventType::ButtonReleased(nec::BTN_LT), true, &pad),
            [Raw::Button(PadButton::LeftShoulder, false)]
        );
        for code in [nec::BTN_MODE, nec::BTN_C, nec::BTN_Z] {
            assert!(run(EventType::ButtonPressed(code), true, &pad).is_empty(), "{code}");
        }
    }

    #[test]
    fn sticks_run_minus_one_to_one_and_plus_y_is_down() {
        let pad = listed(&xbox());
        // to within one 16-bit step: the lowest value of an odd range reads -0.99997, as it does in gilrs
        let one = |code, value, y_down| match run(EventType::AxisValueChanged(value, code), y_down, &pad)[..] {
            [Raw::Axis(axis, v)] => (axis, v),
            ref other => panic!("{other:?}"),
        };
        let is = |got: (PadAxis, f32), axis: PadAxis, want: f32| got.0 == axis && (got.1 - want).abs() < 1e-3;
        assert!(is(one(nec::AXIS_LSTICKX, 32767, true), PadAxis::LeftX, 1.0));
        assert!(is(one(nec::AXIS_LSTICKX, -32768, true), PadAxis::LeftX, -1.0), "all the way left is -1");
        assert!(one(nec::AXIS_RSTICKX, 0, true).1.abs() < 1e-4, "the middle of the range is zero");
        // a backend with +Y down (Linux, macOS, Windows Gaming Input) is already right
        assert!(is(one(nec::AXIS_LSTICKY, 32767, true), PadAxis::LeftY, 1.0));
        assert!(is(one(nec::AXIS_RSTICKY, -32768, true), PadAxis::RightY, -1.0));
        // one with +Y up (XInput) is flipped
        assert!(is(one(nec::AXIS_LSTICKY, 32767, false), PadAxis::LeftY, -1.0));
        assert!(is(one(nec::AXIS_RSTICKY, -32768, false), PadAxis::RightY, 1.0));
        // x is never flipped
        assert!(is(one(nec::AXIS_RSTICKX, 32767, false), PadAxis::RightX, 1.0));
    }

    #[test]
    fn z_axes_are_triggers_only_where_they_rest_at_the_minimum() {
        let pad = listed(&xbox());
        let value = |ev| match run(ev, true, &pad)[..] {
            [Raw::Axis(axis, v)] => Some((axis, v)),
            [] => None,
            ref other => panic!("{other:?}"),
        };
        let (left, right) = triggers();
        assert_eq!(value(EventType::AxisValueChanged(0, left)), Some((PadAxis::LeftTrigger, 0.0)));
        assert_eq!(value(EventType::AxisValueChanged(255, right)), Some((PadAxis::RightTrigger, 1.0)));
        let (axis, v) = value(EventType::AxisValueChanged(51, left)).unwrap();
        assert_eq!(axis, PadAxis::LeftTrigger);
        assert!((v - 0.2).abs() < 1e-6, "a fifth of the way in: {v}");
        // a pad whose Z axes swing both ways has no triggers there (an older stick-and-throttle layout)
        let swing = listed(&[(nec::AXIS_LEFTZ, -128, 127), (nec::AXIS_RIGHTZ, -128, 127)]);
        for code in [nec::AXIS_LEFTZ, nec::AXIS_RIGHTZ] {
            assert!(run(EventType::AxisValueChanged(100, code), true, &swing).is_empty(), "{code}");
        }
        // the Windows Gaming Input trigger codes always are triggers
        let wgi = listed(&[(nec::AXIS_LT2, 0, i32::MAX), (nec::AXIS_RT2, 0, i32::MAX)]);
        assert_eq!(
            run(EventType::AxisValueChanged(i32::MAX, nec::AXIS_LT2), true, &wgi),
            [Raw::Axis(PadAxis::LeftTrigger, 1.0)]
        );
        // an axis the pad does not list, or one Prism has no use for, is nothing
        assert!(run(EventType::AxisValueChanged(5, nec::AXIS_RT), true, &listed(&[(nec::AXIS_RT, 0, 10)])).is_empty());
        assert!(run(EventType::AxisValueChanged(5, nec::AXIS_LSTICKX), true, &swing).is_empty());
    }

    #[test]
    fn the_two_z_axes_are_never_mistaken_for_each_other() {
        // macOS gives AXIS_LEFTZ and AXIS_RIGHTZ one placeholder code; wherever that is so, neither is a trigger.
        let pad = listed(&[(nec::AXIS_LEFTZ, 0, 255), (nec::AXIS_RIGHTZ, 0, 255)]);
        let got = run(EventType::AxisValueChanged(255, nec::AXIS_RIGHTZ), true, &pad);
        if z_axes_are_distinct() {
            assert_eq!(got, [Raw::Axis(PadAxis::RightTrigger, 1.0)]);
        } else {
            assert!(got.is_empty(), "{got:?}");
        }
    }

    #[test]
    fn digital_triggers_count_only_on_pads_without_analog_ones() {
        let analog = listed(&xbox());
        assert!(run(EventType::ButtonPressed(nec::BTN_LT2), true, &analog).is_empty(), "the axis speaks for it");
        let digital = listed(&[(nec::AXIS_LSTICKX, -100, 100)]);
        assert_eq!(run(EventType::ButtonPressed(nec::BTN_LT2), true, &digital), [Raw::Axis(PadAxis::LeftTrigger, 1.0)]);
        assert_eq!(
            run(EventType::ButtonReleased(nec::BTN_RT2), true, &digital),
            [Raw::Axis(PadAxis::RightTrigger, 0.0)]
        );
        // an analog left trigger does not silence the digital right one
        let half = listed(&[(triggers().0, 0, 255)]);
        assert!(run(EventType::ButtonPressed(nec::BTN_LT2), true, &half).is_empty());
        assert_eq!(run(EventType::ButtonPressed(nec::BTN_RT2), true, &half), [Raw::Axis(PadAxis::RightTrigger, 1.0)]);
    }

    #[test]
    fn the_d_pad_axes_become_four_buttons() {
        let pad = listed(&[(nec::AXIS_DPADX, -1, 1), (nec::AXIS_DPADY, -1, 1)]);
        let at = |code, v, y_down| run(EventType::AxisValueChanged(v, code), y_down, &pad);
        assert_eq!(
            at(nec::AXIS_DPADX, -1, true),
            [Raw::Button(PadButton::DPadLeft, true), Raw::Button(PadButton::DPadRight, false)]
        );
        assert_eq!(
            at(nec::AXIS_DPADX, 1, true),
            [Raw::Button(PadButton::DPadLeft, false), Raw::Button(PadButton::DPadRight, true)]
        );
        assert_eq!(
            at(nec::AXIS_DPADX, 0, true),
            [Raw::Button(PadButton::DPadLeft, false), Raw::Button(PadButton::DPadRight, false)],
            "back in the middle lets go of both"
        );
        // +Y down: 1 is down
        assert_eq!(
            at(nec::AXIS_DPADY, 1, true),
            [Raw::Button(PadButton::DPadUp, false), Raw::Button(PadButton::DPadDown, true)]
        );
        assert_eq!(
            at(nec::AXIS_DPADY, -1, true),
            [Raw::Button(PadButton::DPadUp, true), Raw::Button(PadButton::DPadDown, false)]
        );
        // +Y up: the other way round
        assert_eq!(
            at(nec::AXIS_DPADY, 1, false),
            [Raw::Button(PadButton::DPadUp, true), Raw::Button(PadButton::DPadDown, false)]
        );
    }

    #[test]
    fn ranges_centre_and_never_overflow() {
        let i = |min, max| AxisInfo { min, max, deadzone: None };
        assert_eq!(centred(127, &i(0, 255)), 0.0, "an odd range is centred on its middle (127.5), like gilrs");
        assert!((centred(0, &i(0, 255)) + 1.0).abs() < 0.01, "the bottom of an 8-bit range is -1 to within a step");
        assert_eq!(centred(255, &i(0, 255)), 1.0);
        assert_eq!(centred(0, &i(-100, 100)), 0.0);
        assert_eq!(centred(-1, &i(i32::MIN, i32::MAX)), 0.0);
        assert_eq!(centred(i32::MIN, &i(i32::MIN, i32::MAX)), -1.0);
        assert_eq!(centred(i32::MAX, &i(i32::MIN, i32::MAX)), 1.0);
        assert_eq!(centred(5000, &i(-100, 100)), 1.0, "out of range is clamped");
        assert_eq!(centred(7, &i(10, 10)), 0.0, "an empty range is nothing, not a division by zero");
        assert_eq!(fraction(0, &i(0, 1023)), 0.0);
        assert_eq!(fraction(1023, &i(0, 1023)), 1.0);
        assert_eq!(fraction(i32::MIN, &i(i32::MIN, i32::MAX)), 0.0);
        assert_eq!(fraction(i32::MAX, &i(i32::MIN, i32::MAX)), 1.0);
        assert_eq!(fraction(-5, &i(0, 10)), 0.0);
        assert_eq!(fraction(99, &i(3, 3)), 0.0);
    }

    #[test]
    fn connection_events_need_no_pad_info() {
        let mut out = Vec::new();
        translate(&EventType::Connected, true, None, &mut |r| out.push(r));
        translate(&EventType::Disconnected, true, None, &mut |r| out.push(r));
        translate(&EventType::ButtonPressed(nec::BTN_SOUTH), true, None, &mut |r| out.push(r));
        assert_eq!(out, [Raw::Connected, Raw::Disconnected], "a button of a pad nobody knows is dropped");
    }

    #[test]
    fn pads_get_slots_in_the_order_they_speak_and_give_them_back() {
        let mut s = Slots::new();
        assert_eq!(s.slot(10), Some(0));
        assert_eq!(s.slot(20), Some(1));
        assert_eq!(s.slot(10), Some(0), "the same pad keeps its slot");
        assert_eq!(s.release(10), Some(0));
        assert_eq!(s.release(10), None, "releasing twice is harmless");
        assert_eq!(s.slot(30), Some(0), "a newcomer takes the lowest free slot");
        assert_eq!(s.slot(20), Some(1));
        assert_eq!(s.slot(40), Some(2));
        assert_eq!(s.slot(50), Some(3));
        assert_eq!(s.slot(60), None, "a fifth pad has no slot and is ignored");
        assert_eq!(s.slot(60), None);
    }

    #[test]
    fn events_become_input_on_the_right_pad() {
        let mut input = Input::default();
        let mut bridge = Bridge::new();
        bridge.handle(7, Raw::Connected, &mut input);
        bridge.handle(9, Raw::Button(PadButton::South, true), &mut input); // speaks before it connects: still gets a slot
        assert!(input.pad_connected(0) && input.pad_connected(1));
        assert!(input.pad_down(1, PadButton::South) && !input.pad_down(0, PadButton::South));
        bridge.handle(7, Raw::Axis(PadAxis::LeftTrigger, 0.75), &mut input);
        assert!((input.pad_trigger(0, PadAxis::LeftTrigger) - 0.75).abs() < 1e-6);
        bridge.handle(7, Raw::Axis(PadAxis::LeftX, -1.0), &mut input);
        assert!(input.pad_stick(0, Stick::Left).x < -0.9);
        bridge.handle(9, Raw::Disconnected, &mut input);
        assert!(!input.pad_connected(1), "unplugged");
        assert!(!input.pad_down(1, PadButton::South), "and what it held is let go");
        bridge.handle(9, Raw::Disconnected, &mut input); // a second goodbye changes nothing
        assert_eq!(input.pads_connected(), 1);
    }

    #[test]
    fn a_real_pad_walks_through_the_whole_chain() {
        // an Xbox-style pad: it plugs in, a stick goes up, the left trigger goes in half way, the d-pad goes down
        let pad = listed(&[xbox()[0], xbox()[1], (triggers().0, 0, 1023), (nec::AXIS_DPADY, -1, 1)]);
        let mut input = Input::default();
        let mut bridge = Bridge::new();
        let mut feed = |ev: EventType| translate(&ev, true, Some(&pad), &mut |r| bridge.handle(3usize, r, &mut input));
        feed(EventType::Connected);
        feed(EventType::AxisValueChanged(-32768, nec::AXIS_LSTICKY)); // up
        feed(EventType::AxisValueChanged(512, triggers().0));
        feed(EventType::AxisValueChanged(1, nec::AXIS_DPADY)); // down
        feed(EventType::ButtonPressed(nec::BTN_START));
        assert!(input.pad_connected(0));
        assert!(input.pad_stick(0, Stick::Left).y < -0.9, "up is -Y");
        assert!((input.pad_trigger(0, PadAxis::LeftTrigger) - 0.5).abs() < 0.01);
        assert!(input.pad_down(0, PadButton::DPadDown) && !input.pad_down(0, PadButton::DPadUp));
        assert!(input.pad_down(0, PadButton::Start));
    }

    #[test]
    fn controller_support_starts_or_says_why_without_panicking() {
        // On a machine with a controller this finds it; in a container without udev it reports an error. Either is fine.
        match GilrsPads::open() {
            Ok(mut pads) => {
                let mut input = Input::default();
                pads.poll(&mut input);
                let _ = pads.names();
            }
            Err(e) => assert!(e.contains("controller"), "{e}"),
        }
    }
}
