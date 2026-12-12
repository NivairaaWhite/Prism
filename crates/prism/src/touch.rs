//! Touch controls: a [`TouchZone`] claims the finger that lands in a rectangle, a [`TouchStick`] turns such a finger
//! into a steering vector.
//!
//! Both are plain values a scene keeps next to its other fields. Call `update` once per frame from `on_update` (the
//! per-frame callback: a touch that lands and lifts between two fixed steps is still seen there) and read the answer
//! from wherever it is needed. They never write the world, and what they hold is a function of the touch events so
//! far, so a scripted run (`FRAME touch ID down X Y`, see `docs/DATA_FORMATS.md`) reproduces it exactly.
//!
//! A game that draws its own controls usually also calls [`Input::set_touch_mouse`]`(false)` so the finger on the
//! stick is not a mouse click as well.
//!
//! ```
//! use prism::prelude::*;
//!
//! let mut input = Input::default();
//! let mut stick = TouchStick::new(Rect::new(vec2(0.0, 0.0), vec2(320.0, 360.0)), 50.0);
//!
//! input.set_touch(7, TouchPhase::Down, vec2(100.0, 200.0));
//! input.set_touch(7, TouchPhase::Move, vec2(150.0, 200.0)); // pushed 50 pixels right: all the way
//! stick.update(&input, &[]);
//! assert!(stick.active());
//! assert_eq!(stick.value(), vec2(1.0, 0.0));
//! ```

use crate::gamepad::apply_deadzone;
use crate::input::Input;
use crate::types::{Rect, Vec2, maxf};

/// Claims one finger: the first that landed inside `rect` while the zone was free, and keeps it until it lifts.
#[derive(Clone, Copy, Debug)]
pub struct TouchZone {
    rect: Rect,
    finger: Option<u64>,
    start: Vec2,
    pos: Vec2,
    began: bool,
    ended: bool,
}

impl TouchZone {
    pub fn new(rect: Rect) -> Self {
        TouchZone { rect, finger: None, start: Vec2::ZERO, pos: Vec2::ZERO, began: false, ended: false }
    }

    /// Moves the zone (the window was resized, say). A finger it holds is kept.
    pub fn set_rect(&mut self, rect: Rect) {
        self.rect = rect;
    }

    pub fn rect(&self) -> Rect {
        self.rect
    }

    /// Reads this frame's touches; call once per frame. `taken` lists fingers other zones hold, which this one
    /// leaves alone (build it from their [`finger`](Self::finger)s, buttons first and the big area last).
    ///
    /// A free zone claims the first finger that started inside it and is not `taken`. It looks at fingers that
    /// landed on earlier frames too, so a frame in which the zone was not updated does not lose the touch; but a
    /// finger that lifts this frame is claimed only if it also landed this frame (a quick tap).
    pub fn update(&mut self, input: &Input, taken: &[Option<u64>]) {
        self.began = false;
        self.ended = false;
        if self.finger.is_none() {
            let claim = input
                .touches()
                .find(|t| (!t.ended || t.started) && self.rect.contains(t.start) && !taken.contains(&Some(t.id)));
            if let Some(t) = claim {
                self.finger = Some(t.id);
                self.start = t.start;
                self.pos = t.pos;
                self.began = true;
            }
        }
        if let Some(id) = self.finger {
            match input.touch(id) {
                Some(t) => {
                    self.pos = t.pos;
                    if t.ended {
                        self.finger = None;
                        self.ended = true;
                    }
                }
                None => {
                    self.finger = None; // gone without a trace (a backend that lost the finger)
                    self.ended = true;
                }
            }
        }
    }

    /// A finger is down in the zone: it claimed one and the finger has not lifted.
    pub fn held(&self) -> bool {
        self.finger.is_some()
    }

    /// The finger the zone holds.
    pub fn finger(&self) -> Option<u64> {
        self.finger
    }

    /// The zone claimed a finger in the latest update: a press, for a button. (A quick tap is `began` and `ended`
    /// in the same update.)
    pub fn began(&self) -> bool {
        self.began
    }

    /// The finger lifted in the latest update.
    pub fn ended(&self) -> bool {
        self.ended
    }

    /// Where the finger is now, or where it was when it lifted.
    pub fn pos(&self) -> Vec2 {
        self.pos
    }

    /// Where the finger landed.
    pub fn start(&self) -> Vec2 {
        self.start
    }
}

/// A floating virtual stick: wherever a finger lands in the zone becomes the centre, and the finger's offset from it
/// is the stick, `radius` pixels for full tilt.
#[derive(Clone, Copy, Debug)]
pub struct TouchStick {
    zone: TouchZone,
    radius: f32,
    deadzone: f32,
}

impl TouchStick {
    /// The dead zone is [`TouchStick::DEFAULT_DEADZONE`] of the radius.
    pub const DEFAULT_DEADZONE: f32 = 0.12;

