//! Prism benchmark suite. One line per result: `<name> <value> <unit>`.
//!
//! ```text
//! prism_bench                         run everything, print results
//! prism_bench --filter ecs            only benchmarks whose name contains "ecs"
//! prism_bench --repeat 5              best of 5 runs per benchmark (default 3; fewer = noisier)
//! prism_bench --write base.txt        save results as a baseline
//! prism_bench --baseline base.txt --threshold 5
//!                                     compare with a baseline; exit 1 if any result is more than
//!                                     5 % worse. Lower is better for every metric here.
//! ```
//!
//! Rows in `p99/p50` (frame-time spread) are informational and never fail the gate.
//!
//! A 5 % gate is only meaningful on a quiet, dedicated machine. On shared CI runners use a much
//! looser threshold (CI uses 40) and read the trend, not one run.

use std::collections::HashMap;
use std::hint::black_box;
use std::io::Write as _;
use std::process::ExitCode;
use std::time::Instant;

use prism::prelude::*;

fn ms_since(t0: Instant) -> f64 {
    t0.elapsed().as_secs_f64() * 1000.0
}

struct Result {
    name: String,
    unit: &'static str,
    value: f64,
}

struct Bench {
    repeat: usize,
    results: Vec<Result>,
}

impl Bench {
    /// Runs `f` `repeat` times; each call returns the metric (lower is better). Keeps the minimum.
    fn run(&mut self, name: &str, unit: &'static str, mut f: impl FnMut() -> f64) {
        let best = (0..self.repeat).map(|_| f()).fold(f64::INFINITY, f64::min);
        println!("{name:<34} {best:>12.4} {unit}");
        let _ = std::io::stdout().flush();
        self.results.push(Result { name: name.to_owned(), unit, value: best });
    }
}

fn headless(w: i32, h: i32) -> Engine {
    let cfg = EngineConfig { backend: Backend::Software, width: w, height: h, vsync: false, ..EngineConfig::default() };
    Engine::new(cfg).expect("the software renderer always starts")
}

// ───────────────────────────── ECS ─────────────────────────────

fn spawn_mover(w: &mut World, i: usize) -> Entity {
    let e = w.create();
    w.insert(e, Transform::new(vec2(i as f32, 0.0)));
    w.insert(e, Velocity { linear: vec2(1.0, 2.0), angular: 0.0 });
    e
}

fn move_all(w: &mut World, passes: usize, live: usize) -> f64 {
    let dt = 1.0 / 60.0;
    let t0 = Instant::now();
    for _ in 0..passes {
        w.each::<(&mut Transform, &Velocity)>(|_, (t, v)| t.position += v.linear * dt);
    }
    ms_since(t0) * 1e6 / (passes * live) as f64 // ns per entity visit
}

fn ecs_iterate(n: usize) -> f64 {
    let mut w = World::new();
    for i in 0..n {
        spawn_mover(&mut w, i);
    }
    move_all(&mut w, 20, n)
}

/// After heavy create/destroy churn the dense arrays are in scrambled order; iteration must not collapse.
fn ecs_churn_iterate(live: usize, churn_ops: usize) -> f64 {
    let mut w = World::new();
    let mut rng = Rng::new(99);
    let mut ents: Vec<Entity> = (0..live).map(|i| spawn_mover(&mut w, i)).collect();
    for i in 0..churn_ops {
        let k = rng.next_u32() as usize % ents.len();
        w.destroy(ents[k]);
        ents[k] = spawn_mover(&mut w, i);
    }
    move_all(&mut w, 20, live)
}

fn ecs_churn_ops(live: usize, ops: usize) -> f64 {
    let mut w = World::new();
    let mut rng = Rng::new(5);
    let mut ents: Vec<Entity> = (0..live)
        .map(|_| {
            let e = w.create();
            w.insert(e, Transform::default());
            e
        })
        .collect();
    let t0 = Instant::now();
    for _ in 0..ops {
        let k = rng.next_u32() as usize % ents.len();
        w.destroy(ents[k]);
        ents[k] = w.create();
        w.insert(ents[k], Transform::default());
    }
    ms_since(t0) * 1e6 / ops as f64 // ns per create+destroy pair
}

// ───────────────────────────── physics ─────────────────────────────

