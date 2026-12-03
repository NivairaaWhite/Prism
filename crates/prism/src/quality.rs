//! Quality ladder: trades picture quality for frame time so a heavy scene or a slow machine keeps
//! its frame rate instead of stuttering. Pure logic (no clocks, no renderer): feed it frame times,
//! read back the level. The engine wires it to the renderer's render scale and the particle cap when
//! `EngineConfig::adaptive_quality` is on. It only ever changes what is *drawn*; the simulation and
//! its state hash never depend on it, so a replay is identical at every quality level.
//!
//! | level | resolution | particles |
//! |---|---|---|
//! | 0 | 100% | 100% |
//! | 1 | 100% | 50% |
//! | 2 | 75% | 50% |
//! | 3 | 50% | 25% |
//! | 4 | 35% | 12.5% (the floor) |
//!
//! Behaviour: smooth the frame time, step down when it stays above budget, and step back up only
//! after a long stretch of comfortable frames. A step up that is followed by trouble again doubles
//! the wait before the next attempt (so a scene that is really too heavy settles at the right level
//! instead of flapping). A single hitch (window drag, disk stall, alt-tab) is ignored.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QualityConfig {
    pub enabled: bool,
    /// The frame time to hold.
    pub budget_ms: f64,
    /// Step down while the smoothed frame time exceeds `budget * ratio`.
    pub degrade_ratio: f64,
    /// Step up once it is below `budget * ratio` (see the probe rules above).
    pub recover_ratio: f64,
    /// Consecutive over-budget frames (smoothed) before stepping down.
    pub degrade_after: u32,
    pub min_frames_between_changes: u32,
    /// Comfortable frames before trying one level up.
    pub recover_after: u32,
    /// Back-off ceiling (two minutes at 60 fps).
    pub max_recover_after: u32,
    /// Frames longer than this are ignored (stalls, not load).
    pub hitch_ms: f64,
}