    pub fn new(rect: Rect, radius: f32) -> Self {
        TouchStick { zone: TouchZone::new(rect), radius: maxf(1.0, radius), deadzone: Self::DEFAULT_DEADZONE }
    }

    pub fn set_rect(&mut self, rect: Rect, radius: f32) {
        self.zone.set_rect(rect);
        self.radius = maxf(1.0, radius);
    }

    /// 0 to 0.95 of the radius; anything else leaves it as it was.
    pub fn set_deadzone(&mut self, deadzone: f32) {
        if (0.0..=0.95).contains(&deadzone) {
            self.deadzone = deadzone;
        }
    }

    pub fn update(&mut self, input: &Input, taken: &[Option<u64>]) {
        self.zone.update(input, taken);
    }

    /// A finger is steering.
    pub fn active(&self) -> bool {
        self.zone.held()
    }

    pub fn finger(&self) -> Option<u64> {
        self.zone.finger()
    }

    pub fn zone(&self) -> &TouchZone {
        &self.zone
    }

    /// The stick as a vector, +Y down, length 0 to 1, with the dead zone applied like a pad stick's; zero while no
    /// finger is down.
    pub fn value(&self) -> Vec2 {
        if !self.zone.held() {
            return Vec2::ZERO;
        }
        let mut d = (self.zone.pos() - self.zone.start()) * (1.0 / self.radius);
        let len = d.length();
        if len > 1.0 {
            d *= 1.0 / len;
        }
        apply_deadzone(d, self.deadzone)
    }

    /// Where the stick's base is (where the finger landed), for drawing; `None` while it is idle.
    pub fn origin(&self) -> Option<Vec2> {
        self.zone.held().then(|| self.zone.start())
    }

    /// Where the knob is: the finger, held to within `radius` of the base. `None` while idle.
    pub fn knob(&self) -> Option<Vec2> {
        let origin = self.origin()?;
        let d = self.zone.pos() - origin;
        let len = d.length();
        Some(if len > self.radius { origin + d * (self.radius / len) } else { origin + d })
    }