fn physics_pile(boxes: usize, steps: usize, threads: usize) -> f64 {
    let mut e = headless(320, 180);
    e.physics.set_thread_count(threads);
    e.physics.config.gravity = vec2(0.0, 980.0);
    let w = 2400.0;
    e.spawn_static_rect(vec2(w / 2.0, 1200.0), vec2(w, 40.0), Color::WHITE, 0);
    e.spawn_static_rect(vec2(-20.0, 600.0), vec2(40.0, 1400.0), Color::WHITE, 0);
    e.spawn_static_rect(vec2(w + 20.0, 600.0), vec2(40.0, 1400.0), Color::WHITE, 0);
    let mut rng = Rng::new(3);
    for i in 0..boxes {
        let x = rng.range(40.0, w - 40.0);
        e.spawn_dynamic_rect(
            vec2(x, 1100.0 - (i / 40) as f32 * 18.0),
            vec2(14.0, 14.0),
            Color::new(1.0, 0.0, 0.0, 1.0),
            1.0,
        );
    }
    for _ in 0..90 {
        e.step(0.0); // settle (not timed)
    }
    let t0 = Instant::now();
    for _ in 0..steps {
        black_box(e.physics.step(&mut e.world, 1.0 / 60.0));
    }
    ms_since(t0) / steps as f64 // ms per physics step
}

/// A wide, sparse pile of boxes that has come to rest (sleeping on or off), then the cost of one more step.
fn physics_settled(sleeping: bool) -> f64 {
    let mut e = headless(320, 180);
    e.physics.config.sleeping = sleeping;
    let w = 5000.0;
    e.spawn_static_rect(vec2(w / 2.0, 1200.0), vec2(w, 40.0), Color::WHITE, 0);
    e.spawn_static_rect(vec2(-20.0, 600.0), vec2(40.0, 1400.0), Color::WHITE, 0);
    e.spawn_static_rect(vec2(w + 20.0, 600.0), vec2(40.0, 1400.0), Color::WHITE, 0);
    let mut rng = Rng::new(5);
    for i in 0..1200 {
        let x = rng.range(40.0, w - 40.0);
        e.spawn_dynamic_rect(vec2(x, 1100.0 - (i / 40) as f32 * 18.0), vec2(14.0, 14.0), Color::WHITE, 1.0);
    }
    for _ in 0..600 {
        e.physics.step(&mut e.world, 1.0 / 60.0); // settle (not timed)
    }
    let steps = 60;
    let t0 = Instant::now();
    for _ in 0..steps {
        black_box(e.physics.step(&mut e.world, 1.0 / 60.0));
    }
    ms_since(t0) / steps as f64
}

// ───────────────────────────── rendering ─────────────────────────────

fn checker(s: i32) -> Image {
    let mut im = Image::new(s, s, 0);
    for y in 0..s {
        for x in 0..s {
            im.set_pixel(x, y, if (x / 4 + y / 4) & 1 != 0 { 0xFFFF_FFFF } else { 0x33B3_FFCC });
        }
    }
    im
}

fn time_frames(e: &mut Engine, w: i32, scroll: bool, frames: usize) -> f64 {
    for _ in 0..3 {
        e.step(0.0);
    }
    let t0 = Instant::now();
    for i in 0..frames {
        if scroll {
            e.camera.position.x = w as f32 * 0.5 + (i % 7) as f32;
        }
        e.step(0.0);
    }
    ms_since(t0) / frames as f64 // ms per frame
}

/// `scroll` moves the camera a pixel or so every frame, so no two frames are identical (what a real
/// game does). With `scroll == false` the scene is static and the software renderer's
/// skip-unchanged-frame shortcut applies: that is the "idle" number, reported separately and never
/// mixed into the others.
fn render_sprites(w: i32, h: i32, sprites: usize, scroll: bool) -> f64 {
    let mut e = headless(w, h);
    let tex = e.add_texture(&checker(16));
    let mut rng = Rng::new(8);
    for i in 0..sprites {
        let s = e.world.create();
        e.world.insert(s, Transform::new(vec2(rng.range(0.0, w as f32), rng.range(0.0, h as f32))));
        e.world
            .insert(s, Sprite { size: vec2(16.0, 16.0), texture: tex, z_index: (i % 5) as i32, ..Sprite::default() });
    }
    e.camera.position = vec2(w as f32 * 0.5, h as f32 * 0.5);
    time_frames(&mut e, w, scroll, 30)
}

