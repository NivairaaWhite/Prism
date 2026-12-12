//! Allocation audit of the three example games.
//!
//! A counting global allocator (test-only, so the `unsafe` below never reaches the engine) counts every allocation,
//! reallocation and zeroed allocation on every thread. Each game runs headless; after a warm-up (so buffers have
//! reached their high-water mark) the steady-state frames are counted. Roadmap M3 gate: 0 allocations per frame.
//!
//! `PRISM_ALLOC_TRACE=1 cargo test -p prism-games --test alloc_free -- --nocapture` also prints where the allocations
//! come from (the first frames of the call stack that belong to prism), which is how they were found.
//!
//! One test function drives all three games, so nothing else allocates while a count is running.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use prism::harness::build_engine;
use prism::prelude::*;
use prism_games::arena::Arena;
use prism_games::demo::Demo;
use prism_games::hello::Hello;

struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static TRACING: AtomicBool = AtomicBool::new(false);
static SITES: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);

thread_local! {
    static IN_TRACE: Cell<bool> = const { Cell::new(false) };
}

fn note(bytes: usize) {
    if IN_TRACE.with(Cell::get) {
        return; // the tracer's own allocations are not the game's
    }
    ALLOCS.fetch_add(1, Relaxed);
    BYTES.fetch_add(bytes as u64, Relaxed);
    if TRACING.load(Relaxed) {
        IN_TRACE.with(|t| t.set(true));
        let bt = std::backtrace::Backtrace::force_capture().to_string();
        let mut site = String::new();
        let mut kept = 0;
        for line in bt.lines() {
            let l = line.trim();
            if l.contains("prism") && !l.contains("alloc_free") && !l.starts_with("at ") && kept < 3 {
                if !site.is_empty() {
                    site.push_str(" <- ");
                }
                site.push_str(l.split(": ").nth(1).unwrap_or(l));
                kept += 1;
            }
        }
        if let Ok(mut g) = SITES.lock() {
            *g.get_or_insert_with(HashMap::new).entry(site).or_insert(0) += 1;
        }
        IN_TRACE.with(|t| t.set(false));
    }
}

// SAFETY: forwards every call to the system allocator unchanged; only counters are touched besides.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        note(l.size());
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        note(l.size());
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        note(new);
        unsafe { System.realloc(p, l, new) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Allocations (count, bytes) during `frames` frames after `warmup` frames.
fn steady(engine: &mut Engine, warmup: u32, frames: u32) -> (u64, u64) {
    for _ in 0..warmup {
        engine.step(0.0);
    }
    if let Ok(mut g) = SITES.lock() {
        *g = None;
    }
    TRACING.store(std::env::var_os("PRISM_ALLOC_TRACE").is_some(), Relaxed);
    let (a0, b0) = (ALLOCS.load(Relaxed), BYTES.load(Relaxed));
    for _ in 0..frames {
        engine.step(0.0);
    }
    TRACING.store(false, Relaxed);
    (ALLOCS.load(Relaxed) - a0, BYTES.load(Relaxed) - b0)
}

fn report(name: &str, (allocs, bytes): (u64, u64), frames: u32) {
    println!(
        "{name:<8} {allocs:>7} allocations, {bytes:>9} bytes over {frames} frames = {:.2} per frame",
        allocs as f64 / f64::from(frames)
    );
    if let Ok(g) = SITES.lock()
        && let Some(map) = g.as_ref()
    {
        let mut sites: Vec<_> = map.iter().collect();
        sites.sort_by_key(|&(_, n)| std::cmp::Reverse(*n));
        for (site, n) in sites.into_iter().take(12) {
            println!("    {n:>6}  {site}");
        }
    }
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

const WARMUP: u32 = 2400;
const FRAMES: u32 = 600;

/// Allocations per frame each game may make with everything inline (one render thread): the roadmap gate, zero.
/// (Recorded at the start of M3, before any fix: hello 0, demo 8.5 to 16.1, arena 33.6 to 35.5 per frame depending on
/// the game phase.)
const BUDGET_HELLO: u64 = 0;
const BUDGET_DEMO: u64 = 0;
const BUDGET_ARENA: u64 = 0;

/// With a render thread pool, rayon itself allocates one job-queue block per 63 dispatches (about 1 allocation per 64
/// frames, measured 0.007 to 0.015 per frame); that is third-party and cannot be removed without replacing the pool
/// (or new `unsafe`), so it is allowed for at that rate and nothing else is. Everything else the games and the engine do
/// is also exercised with one render thread, where the budget above is exact.
const POOL_ALLOWANCE_PER_FRAMES: u32 = 32;

fn audit(name: &str, threads: usize, budget_per_frame: u64, mut engine: Engine) {
    engine.renderer.set_thread_count(threads);
    let r = steady(&mut engine, WARMUP, FRAMES);
    report(&format!("{name}/{threads}t"), r, FRAMES);
    let allowed = budget_per_frame * u64::from(FRAMES)
        + if threads > 1 { u64::from(FRAMES / POOL_ALLOWANCE_PER_FRAMES) } else { 0 };
    assert!(
        r.0 <= allowed,
        "{name} ({threads} render threads) made {} allocations in {FRAMES} frames, allowed {allowed}",
        r.0
    );
}

fn hello() -> Engine {
    let mut e = Engine::new(EngineConfig { backend: Backend::Software, ..EngineConfig::default() }).unwrap();
    e.set_scene(Box::new(Hello::new()));
    e
}

fn demo() -> Engine {
    build_engine::<Demo>(&args(&["--autopilot", "--seed", "7"]), true).unwrap()
}

fn arena() -> Engine {
    build_engine::<Arena>(&args(&["--autopilot", "--no-title", "--seed", "42"]), true).unwrap()
}

#[test]
fn steady_state_frames_do_not_allocate() {
    for threads in [1, 4] {
        audit("hello", threads, BUDGET_HELLO, hello());
        audit("demo", threads, BUDGET_DEMO, demo());
        audit("arena", threads, BUDGET_ARENA, arena());
    }
}