impl Default for QualityConfig {
    fn default() -> Self {
        QualityConfig {
            enabled: false,
            budget_ms: 1000.0 / 60.0,
            degrade_ratio: 1.25,
            recover_ratio: 0.85,
            degrade_after: 20,
            min_frames_between_changes: 30,
            recover_after: 240,
            max_recover_after: 7200,
            hitch_ms: 250.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct QualityGovernor {
    cfg: QualityConfig,
    level: usize,
    comfortable: u32,
    over: u32,
    since_change: u32,
    wait: u32,
    probing: bool,
    primed: bool,
    ema: f64,
}

impl Default for QualityGovernor {
    fn default() -> Self {
        QualityGovernor::new(QualityConfig::default())
    }
}

impl QualityGovernor {
    pub const LEVELS: usize = 5;
    const SCALE: [f32; Self::LEVELS] = [1.0, 1.0, 0.75, 0.5, 0.35];
    const PARTICLES: [f32; Self::LEVELS] = [1.0, 0.5, 0.5, 0.25, 0.125];

    pub fn new(cfg: QualityConfig) -> Self {
        QualityGovernor {
            cfg,
            level: 0,
            comfortable: 0,
            over: 0,
            since_change: 0,
            wait: cfg.recover_after,
            probing: false,
            primed: false,
            ema: 0.0,
        }
    }

    pub fn configure(&mut self, cfg: QualityConfig) {
        self.cfg = cfg;
        self.wait = cfg.recover_after;
        if !cfg.enabled {
            self.reset();
        }
    }

    pub fn config(&self) -> &QualityConfig {
        &self.cfg
    }

    /// Feeds the duration of one finished frame. Returns `true` when the level changed.
    pub fn observe(&mut self, frame_ms: f64) -> bool {
        if !self.cfg.enabled || frame_ms.is_nan() || frame_ms <= 0.0 || frame_ms > self.cfg.hitch_ms {
            return false;
        }
        self.ema = if self.primed { self.ema + 0.1 * (frame_ms - self.ema) } else { frame_ms };
        self.primed = true;
        self.since_change += 1;
        if self.since_change < self.cfg.min_frames_between_changes {
            return false;
        }

        let over = self.ema > self.cfg.budget_ms * self.cfg.degrade_ratio;
        self.over = if over { self.over + 1 } else { 0 };
        if over {
            self.comfortable = 0;
            if self.over >= self.cfg.degrade_after && self.level < Self::LEVELS - 1 {
                self.over = 0;
                // trouble right after a step up: that level is too much, wait longer before retrying
                if self.probing && self.since_change < 4 * self.cfg.min_frames_between_changes {
                    self.wait = (self.wait * 2).min(self.cfg.max_recover_after);
                }
                self.probing = false;
                self.level += 1;
                self.since_change = 0;
                return true;
            }
        } else if self.ema < self.cfg.budget_ms * self.cfg.recover_ratio {
            if self.level > 0 {
                self.comfortable += 1;
                if self.comfortable >= self.wait {
                    self.level -= 1;
                    self.comfortable = 0;
                    self.probing = true;
                    self.since_change = 0;
                    return true;
                }
            }
        } else {
            self.comfortable = 0; // right at budget: no headroom to give back
        }
        if self.probing && self.since_change > 8 * self.cfg.min_frames_between_changes {
            self.probing = false; // the step up held: relax the back-off
            self.wait = self.cfg.recover_after.max(self.wait / 2);
        }
        false
    }

    pub fn level(&self) -> usize {
        self.level
    }
    pub fn render_scale(&self) -> f32 {
        Self::SCALE[self.level]
    }
    pub fn particle_fraction(&self) -> f32 {
        Self::PARTICLES[self.level]
    }

    pub fn reset(&mut self) {
        self.level = 0;
        self.comfortable = 0;
        self.over = 0;
        self.since_change = 0;
        self.probing = false;
        self.primed = false;
        self.ema = 0.0;
        self.wait = self.cfg.recover_after;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> QualityGovernor {
        QualityGovernor::new(QualityConfig { enabled: true, ..Default::default() })
    }

    #[test]
    fn disabled_governor_never_moves() {
        let mut g = QualityGovernor::default();
        for _ in 0..1000 {
            assert!(!g.observe(100.0));
        }
        assert_eq!(g.level(), 0);
    }

    #[test]
    fn sustained_overload_steps_down_to_the_floor() {
        let mut g = on();
        let mut changes = 0;
        for _ in 0..5000 {
            if g.observe(40.0) {
                changes += 1;
            }
        }
        assert_eq!(g.level(), QualityGovernor::LEVELS - 1);
        assert_eq!(changes, QualityGovernor::LEVELS - 1);
        assert_eq!(g.render_scale(), 0.35);
        assert_eq!(g.particle_fraction(), 0.125);
    }

    #[test]
    fn a_single_hitch_is_ignored_and_comfort_recovers_slowly() {
        let mut g = on();
        for _ in 0..100 {
            g.observe(16.0);
        }
        assert!(!g.observe(900.0), "stalls are not load");
        assert_eq!(g.level(), 0);
        for _ in 0..2000 {
            g.observe(40.0);
        }
        let low = g.level();
        assert!(low > 0);
        for _ in 0..100 {
            g.observe(5.0);
        }
        assert_eq!(g.level(), low, "recovery needs a long comfortable stretch");
        for _ in 0..3000 {
            g.observe(5.0);
        }
        assert!(g.level() < low);
    }

    #[test]
    fn reset_returns_to_full_quality() {
        let mut g = on();
        for _ in 0..2000 {
            g.observe(40.0);
        }
        g.reset();
        assert_eq!((g.level(), g.render_scale(), g.particle_fraction()), (0, 1.0, 1.0));
    }

    #[test]
    fn frames_padded_to_the_refresh_interval_hide_the_headroom() {
        // Why the engine feeds the governor work time and not wall time: with vsync pacing every frame
        // takes the full 16.7 ms however light the scene is, which is above the 0.85 * budget recovery line.
        let mut g = on();
        for _ in 0..2000 {
            g.observe(40.0);
        }
        let low = g.level();
        assert!(low > 0);
        for _ in 0..20_000 {
            g.observe(16.7); // light scene, padded by the pacing sleep
        }
        assert_eq!(g.level(), low, "padded frames can never look comfortable");
        for _ in 0..20_000 {
            g.observe(9.0); // the same frames with the sleep subtracted
        }
        assert!(g.level() < low, "work time shows the headroom and the ladder recovers");
    }
}