    pub fn radius(&self) -> f32 {
        self.radius
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::TouchPhase;
    use crate::types::vec2;

    fn left_half() -> Rect {
        Rect::new(vec2(0.0, 0.0), vec2(320.0, 360.0))
    }

    fn right_half() -> Rect {
        Rect::new(vec2(320.0, 0.0), vec2(640.0, 360.0))
    }

    #[test]
    fn a_zone_claims_the_finger_that_lands_in_it_and_keeps_it_until_it_lifts() {
        let mut input = Input::default();
        let mut zone = TouchZone::new(left_half());
        zone.update(&input, &[]);
        assert!(!zone.held() && !zone.began());

        input.set_touch(1, TouchPhase::Down, vec2(50.0, 60.0));
        zone.update(&input, &[]);
        assert!(zone.held() && zone.began() && !zone.ended());
        assert_eq!((zone.start(), zone.pos(), zone.finger()), (vec2(50.0, 60.0), vec2(50.0, 60.0), Some(1)));

        input.begin_frame();
        input.set_touch(1, TouchPhase::Move, vec2(500.0, 100.0)); // slid out of the zone: still its finger
        zone.update(&input, &[]);
        assert!(zone.held() && !zone.began());
        assert_eq!(zone.pos(), vec2(500.0, 100.0));

        input.begin_frame();
        input.set_touch(1, TouchPhase::Up, vec2(500.0, 100.0));
        zone.update(&input, &[]);
        assert!(!zone.held() && zone.ended());
        assert_eq!(zone.pos(), vec2(500.0, 100.0), "where it lifted stays readable");

        input.begin_frame();
        zone.update(&input, &[]);
        assert!(!zone.held() && !zone.ended() && !zone.began());
    }

    #[test]
    fn a_quick_tap_between_two_updates_is_seen_once_and_an_old_lift_is_not_claimed() {
        let mut input = Input::default();
        let mut zone = TouchZone::new(left_half());
        input.set_touch(3, TouchPhase::Down, vec2(10.0, 10.0));
        input.set_touch(3, TouchPhase::Up, vec2(10.0, 10.0));
        zone.update(&input, &[]);
        assert!(zone.began() && zone.ended() && !zone.held());

        // a finger that landed on an earlier frame the zone never saw, and lifts now: not a tap
        let mut input = Input::default();
        input.set_touch(4, TouchPhase::Down, vec2(10.0, 10.0));
        input.begin_frame();
        input.set_touch(4, TouchPhase::Up, vec2(10.0, 10.0));
        let mut zone = TouchZone::new(left_half());
        zone.update(&input, &[]);
        assert!(!zone.began() && !zone.ended());
    }

    #[test]
    fn a_zone_that_was_not_updated_for_a_frame_still_gets_the_finger() {
        let mut input = Input::default();
        let mut zone = TouchZone::new(left_half());
        input.set_touch(1, TouchPhase::Down, vec2(20.0, 20.0));
        input.begin_frame(); // the frame went by without an update (a render-only frame, a paused scene)
        input.begin_frame();
        zone.update(&input, &[]);
        assert!(zone.held() && zone.began());
    }

    #[test]
    fn zones_split_fingers_by_where_they_landed_and_leave_taken_ones_alone() {
        let mut input = Input::default();
        let (mut left, mut right) = (TouchZone::new(left_half()), TouchZone::new(right_half()));
        input.set_touch(1, TouchPhase::Down, vec2(100.0, 100.0));
        input.set_touch(2, TouchPhase::Down, vec2(400.0, 100.0));
        left.update(&input, &[]);
        right.update(&input, &[left.finger()]);
        assert_eq!((left.finger(), right.finger()), (Some(1), Some(2)));

        // a second finger on the left while the left zone is busy goes nowhere; a finger the left zone holds is
        // never claimed by the right one, even if it started over there
        input.begin_frame();
        input.set_touch(5, TouchPhase::Down, vec2(120.0, 300.0));
        left.update(&input, &[]);
        assert_eq!(left.finger(), Some(1));
        let mut other = TouchZone::new(left_half());
        other.update(&input, &[left.finger()]);
        assert_eq!(other.finger(), Some(5));
        let mut greedy = TouchZone::new(Rect::new(vec2(0.0, 0.0), vec2(640.0, 360.0)));
        greedy.update(&input, &[Some(1), Some(2), Some(5)]);
        assert!(!greedy.held());
    }

    #[test]
    fn a_finger_that_vanishes_without_a_lift_releases_the_zone() {
        let mut input = Input::default();
        let mut zone = TouchZone::new(left_half());
        input.set_touch(1, TouchPhase::Down, vec2(20.0, 20.0));
        zone.update(&input, &[]);
        assert!(zone.held());
        input = Input::default(); // a backend that dropped every finger
        zone.update(&input, &[]);
        assert!(!zone.held() && zone.ended());
    }

    #[test]
    fn a_stick_is_the_offset_from_where_the_finger_landed() {
        let mut input = Input::default();
        let mut stick = TouchStick::new(left_half(), 50.0);
        assert_eq!((stick.value(), stick.origin(), stick.knob()), (Vec2::ZERO, None, None));

        input.set_touch(1, TouchPhase::Down, vec2(100.0, 200.0));
        stick.update(&input, &[]);
        assert!(stick.active());
        assert_eq!(stick.value(), Vec2::ZERO, "just landed: centred");

        input.begin_frame();
        input.set_touch(1, TouchPhase::Move, vec2(103.0, 200.0)); // inside the dead zone (0.12 * 50 = 6)
        stick.update(&input, &[]);
        assert_eq!(stick.value(), Vec2::ZERO);

        input.begin_frame();
        input.set_touch(1, TouchPhase::Move, vec2(100.0, 150.0)); // full tilt up
        stick.update(&input, &[]);
        assert_eq!(stick.value(), vec2(0.0, -1.0));

        input.begin_frame();
        input.set_touch(1, TouchPhase::Move, vec2(200.0, 200.0)); // far past the radius: length stays 1
        stick.update(&input, &[]);
        assert_eq!(stick.value(), vec2(1.0, 0.0));
        assert_eq!(stick.origin(), Some(vec2(100.0, 200.0)));
        assert_eq!(stick.knob(), Some(vec2(150.0, 200.0)), "the knob stops at the rim");

        input.begin_frame();
        input.set_touch(1, TouchPhase::Move, vec2(100.0 + 30.0, 200.0 + 40.0)); // 3-4-5: 50 away
        stick.update(&input, &[]);
        let v = stick.value();
        assert!((v.length() - 1.0).abs() < 1e-5 && v.x > 0.0 && v.y > 0.0, "diagonal keeps its direction: {v:?}");

        input.begin_frame();
        input.set_touch(1, TouchPhase::Up, vec2(130.0, 240.0));
        stick.update(&input, &[]);
        assert!(!stick.active());
        assert_eq!(stick.value(), Vec2::ZERO);
    }

    #[test]
    fn a_dead_zone_outside_its_range_is_ignored() {
        let mut stick = TouchStick::new(left_half(), 50.0);
        stick.set_deadzone(2.0);
        stick.set_deadzone(f32::NAN);
        stick.set_deadzone(-0.1);
        assert_eq!(stick.deadzone, TouchStick::DEFAULT_DEADZONE);
        stick.set_deadzone(0.3);
        assert_eq!(stick.deadzone, 0.3);
        assert_eq!(TouchStick::new(left_half(), 0.0).radius(), 1.0, "a zero radius would divide by zero");
    }
}
