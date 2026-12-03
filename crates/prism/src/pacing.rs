//! Frame pacing: wait until the next frame deadline without drifting and without a busy loop.
//!
//! The deadline advances by exactly one period per frame (so 16.67 ms frames do not slowly become
//! 16.9 ms), a frame that is more than one period late resets the schedule instead of trying to
//! catch up, and the wait is `thread::sleep` for most of the time plus a short spin for the last
//! `spin` of it, because an OS sleep can overshoot by a fraction of a millisecond.
//!
//! The spin costs CPU: 250 microseconds at 60 Hz is about 1.5 % of one core. `PRISM_PACING_SPIN_US`
//! overrides it (0 = pure sleep) so the value can be tuned per machine without rebuilding.

use std::time::{Duration, Instant};

const DEFAULT_SPIN: Duration = Duration::from_micros(250);

#[derive(Clone, Debug)]
pub struct Pacer {
    period: Duration,
    spin: Duration,
    next: Option<Instant>,
}

impl Pacer {
    pub fn new(hz: f64) -> Pacer {
        let spin = std::env::var("PRISM_PACING_SPIN_US")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map_or(DEFAULT_SPIN, |us| Duration::from_micros(us.min(5000)));
        Pacer { period: Self::period_for(hz), spin, next: None }
    }

    fn period_for(hz: f64) -> Duration {
        let hz = if hz.is_finite() { hz.clamp(1.0, 1000.0) } else { 60.0 };
        Duration::from_secs_f64(1.0 / hz)
    }

    pub fn period(&self) -> Duration {
        self.period
    }

    pub fn set_hz(&mut self, hz: f64) {
        self.period = Self::period_for(hz);
    }

    pub fn set_spin(&mut self, spin: Duration) {
        self.spin = spin;
    }

    /// Pure scheduling step. Returns `(sleep, deadline)`: how long to `thread::sleep` from `now`
    /// (zero: just spin or go) and the instant the frame should start. Advances the schedule.
    pub fn plan(&mut self, now: Instant) -> (Duration, Instant) {
        let deadline = match self.next {
            // first call, or more than one period late: restart from now, do not chase the lost time
            None => now + self.period,
            Some(d) if now > d + self.period => now + self.period,
            Some(d) => d,
        };
        self.next = Some(deadline + self.period);
        let sleep = deadline.saturating_duration_since(now).saturating_sub(self.spin);
        (sleep, deadline)
    }

    /// Blocks until the next deadline. Call once per frame, after the frame's work.
    pub fn wait(&mut self) {
        let now = Instant::now();
        let (sleep, deadline) = self.plan(now);
        if !sleep.is_zero() {
            std::thread::sleep(sleep);
        }
        while Instant::now() < deadline {
            std::hint::spin_loop();
        }
    }

    /// Forget the schedule (after a pause such as a minimised window or a long load).
    pub fn reset(&mut self) {
        self.next = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pacer(hz: f64, spin_us: u64) -> Pacer {
        let mut p = Pacer::new(hz);
        p.set_spin(Duration::from_micros(spin_us));
        p
    }

    #[test]
    fn first_deadline_is_one_period_away_and_sleeps_all_but_the_spin() {
        let t0 = Instant::now();
        let mut p = pacer(100.0, 500); // 10 ms period
        let (sleep, deadline) = p.plan(t0);
        assert_eq!(deadline - t0, Duration::from_millis(10));
        assert_eq!(sleep, Duration::from_micros(9500));
    }

    #[test]
    fn schedule_does_not_drift() {
        let t0 = Instant::now();
        let mut p = pacer(100.0, 0);
        let (_, d1) = p.plan(t0);
        // frame 1 finished 3 ms into its period and then slept until d1 exactly (+ 0.4 ms overshoot)
        let (_, d2) = p.plan(d1 + Duration::from_micros(400));
        assert_eq!(d2 - d1, Duration::from_millis(10), "next deadline is d1 + period, not now + period");
    }

    #[test]
    fn a_late_frame_resets_instead_of_catching_up() {
        let t0 = Instant::now();
        let mut p = pacer(100.0, 0);
        let (_, d1) = p.plan(t0);
        let now = d1 + Duration::from_millis(50); // 5 periods late
        let (sleep, d2) = p.plan(now);
        assert_eq!(d2 - now, Duration::from_millis(10));
        assert_eq!(sleep, Duration::from_millis(10));
        let (_, d3) = p.plan(d2);
        assert_eq!(d3 - d2, Duration::from_millis(10), "no burst of zero-length frames afterwards");
    }

    #[test]
    fn slightly_late_keeps_the_original_rhythm() {
        let t0 = Instant::now();
        let mut p = pacer(100.0, 0);
        let (_, d1) = p.plan(t0);
        let (sleep, d2) = p.plan(d1 + Duration::from_millis(4)); // 4 ms late, under one period
        assert_eq!(d2 - d1, Duration::from_millis(10));
        assert_eq!(sleep, Duration::from_millis(6), "sleeps the 6 ms that are left of this period");
    }

    #[test]
    fn hz_is_sanitised() {
        assert_eq!(Pacer::new(f64::NAN).period(), Duration::from_secs_f64(1.0 / 60.0));
        assert_eq!(Pacer::new(0.0).period(), Duration::from_secs(1));
        assert_eq!(Pacer::new(1e9).period(), Duration::from_millis(1));
    }

    #[test]
    fn wait_really_waits_about_one_period() {
        let mut p = pacer(200.0, 250); // 5 ms
        p.wait(); // arms the schedule (returns after one period)
        let t = Instant::now();
        p.wait();
        let waited = t.elapsed();
        assert!(waited >= Duration::from_millis(4) && waited < Duration::from_millis(50), "{waited:?}");
    }
}