fn render_fill_rects(w: i32, h: i32) -> f64 {
    let mut e = headless(w, h);
    let mut rng = Rng::new(4);
    for _ in 0..2000 {
        let s = e.world.create();
        e.world.insert(s, Transform::new(vec2(rng.range(0.0, w as f32), rng.range(0.0, h as f32))));
        let size = vec2(rng.range(8.0, 80.0), rng.range(8.0, 80.0));
        let color = Color::new(rng.next01(), rng.next01(), rng.next01(), 0.5 + 0.5 * rng.next01());
        e.world.insert(s, Sprite { size, color, ..Sprite::default() });
    }
    e.camera.position = vec2(w as f32 * 0.5, h as f32 * 0.5);
    time_frames(&mut e, w, true, 30)
}

fn mixed_engine() -> Engine {
    let mut e = headless(640, 360);
    let tex = e.add_texture(&checker(16));
    e.spawn_static_rect(vec2(320.0, 350.0), vec2(640.0, 20.0), Color::new(0.3, 0.3, 0.3, 1.0), 0);
    let mut rng = Rng::new(12);
    for _ in 0..400 {
        let pos = vec2(rng.range(20.0, 620.0), rng.range(0.0, 300.0));
        let d = e.spawn_dynamic_rect(pos, vec2(10.0, 10.0), Color::new(1.0, 0.4, 0.1, 1.0), 1.0);
        if let Some(s) = e.world.get_mut::<Sprite>(d) {
            s.texture = tex;
        }
    }
    for _ in 0..120 {
        e.step(0.0);
    }
    e
}

fn engine_mixed_frame() -> f64 {
    let mut e = mixed_engine();
    let t0 = Instant::now();
    for _ in 0..120 {
        e.step(0.0);
    }
    ms_since(t0) / 120.0 // whole frame: physics + animation + particles + render
}

/// Frame-time distribution of the same scene over 1,200 settled frames, from the engine's own histogram.
/// `(median in ms, p99 / median)`; only the ratio is reported (informational, never gated: at sub-millisecond
/// frame times it varies 3 to 6 between runs on a shared machine). The roadmap target for a paced, windowed run is a spread of 1.5 or less;
/// an unpaced headless loop does different work every frame, so its spread is naturally larger. It is
/// tracked here so a change that adds periodic spikes (a stall every N frames) shows up.
fn engine_mixed_distribution() -> (f64, f64) {
    let mut e = mixed_engine();
    for _ in 0..600 {
        e.step(0.0); // let the pile settle: the first frames do more physics work than the later ones
    }
    e.clear_frame_stats();
    for _ in 0..1200 {
        e.step(0.0);
    }
    let s = e.frame_stats();
    (s.percentile_ms(50.0), s.spread())
}

fn state_hash_cost(n: usize) -> f64 {
    let mut e = headless(64, 64);
    for i in 0..n {
        e.spawn_dynamic_rect(vec2((i % 500) as f32, (i / 500) as f32 * 4.0), vec2(2.0, 2.0), Color::WHITE, 1.0);
    }
    let t0 = Instant::now();
    for _ in 0..5 {
        black_box(e.state_hash());
    }
    ms_since(t0) / 5.0
}

// ───────────────────────────── driver ─────────────────────────────

fn read_baseline(path: &str) -> HashMap<String, f64> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let mut it = line.split_whitespace();
            Some((it.next()?.to_owned(), it.next()?.parse().ok()?))
        })
        .collect()
}

const USAGE: &str = "usage: prism_bench [--filter S] [--repeat N] [--write FILE] [--baseline FILE [--threshold PCT]]";

