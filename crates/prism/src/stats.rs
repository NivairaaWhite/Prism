//! Frame-time statistics with no allocation: a log-scale histogram (16 buckets per octave, so every
//! reported percentile is within about 4 % of the true value) plus the exact count, mean, minimum
//! and maximum. Wall-clock only; the simulation never reads it.

const PER_OCTAVE: f64 = 16.0;
const BUCKETS: usize = 400; // 1 microsecond up to about 33 seconds

/// A histogram of frame times in milliseconds.
#[derive(Clone, Debug)]
pub struct FrameStats {
    buckets: [u32; BUCKETS],
    count: u64,
    sum_ms: f64,
    min_ms: f64,
    max_ms: f64,
}

impl Default for FrameStats {
    fn default() -> Self {
        FrameStats::new()
    }
}

impl FrameStats {
    pub const fn new() -> Self {
        FrameStats { buckets: [0; BUCKETS], count: 0, sum_ms: 0.0, min_ms: f64::INFINITY, max_ms: 0.0 }
    }

    /// Adds one frame time. Non-finite and non-positive values are ignored.
    pub fn record(&mut self, ms: f64) {
        if !ms.is_finite() || ms <= 0.0 {
            return;
        }
        let us = (ms * 1000.0).max(1.0);
        let idx = ((us.log2() * PER_OCTAVE) as usize).min(BUCKETS - 1);
        self.buckets[idx] = self.buckets[idx].saturating_add(1);
        self.count += 1;
        self.sum_ms += ms;
        self.min_ms = self.min_ms.min(ms);
        self.max_ms = self.max_ms.max(ms);
    }

    pub fn clear(&mut self) {
        *self = FrameStats::new();
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    pub fn mean_ms(&self) -> f64 {
        if self.count == 0 { 0.0 } else { self.sum_ms / self.count as f64 }
    }

    pub fn min_ms(&self) -> f64 {
        if self.count == 0 { 0.0 } else { self.min_ms }
    }

    pub fn max_ms(&self) -> f64 {
        self.max_ms
    }

    /// The `p`-th percentile (`0..=100`) in milliseconds; `0` when nothing was recorded.
    pub fn percentile_ms(&self, p: f64) -> f64 {
        if self.count == 0 {
            return 0.0;
        }
        let p = if p.is_nan() { 100.0 } else { p.clamp(0.0, 100.0) };
        let target = ((p / 100.0 * self.count as f64).ceil() as u64).clamp(1, self.count);
        if target == self.count {
            return self.max_ms; // nearest rank: the top sample is known exactly
        }
        let mut seen = 0_u64;
        for (i, &n) in self.buckets.iter().enumerate() {
            seen += u64::from(n);
            if seen >= target {
                let mid_us = ((i as f64 + 0.5) / PER_OCTAVE).exp2();
                return (mid_us / 1000.0).clamp(self.min_ms, self.max_ms);
            }
        }
        self.max_ms
    }

    /// `p99 / p50`: the roadmap's smoothness figure (target 1.5 or less). `0` with no data.
    pub fn spread(&self) -> f64 {
        let p50 = self.percentile_ms(50.0);
        if p50 > 0.0 { self.percentile_ms(99.0) / p50 } else { 0.0 }
    }

    /// One line: `frames 1800 mean 16.70 ms p50 16.68 ms p99 17.20 ms max 19.10 ms spread 1.03`.
    pub fn summary(&self) -> String {
        format!(
            "frames {} mean {:.3} ms p50 {:.3} ms p99 {:.3} ms max {:.3} ms spread {:.2}",
            self.count,
            self.mean_ms(),
            self.percentile_ms(50.0),
            self.percentile_ms(99.0),
            self.max_ms(),
            self.spread()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_is_all_zero() {
        let s = FrameStats::new();
        assert_eq!((s.count(), s.percentile_ms(50.0), s.max_ms(), s.mean_ms(), s.spread()), (0, 0.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn percentiles_are_within_five_percent() {
        let mut s = FrameStats::new();
        for i in 1..=1000 {
            s.record(f64::from(i) * 0.01); // 0.01 .. 10.00 ms, uniform
        }
        for (p, want) in [(50.0, 5.0), (90.0, 9.0), (99.0, 9.9), (100.0, 10.0)] {
            let got = s.percentile_ms(p);
            assert!((got / want - 1.0).abs() < 0.05, "p{p}: got {got}, want about {want}");
        }
        assert_eq!(s.max_ms(), 10.0);
        assert!((s.mean_ms() - 5.005).abs() < 1e-9);
    }

    #[test]
    fn one_outlier_moves_p99_only_when_it_is_at_least_one_percent() {
        let mut s = FrameStats::new();
        for _ in 0..990 {
            s.record(16.0);
        }
        for _ in 0..10 {
            s.record(40.0);
        }
        assert!(s.percentile_ms(99.0) < 17.0, "10 of 1000 is exactly 1 %: p99 still in the body");
        s.record(40.0);
        assert!(s.percentile_ms(99.0) > 38.0);
        assert!(s.spread() > 2.0);
    }

    #[test]
    fn junk_is_ignored_and_extremes_are_kept() {
        let mut s = FrameStats::new();
        for v in [f64::NAN, f64::INFINITY, -1.0, 0.0] {
            s.record(v);
        }
        assert_eq!(s.count(), 0);
        s.record(1e-9); // below one microsecond: lands in the first bucket
        s.record(1e9); // beyond the last bucket: lands in the last one
        assert_eq!(s.count(), 2);
        assert_eq!(s.percentile_ms(100.0), 1e9);
        assert!(s.percentile_ms(0.0) <= 0.0011, "the first bucket is about one microsecond");
        assert!(s.percentile_ms(f64::NAN) >= 1e8);
    }

    #[test]
    fn summary_names_every_figure() {
        let mut s = FrameStats::new();
        s.record(16.0);
        let t = s.summary();
        for w in ["frames 1", "mean", "p50", "p99", "max", "spread"] {
            assert!(t.contains(w), "{t}");
        }
    }
}
