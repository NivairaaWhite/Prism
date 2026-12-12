//! Deterministic data-parallel loops.
//!
//! The rule: *the result must not depend on how many threads ran it*. Work is therefore split into
//! a fixed number of chunks chosen by the caller (never derived from the thread count). Each chunk
//! is an independent unit with a stable index and owns the memory it writes, so 1, 2 or 8 threads
//! give bit-identical results. Anything that must be combined (sums, event lists) goes into
//! per-chunk slots and is merged by the caller in chunk order afterwards.
//!
//! With the `parallel` feature the chunks run on a dedicated rayon pool; without it (or with a
//! thread count of 1) they run inline on the caller, in order.

#[cfg(feature = "parallel")]
use rayon::prelude::*;

/// A fixed-size worker pool handle. Cheap to create when single-threaded.
pub struct JobSystem {
    threads: usize,
    #[cfg(feature = "parallel")]
    pool: Option<rayon::ThreadPool>,
}

/// Upper bound on the worker count (more threads than this never helps a 2D frame).
const MAX_THREADS: usize = 64;

impl JobSystem {
    /// `threads == 0` picks from the hardware (capped at 8); `1` runs everything inline.
    pub fn new(threads: usize) -> JobSystem {
        let mut js = JobSystem {
            threads: 1,
            #[cfg(feature = "parallel")]
            pool: None,
        };
        js.set_thread_count(threads);
        js
    }

    /// Threads to use when the user asked for "auto": the hardware count, capped.
    pub fn auto_threads(cap: usize) -> usize {
        let hw = std::thread::available_parallelism().map_or(1, |n| n.get());
        hw.min(cap).max(1)
    }

    /// The number of threads chunks may run on (always at least 1; counts the calling thread's share).
    pub fn thread_count(&self) -> usize {
        self.threads
    }

    /// Resizes the pool; `0` means automatic. Without the `parallel` feature the count is clamped to 1.
    pub fn set_thread_count(&mut self, threads: usize) {
        let wanted = if threads == 0 { Self::auto_threads(8) } else { threads }.min(MAX_THREADS);
        #[cfg(feature = "parallel")]
        {
            if wanted == self.threads && (wanted == 1) == self.pool.is_none() {
                return;
            }
            self.pool = if wanted > 1 {
                // A pool that cannot be built (thread limits) degrades to inline execution.
                rayon::ThreadPoolBuilder::new()
                    .num_threads(wanted)
                    .thread_name(|i| format!("prism-job-{i}"))
                    .build()
                    .ok()
            } else {
                None
            };
            self.threads = if self.pool.is_some() { wanted } else { 1 };
        }
        #[cfg(not(feature = "parallel"))]
        {
            let _ = wanted;
            self.threads = 1;
        }
    }

    /// Runs `f(chunk)` for every chunk in `0..chunks` and returns when all are done. `f` may run
    /// on any thread and in any order, so a chunk may only touch state it owns (use atomics or
    /// per-chunk slots for anything shared).
    pub fn parallel_for(&self, chunks: usize, f: impl Fn(usize) + Sync + Send) {
        #[cfg(feature = "parallel")]
        if let Some(pool) = &self.pool
            && chunks > 1
        {
            pool.install(|| (0..chunks).into_par_iter().for_each(&f));
            return;
        }
        (0..chunks).for_each(f);
    }

    /// Splits `data` into consecutive pieces of `chunk_len` elements (the last may be shorter) and
    /// runs `f(chunk_index, piece)` on each, possibly in parallel. The pieces are disjoint, so no
    /// locking is needed; the chunk boundaries depend only on `chunk_len`.
    pub fn for_each_chunk_mut<T: Send>(
        &self,
        data: &mut [T],
        chunk_len: usize,
        f: impl Fn(usize, &mut [T]) + Sync + Send,
    ) {
        if chunk_len == 0 {
            return;
        }
        #[cfg(feature = "parallel")]
        if let Some(pool) = &self.pool
            && data.len() > chunk_len
        {
            pool.install(|| data.par_chunks_mut(chunk_len).enumerate().for_each(|(i, piece)| f(i, piece)));
            return;
        }
        data.chunks_mut(chunk_len).enumerate().for_each(|(i, piece)| f(i, piece));
    }
}

impl std::fmt::Debug for JobSystem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobSystem").field("threads", &self.threads).finish()
    }
}

impl Default for JobSystem {
    fn default() -> Self {
        JobSystem::new(1)
    }
}

/// `[begin, end)` of chunk `chunk` when `count` items are split into `chunks` fixed pieces.
pub fn chunk_range(count: usize, chunks: usize, chunk: usize) -> std::ops::Range<usize> {
    if chunks == 0 {
        return 0..0;
    }
    count * chunk / chunks..count * (chunk + 1) / chunks
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn chunk_ranges_tile_the_input_exactly() {
        for count in [0usize, 1, 7, 100, 1001] {
            for chunks in [1usize, 2, 3, 16] {
                let mut next = 0;
                for c in 0..chunks {
                    let r = chunk_range(count, chunks, c);
                    assert_eq!(r.start, next, "count {count} chunks {chunks} chunk {c}");
                    next = r.end;
                }
                assert_eq!(next, count);
            }
        }
        assert_eq!(chunk_range(10, 0, 0), 0..0);
    }

    #[test]
    fn auto_threads_is_at_least_one_and_capped() {
        assert!(JobSystem::auto_threads(4) >= 1);
        assert!(JobSystem::auto_threads(4) <= 4);
        assert_eq!(JobSystem::auto_threads(1), 1);
    }

    #[test]
    fn every_chunk_runs_exactly_once() {
        for threads in [1, 2, 3, 8] {
            let js = JobSystem::new(threads);
            let hits: Vec<AtomicU64> = (0..37).map(|_| AtomicU64::new(0)).collect();
            js.parallel_for(hits.len(), |i| {
                hits[i].fetch_add(1, Ordering::Relaxed);
            });
            assert!(hits.iter().all(|h| h.load(Ordering::Relaxed) == 1), "threads {threads}");
        }
    }

    #[test]
    fn chunked_results_are_identical_at_any_thread_count() {
        fn run(threads: usize) -> Vec<u64> {
            let js = JobSystem::new(threads);
            let mut data: Vec<u64> = (0..1000).collect();
            js.for_each_chunk_mut(&mut data, 64, |chunk, piece| {
                for (k, v) in piece.iter_mut().enumerate() {
                    *v = v.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(chunk as u32) ^ k as u64;
                }
            });
            data
        }
        let reference = run(1);
        for threads in [2, 3, 4, 8, 16] {
            assert_eq!(run(threads), reference, "threads {threads}");
        }
    }

    #[test]
    fn thread_count_can_be_changed_and_never_drops_below_one() {
        let mut js = JobSystem::new(1);
        assert_eq!(js.thread_count(), 1);
        js.set_thread_count(0);
        assert!(js.thread_count() >= 1);
        js.set_thread_count(1000);
        assert!(js.thread_count() <= MAX_THREADS);
        js.set_thread_count(1);
        assert_eq!(js.thread_count(), 1);
    }
}