fn main() -> ExitCode {
    let (mut filter, mut write_path, mut base_path) = (String::new(), None::<String>, None::<String>);
    let (mut threshold, mut repeat) = (5.0_f64, 3_usize);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut need = |what: &str| {
            args.next().unwrap_or_else(|| {
                eprintln!("{a} needs {what}");
                std::process::exit(64)
            })
        };
        match a.as_str() {
            "--filter" => filter = need("a substring"),
            "--repeat" => {
                repeat = need("N")
                    .parse::<usize>()
                    .ok()
                    .filter(|&n| n > 0)
                    .unwrap_or_else(|| usage_error("--repeat needs a positive integer"))
            }
            "--write" => write_path = Some(need("a path")),
            "--baseline" => base_path = Some(need("a path")),
            "--threshold" => {
                threshold = need("a percentage").parse().unwrap_or_else(|_| usage_error("--threshold needs a number"))
            }
            "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            _ => usage_error(USAGE),
        }
    }
    let mut bench = Bench { repeat, results: Vec::new() };
    let want = |name: &str| filter.is_empty() || name.contains(&filter);

    if want("ecs_iterate_1m") {
        bench.run("ecs_iterate_1m", "ns/entity", || ecs_iterate(1_000_000));
    }
    if want("ecs_iterate_after_churn") {
        bench.run("ecs_iterate_after_churn_200k", "ns/entity", || ecs_churn_iterate(200_000, 2_000_000));
    }
    if want("ecs_iterate_after_1m") {
        // the roadmap's churn row: after 1,000,000 create/destroy cycles iteration must stay at 6 ns/entity or less
        bench.run("ecs_iterate_after_1m_cycles", "ns/entity", || ecs_churn_iterate(100_000, 1_000_000));
    }
    if want("ecs_create_destroy") {
        bench.run("ecs_create_destroy_pair", "ns/pair", || ecs_churn_ops(100_000, 1_000_000));
    }
    if want("physics_pile_1000") {
        bench.run("physics_pile_1000", "ms/step", || physics_pile(1000, 60, 1));
    }
    if want("physics_pile_3000") {
        bench.run("physics_pile_3000", "ms/step", || physics_pile(3000, 40, 1));
    }
    if want("physics_settled_1200") {
        bench.run("physics_settled_1200", "ms/step", || physics_settled(false));
        bench.run("physics_settled_1200_sleeping", "ms/step", || physics_settled(true));
    }
    if want("physics_pile_3000_2t") {
        // the same pile with the broadphase search on 2 threads (identical result, see tests/physics_threads.rs)
        bench.run("physics_pile_3000_2t", "ms/step", || physics_pile(3000, 40, 2));
    }
    if want("render_sprites_640x360") {
        bench.run("render_sprites_5k_640x360", "ms/frame", || render_sprites(640, 360, 5000, true));
    }
    if want("render_sprites_2k_640x360") {
        // the roadmap's low-end scene: 2,000 sprites at 640x360 must hold 60 fps (16.7 ms) on the weakest tier
        bench.run("render_sprites_2k_640x360", "ms/frame", || render_sprites(640, 360, 2000, true));
    }
    if want("render_sprites_1280x720") {
        bench.run("render_sprites_5k_1280x720", "ms/frame", || render_sprites(1280, 720, 5000, true));
    }
    if want("render_sprites_1920x1080") {
        bench.run("render_sprites_5k_1920x1080", "ms/frame", || render_sprites(1920, 1080, 5000, true));
    }
    if want("render_idle_1280x720") {
        bench.run("render_idle_5k_1280x720", "ms/frame", || render_sprites(1280, 720, 5000, false));
    }
    if want("render_alpha_rects_1280x720") {
        bench.run("render_alpha_rects_2k_1280x720", "ms/frame", || render_fill_rects(1280, 720));
    }
    if want("engine_mixed_frame") {
        bench.run("engine_mixed_frame_640x360", "ms/frame", engine_mixed_frame);
    }
    if want("frame_time_mixed_640x360") {
        bench.run("frame_spread_mixed_640x360", "p99/p50", || engine_mixed_distribution().1);
    }
    if want("state_hash_100k") {
        bench.run("state_hash_100k", "ms", || state_hash_cost(100_000));
    }

    if let Some(path) = write_path {
        let text: String = bench.results.iter().map(|r| format!("{} {} {}\n", r.name, r.value, r.unit)).collect();
        match std::fs::write(&path, text) {
            Ok(()) => println!("baseline written to {path}"),
            Err(e) => {
                eprintln!("cannot write {path}: {e}");
                return ExitCode::FAILURE;
            }
        }
    }
    if let Some(path) = base_path {
        let base = read_baseline(&path);
        let mut worse = 0;
        println!("\n{:<34} {:>12} {:>12} {:>9}", "benchmark", "baseline", "now", "change");
        for r in &bench.results {
            if r.unit == "p99/p50" {
                continue; // a smoothness figure: reported above, too noisy to gate on
            }
            let Some(&old) = base.get(&r.name).filter(|&&v| v > 0.0) else { continue };
            let pct = (r.value / old - 1.0) * 100.0;
            let bad = pct > threshold;
            worse += u32::from(bad);
            println!(
                "{:<34} {:>12.4} {:>12.4} {:>+8.1}% {}",
                r.name,
                old,
                r.value,
                pct,
                if bad { "<-- REGRESSION" } else { "" }
            );
        }
        if worse > 0 {
            eprintln!("{worse} benchmark(s) regressed by more than {threshold:.1}%");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

fn usage_error(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(64)
}
