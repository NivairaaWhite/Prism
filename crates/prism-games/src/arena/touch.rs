//! The arena's touch controls: a floating stick on the left half of the screen to move, the right half to aim and
//! fire (hold a finger where the shots should go), a DASH button and a PAUSE button.
//!
//! Only the zones' answers reach the game, and only through the same fields keys and a pad use (`want`, `aim`, fire,
//! dash and pause), so a run that never touches the screen plays exactly as before. The controls are drawn only on a
//! device that has been touched (`Input::touch_used`).

use prism::prelude::*;

pub struct TouchPad {
    pub stick: TouchStick,
    pub aim: TouchZone,
    pub dash: TouchZone,
    pub pause: TouchZone,
    /// Where the DASH button is drawn: centre and radius, kept from the last layout.
    dash_at: (Vec2, f32),
}

impl TouchPad {
    pub fn new() -> Self {
        let nowhere = Rect::default();
        TouchPad {
            stick: TouchStick::new(nowhere, 40.0),
            aim: TouchZone::new(nowhere),
            dash: TouchZone::new(nowhere),
            pause: TouchZone::new(nowhere),
            dash_at: (Vec2::ZERO, 1.0),
        }
    }

    /// Fits the zones to a `w x h` screen (`ui` is the HUD scale) and reads this frame's fingers. Call once per
    /// frame. The buttons come first, so a finger that lands on one is theirs and not the aim zone's.
    pub fn update(&mut self, input: &Input, w: f32, h: f32, ui: f32) {
        let top = h * 0.12; // the HUD owns the strip above
        self.stick.set_rect(Rect::new(vec2(0.0, top), vec2(w * 0.5, h)), 44.0 * ui);
        self.aim.set_rect(Rect::new(vec2(w * 0.5, top), vec2(w, h)));
        self.dash_at = (vec2(w - 44.0 * ui, h - 44.0 * ui), 28.0 * ui);
        self.dash.set_rect(Rect::from_center(self.dash_at.0, vec2(36.0 * ui, 36.0 * ui)));
        self.pause.set_rect(Rect::new(vec2(w - 38.0 * ui, h * 0.2), vec2(w - 8.0 * ui, h * 0.2 + 30.0 * ui)));

        self.pause.update(input, &[]);
        self.dash.update(input, &[self.pause.finger()]);
        let buttons = [self.pause.finger(), self.dash.finger()];
        self.stick.update(input, &buttons);
        self.aim.update(input, &[buttons[0], buttons[1], self.stick.finger()]);
    }

    /// Draws the controls. `dash_ready` is 0 to 1 (the cool-down), `ui` the HUD scale.
    pub fn draw(&self, r: &mut dyn Renderer, ui: f32, dash_ready: f32, paused: bool) {
        let white = |a: f32| Color::new(1.0, 1.0, 1.0, a);

        // the stick: a faint ring where a thumb would go, the base and the knob while it is steering
        let rect = self.stick.zone().rect();
        match (self.stick.origin(), self.stick.knob()) {
            (Some(base), Some(knob)) => {
                r.fill_circle(base, self.stick.radius(), white(0.10));
                r.draw_circle(base, self.stick.radius(), white(0.35), 24);
                r.fill_circle(knob, 16.0 * ui, white(0.40));
            }
            _ => {
                let hint = vec2(rect.min.x + 62.0 * ui, rect.max.y - 62.0 * ui);
                r.draw_circle(hint, self.stick.radius() * 0.8, white(0.12), 24);
            }
        }

        // DASH
        let (c, radius) = self.dash_at;
        let ready = dash_ready >= 1.0;
        let held = self.dash.held();
        r.fill_circle(c, radius, if held { white(0.30) } else { white(0.12) });
        r.draw_circle(c, radius, white(if ready { 0.55 } else { 0.2 }), 20);
        if !ready {
            // the cool-down fills the button from the bottom
            let h = 2.0 * radius * clampf(dash_ready, 0.0, 1.0);
            r.fill_rect(
                Rect::new(vec2(c.x - radius * 0.5, c.y + radius - h), vec2(c.x + radius * 0.5, c.y + radius)),
                white(0.10),
            );
        }
        let label = "DASH";
        let size = r.measure_text(label, ui);
        r.draw_text(label, c - size * 0.5, white(if ready { 0.9 } else { 0.4 }), ui);

        // PAUSE: two bars; lit while the game is paused
        let p = self.pause.rect();
        r.fill_rect(p, white(if paused { 0.28 } else { 0.10 }));
        r.draw_rect(p, white(0.35), maxf(1.0, ui));
        let (cx, cy, bar) = (p.center().x, p.center().y, 4.0 * ui);
        r.fill_rect(Rect::new(vec2(cx - 1.5 * bar, cy - 1.5 * bar), vec2(cx - 0.5 * bar, cy + 1.5 * bar)), white(0.8));
        r.fill_rect(Rect::new(vec2(cx + 0.5 * bar, cy - 1.5 * bar), vec2(cx + 1.5 * bar, cy + 1.5 * bar)), white(0.8));
    }
}
