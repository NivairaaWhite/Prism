//! Shared scaffolding for Prism games: a strict command-line parser plus a runner that handles the
//! windowed loop, deterministic headless runs (screenshots, frame hash, pass/fail checks) and a
//! built-in determinism self-check. A game implements [`Game`] and calls [`run_game`]:
//!
//! ```ignore
//! struct MyGame;
//! impl Game for MyGame {
//!     type Options = MyOptions;                      // game-specific command-line flags
//!     const BINARY: &'static str = "my_game";
//!     const TITLE: &'static str = "My game";
//!     const TAG: &'static str = "game";
//!     fn add_options(cli: &mut GameCli<MyOptions>) {
//!         cli.integer("--expect-score", "N", "fail below N", 0..=1_000_000, |o, v| o.expect = v);
//!     }
//!     fn make_scene(c: &CommonOptions, o: &MyOptions) -> Result<Box<dyn Scene>, String> { Ok(Box::new(MyScene::new(c.autopilot))) }
//! }
//! fn main() -> std::process::ExitCode { run_game::<MyGame>() }
//! ```
//!
//! Common flags every game gets: `--headless --autopilot --frames N --shot F PATH --press F KEY
//! --size WxH --seed N --colliders --stats --verify-determinism --expect-state-hash HEX
//! --state-trace PATH --help`.
//!
//! Two fingerprints are printed for every headless run: the *frame hash* (pixels of the last frame)
//! and the *state hash* ([`Engine::state_hash`]: the whole simulation). The state hash is the one
//! that must match across compilers, operating systems and CPUs; `--expect-state-hash` turns it into
//! a golden-value test and `--state-trace` writes it after every fixed step for desync hunting.
//!
//! Exit codes: 0 ok | 1 fatal error | 2 the game's own check failed | 3 run was not deterministic |
//! 4 state hash differs from `--expect-state-hash` | 64 bad command line.
use std::fs::File;
use std::io::{BufWriter, Write};
use std::ops::RangeInclusive;
use std::process::ExitCode;

use crate::engine::{Engine, EngineConfig, Scene, ScriptedKey};
use crate::input::Key;
use crate::renderer::Backend;
use crate::stats::FrameStats;

/// Writes a line to stdout, ignoring a closed pipe (`prism_demo ... | head` must not panic).
macro_rules! say {
    ($($arg:tt)*) => {{
        let _ = writeln!(std::io::stdout(), $($arg)*);
    }};
}

// ───────────────────────────── command line ─────────────────────────────

/// Strict integer parsing: the whole string must be a number inside `lo..=hi`. (`--frames abc`
/// must be an error, not silently 0.)
pub fn parse_int(s: &str, lo: i64, hi: i64) -> Result<i64, String> {
    if s.is_empty() {
        return Err("expected a number, got an empty value".to_owned());
    }
    let v = match s.parse::<i64>() {
        Ok(v) => v,
        Err(e) => {
            use std::num::IntErrorKind::{NegOverflow, PosOverflow};
            return Err(if matches!(e.kind(), PosOverflow | NegOverflow) {
                format!("'{s}' is out of range ({lo}..{hi})")
            } else {
                format!("'{s}' is not an integer")
            });
        }
    };
    if (lo..=hi).contains(&v) { Ok(v) } else { Err(format!("'{s}' is out of range ({lo}..{hi})")) }
}

/// `"a"`, `"P"`, `"space"`, `"Enter"`, `"left"`, `"f1"`... (case-insensitive); `Key::Unknown` if not a key.
pub fn key_from_name(name: &str) -> Key {
    Key::from_name(name).unwrap_or(Key::Unknown)
}

type Handler<O> = Box<dyn Fn(&mut O, &[String]) -> Result<(), String>>;

struct Opt<O> {
    name: String,
    nargs: usize,
    meta: String,
    help: String,
    apply: Handler<O>,
}

/// A strict command-line parser over an options struct `O`: unknown options, missing values and
/// out-of-range numbers are errors, never silently ignored.
pub struct Cli<O> {
    opts: Vec<Opt<O>>,
}

impl<O: 'static> Cli<O> {
    pub fn new() -> Self {
        Cli { opts: Vec::new() }
    }

    /// `nargs` values follow the flag; the handler returns `Err(message)` to reject them.
    pub fn custom(
        &mut self,
        name: &str,
        nargs: usize,
        meta: &str,
        help: &str,
        f: impl Fn(&mut O, &[String]) -> Result<(), String> + 'static,
    ) {
        self.opts.push(Opt {
            name: name.to_owned(),
            nargs,
            meta: meta.to_owned(),
            help: help.to_owned(),
            apply: Box::new(f),
        });
    }

    pub fn flag(&mut self, name: &str, help: &str, set: impl Fn(&mut O) + 'static) {
        self.custom(name, 0, "", help, move |o, _| {
            set(o);
            Ok(())
        });
    }

    pub fn integer(
        &mut self,
        name: &str,
        meta: &str,
        help: &str,
        range: RangeInclusive<i64>,
        set: impl Fn(&mut O, i64) + 'static,
    ) {
        self.custom(name, 1, meta, help, move |o, a| {
            set(o, parse_int(&a[0], *range.start(), *range.end())?);
            Ok(())
        });
    }

    pub fn unsigned64(&mut self, name: &str, meta: &str, help: &str, set: impl Fn(&mut O, u64) + 'static) {
        self.custom(name, 1, meta, help, move |o, a| {
            set(o, parse_int(&a[0], 0, i64::MAX)? as u64);
            Ok(())
        });
    }

    pub fn text(&mut self, name: &str, meta: &str, help: &str, set: impl Fn(&mut O, String) + 'static) {
        self.custom(name, 1, meta, help, move |o, a| {
            set(o, a[0].clone());
            Ok(())
        });
    }

    /// Applies `args` to `target`. On `Err` the message names what is wrong; a rejected value
    /// never reaches the handler, so it cannot clobber an earlier one.
    pub fn parse(&self, target: &mut O, args: &[String]) -> Result<(), String> {
        let mut i = 0;
        while i < args.len() {
            let Some(opt) = self.opts.iter().find(|o| o.name == args[i]) else {
                return Err(format!("unknown option '{}'", args[i]));
            };
            let n = opt.nargs;
            if n > 0 && i + n >= args.len() {
                let plural = if n > 1 { "s" } else { "" };
                let meta = if opt.meta.is_empty() { String::new() } else { format!(" ({})", opt.meta) };
                return Err(format!("option '{}' needs {n} value{plural}{meta}", opt.name));
            }
            (opt.apply)(target, &args[i + 1..=i + n]).map_err(|e| format!("{}: {e}", opt.name))?;
            i += n + 1;
        }
        Ok(())
    }

    /// The `--help` text.
    pub fn usage(&self, program: &str) -> String {
        let left = |o: &Opt<O>| if o.meta.is_empty() { o.name.clone() } else { format!("{} {}", o.name, o.meta) };
        let width = self.opts.iter().map(|o| left(o).len()).max().unwrap_or(0);
        let mut out = format!("{program} [options]\n");
        for o in &self.opts {
            let l = left(o);
            out.push_str(&format!("  {l}{}  {}\n", " ".repeat(width - l.len()), o.help));
        }
        out
    }

    pub fn has(&self, name: &str) -> bool {
        self.opts.iter().any(|o| o.name == name)
    }
}

impl<O: 'static> Default for Cli<O> {
    fn default() -> Self {
        Self::new()
    }
}

// ───────────────────────────── game description ─────────────────────────────

#[derive(Clone, Debug)]
pub struct CommonOptions {
    pub headless: bool,
    pub autopilot: bool,
    pub debug_colliders: bool,
    pub debug_overlay: bool,
    pub verify_determinism: bool,
    pub print_hash: bool,
    pub help: bool,
    pub no_adaptive: bool,
    /// Print the wall-clock frame-time summary (p50, p99, max) when the run ends.
    pub frame_report: bool,
    /// Hex; `None` = no expectation.
    pub expect_state_hash: Option<String>,
    /// Path; `None` = off.
    pub state_trace: Option<String>,
    /// `0`: the game's default.
    pub frames: i32,
    pub width: i32,
    pub height: i32,
    pub seed: u64,
    /// Frame -> PNG path.
    pub shots: Vec<(i32, String)>,
    /// Frame -> key tapped (headless scripted input).
    pub presses: Vec<(i32, Key)>,
}

impl Default for CommonOptions {
    fn default() -> Self {
        CommonOptions {
            headless: false,
            autopilot: false,
            debug_colliders: false,
            debug_overlay: false,
            verify_determinism: false,
            print_hash: false,
            help: false,
            no_adaptive: false,
            frame_report: false,
            expect_state_hash: None,
            state_trace: None,
            frames: 0,
            width: 1280,
            height: 720,
            seed: 1,
            shots: Vec::new(),
            presses: Vec::new(),
        }
    }
}

/// Everything parsed from the command line: the common flags plus the game's own options.
#[derive(Clone, Debug, Default)]
pub struct Run<O> {
    pub common: CommonOptions,
    pub game: O,
}

/// Where a game registers its own flags (each handler receives the game's options struct).
pub struct GameCli<'a, O> {
    cli: &'a mut Cli<Run<O>>,
}

impl<O: 'static> GameCli<'_, O> {
    pub fn flag(&mut self, name: &str, help: &str, set: impl Fn(&mut O) + 'static) {
        self.cli.flag(name, help, move |r| set(&mut r.game));
    }

    pub fn integer(
        &mut self,
        name: &str,
        meta: &str,
        help: &str,
        range: RangeInclusive<i64>,
        set: impl Fn(&mut O, i64) + 'static,
    ) {
        self.cli.integer(name, meta, help, range, move |r, v| set(&mut r.game, v));
    }

    pub fn unsigned64(&mut self, name: &str, meta: &str, help: &str, set: impl Fn(&mut O, u64) + 'static) {
        self.cli.unsigned64(name, meta, help, move |r, v| set(&mut r.game, v));
    }

    pub fn text(&mut self, name: &str, meta: &str, help: &str, set: impl Fn(&mut O, String) + 'static) {
        self.cli.text(name, meta, help, move |r, v| set(&mut r.game, v));
    }

    /// `nargs` values follow the flag; the handler returns `Err(message)` to reject them.
    pub fn custom(
        &mut self,
        name: &str,
        nargs: usize,
        meta: &str,
        help: &str,
        f: impl Fn(&mut O, &[String]) -> Result<(), String> + 'static,
    ) {
        self.cli.custom(name, nargs, meta, help, move |r, a| f(&mut r.game, a));
    }
}

/// A game: what the harness needs to run it windowed, headless, deterministically and under test.
pub trait Game: 'static {
    /// Game-specific command-line options.
    type Options: Default + 'static;
    /// Shown in `--help`.
    const BINARY: &'static str;
    /// Window title.
    const TITLE: &'static str;
    /// Prefix of the headless result line.
    const TAG: &'static str;
    const DEFAULT_FRAMES: i32 = 900;

    /// Game-specific flags.
    fn add_options(_cli: &mut GameCli<Self::Options>) {}
    /// Tweaks the [`EngineConfig`] (optional).
    fn configure(_cfg: &mut EngineConfig, _common: &CommonOptions, _opts: &Self::Options) {}
    /// Builds the first scene; called once per run. An `Err` is a fatal error (exit 1).
    fn make_scene(common: &CommonOptions, opts: &Self::Options) -> Result<Box<dyn Scene>, String>;
    /// Text for the result line (optional). The scene is reachable with `engine.scene::<T>()`.
    fn summary(_engine: &Engine, _opts: &Self::Options) -> String {
        String::new()
    }
    /// `0` = pass; anything else exits with status 2.
    fn check(_engine: &Engine, _opts: &Self::Options) -> i32 {
        0
    }
}

// ───────────────────────────── runner ─────────────────────────────

struct RunResult {
    hash: u64,
    state_hash: u64,
    summary: String,
    check: i32,
    unreached_shots: usize,
    frame_times: FrameStats,
}

fn make_config<G: Game>(run: &Run<G::Options>, headless: bool) -> EngineConfig {
    let o = &run.common;
    let mut cfg = EngineConfig {
        title: G::TITLE.to_owned(),
        width: o.width,
        height: o.height,
        backend: if headless { Backend::Software } else { Backend::Auto },
        vsync: !headless,
        // windowed play holds its frame rate (draw-only; see quality.rs); headless runs never adapt
        adaptive_quality: !headless && !o.no_adaptive,
        seed: o.seed,
        ..EngineConfig::default()
    };
    G::configure(&mut cfg, o, &run.game);
    cfg
}

fn new_engine<G: Game>(run: &Run<G::Options>, headless: bool) -> Result<Engine, String> {
    let mut engine = Engine::new(make_config::<G>(run, headless)).map_err(|e| e.to_string())?;
    engine.set_scene(G::make_scene(&run.common, &run.game)?);
    engine.debug_colliders = run.common.debug_colliders;
    engine.debug_overlay = run.common.debug_overlay;
    Ok(engine)
}

/// One complete deterministic headless run in a fresh engine: exactly one fixed step per frame.
fn run_headless<G: Game>(run: &Run<G::Options>, frames: i32, with_shots: bool) -> Result<RunResult, String> {
    let o = &run.common;
    let mut engine = new_engine::<G>(run, true)?;

    if !o.presses.is_empty() {
        // a tap: down, then up three frames later
        let script = o
            .presses
            .iter()
            .flat_map(|&(f, key)| {
                let f = f as u64;
                [ScriptedKey { frame: f, key, down: true }, ScriptedKey { frame: f + 3, key, down: false }]
            })
            .collect();
        engine.set_input_script(script);
    }

    let mut trace = None;
    if with_shots && let Some(path) = &o.state_trace {
        match File::create(path) {
            Ok(f) => trace = Some(BufWriter::new(f)),
            Err(e) => eprintln!("[{}] cannot write {path}: {e}", G::TAG),
        }
    }
    let mut fired = vec![false; o.shots.len()];
    for f in 0..frames {
        if with_shots {
            for (i, (frame, path)) in o.shots.iter().enumerate() {
                if *frame == f {
                    engine.request_screenshot(path);
                    fired[i] = true;
                }
            }
        }
        engine.step(0.0);
        if let Some(t) = trace.as_mut() {
            let _ = writeln!(t, "{f} {:016x}", engine.state_hash());
        }
    }
    if let Some(mut t) = trace {
        let _ = t.flush();
    }
    Ok(RunResult {
        hash: engine.capture_frame().map_or(0, |img| img.hash()),
        state_hash: engine.state_hash(),
        summary: G::summary(&engine, &run.game),
        check: G::check(&engine, &run.game),
        unreached_shots: if with_shots { fired.iter().filter(|&&b| !b).count() } else { 0 },
        frame_times: engine.frame_stats().clone(),
    })
}

fn common_options<G: Game>(cli: &mut Cli<Run<G::Options>>) {
    cli.flag("--headless", "software renderer, no window; runs --frames frames, then exits", |r| {
        r.common.headless = true
    });
    cli.flag("--autopilot", "a bot plays the game", |r| r.common.autopilot = true);
    cli.integer(
        "--frames",
        "N",
        &format!(
            "frames to run, then exit (headless default {}; a window runs until closed unless given)",
            G::DEFAULT_FRAMES
        ),
        1..=10_000_000,
        |r, v| r.common.frames = v as i32,
    );
    cli.custom("--shot", 2, "F PATH", "save a PNG screenshot at frame F (repeatable)", |r, a| {
        let f = parse_int(&a[0], 0, 100_000_000)?;
        r.common.shots.push((f as i32, a[1].clone()));
        Ok(())
    });
    cli.custom(
        "--press",
        2,
        "F KEY",
        "tap KEY at frame F in headless mode, e.g. --press 300 p (repeatable)",
        |r, a| {
            let f = parse_int(&a[0], 0, 100_000_000)?;
            let key = key_from_name(&a[1]);
            if key == Key::Unknown {
                return Err(format!("'{}' is not a key name (try a letter, space, enter, left, f1, ...)", a[1]));
            }
            r.common.presses.push((f as i32, key));
            Ok(())
        },
    );
    cli.custom("--size", 1, "WxH", "logical resolution (default 1280x720)", |r, a| {
        let (w, h) = a[0].split_once('x').ok_or_else(|| "expected WxH, e.g. 1280x720".to_owned())?;
        let (w, h) = (parse_int(w, 64, 8192)?, parse_int(h, 64, 8192)?);
        (r.common.width, r.common.height) = (w as i32, h as i32);
        Ok(())
    });
    cli.unsigned64("--seed", "N", "RNG seed (default 1)", |r, v| r.common.seed = v);
    cli.flag("--colliders", "start with the F2 collider overlay on", |r| r.common.debug_colliders = true);
    cli.flag("--stats", "start with the F1 stats overlay on", |r| r.common.debug_overlay = true);
    cli.flag("--no-adaptive", "keep full render quality even when frames run long", |r| r.common.no_adaptive = true);
    cli.flag("--frame-report", "print frame-time statistics (p50, p99, max, spread) when the run ends", |r| {
        r.common.frame_report = true;
    });
    cli.flag("--hash", "accepted for compatibility (the frame hash is always printed)", |r| r.common.print_hash = true);
    cli.flag("--verify-determinism", "run twice from scratch and fail (exit 3) unless both final frames match", |r| {
        r.common.verify_determinism = true;
    });
    cli.text(
        "--expect-state-hash",
        "HEX",
        "fail (exit 4) unless the final simulation state hash equals HEX",
        |r, v| {
            r.common.expect_state_hash = Some(v);
        },
    );
    cli.text(
        "--state-trace",
        "PATH",
        "write the state hash after every frame to PATH (for diffing runs/machines)",
        |r, v| {
            r.common.state_trace = Some(v);
        },
    );
    cli.flag("--help", "show this message", |r| r.common.help = true);
}

/// Runs the game with the process's command line.
pub fn run_game<G: Game>() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    ExitCode::from(u8::try_from(run_game_with_args::<G>(&args)).unwrap_or(1))
}

/// Builds the engine exactly as `run_game_with_args::<G>(args)` would (same options, same config, same scene), without
/// running it. Tests and tools use it to step a game themselves: count allocations per frame, inspect a scene, dump
/// state. `headless` picks the software renderer and fixed settings; pass the same flags you would pass the executable
/// (`--autopilot`, `--seed 7`, ...).
pub fn build_engine<G: Game>(args: &[String], headless: bool) -> Result<Engine, String> {
    let mut cli = Cli::<Run<G::Options>>::new();
    common_options::<G>(&mut cli);
    G::add_options(&mut GameCli { cli: &mut cli });
    let mut run = Run { common: CommonOptions::default(), game: G::Options::default() };
    cli.parse(&mut run, args).map_err(|e| format!("{}: {e}", G::BINARY))?;
    run.common.headless = headless;
    new_engine::<G>(&run, headless)
}

/// Like [`run_game`] with explicit arguments (without the program name); returns the exit code.
pub fn run_game_with_args<G: Game>(args: &[String]) -> i32 {
    let mut cli = Cli::<Run<G::Options>>::new();
    common_options::<G>(&mut cli);
    G::add_options(&mut GameCli { cli: &mut cli });

    let mut run = Run { common: CommonOptions::default(), game: G::Options::default() };
    if let Err(e) = cli.parse(&mut run, args) {
        eprint!("{}: {e}\n\n{}", G::BINARY, cli.usage(G::BINARY));
        return 64;
    }
    if run.common.help {
        let _ = write!(std::io::stdout(), "{}", cli.usage(G::BINARY));
        return 0;
    }

    if !run.common.headless && !cfg!(feature = "window") {
        say!("[{}] this build has no window backend; running the headless autopilot instead", G::TAG);
        run.common.headless = true;
        run.common.autopilot = true;
    }
    match execute::<G>(&run) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("Fatal: {e}");
            if !run.common.headless {
                eprintln!("(no usable display? try --headless)");
            }
            1
        }
    }
}

fn execute<G: Game>(run: &Run<G::Options>) -> Result<i32, String> {
    let o = &run.common;
    if !o.headless {
        let mut engine = new_engine::<G>(run, false)?;
        if o.frames > 0 {
            engine.run_frames(o.frames as u64);
        } else {
            engine.run();
        }
        if o.frame_report {
            say!("[{}] frame times: {}", G::TAG, engine.frame_stats().summary());
        }
        return Ok(0);
    }

    let tag = G::TAG;
    let frames = if o.frames > 0 { o.frames } else { G::DEFAULT_FRAMES };
    let r = run_headless::<G>(run, frames, true)?;
    let summary = if r.summary.is_empty() { String::new() } else { format!(", {}", r.summary) };
    say!("[{tag}] {frames} frames{summary}, frame hash {:016x}, state hash {:016x}", r.hash, r.state_hash);
    if o.frame_report {
        say!("[{tag}] frame times: {}", r.frame_times.summary());
    }
    if r.unreached_shots > 0 {
        eprintln!(
            "[{tag}] warning: {} --shot frame(s) were beyond --frames {frames} and never fired",
            r.unreached_shots
        );
    }

    if o.verify_determinism {
        let again = run_headless::<G>(run, frames, false)?;
        if again.hash != r.hash || again.state_hash != r.state_hash {
            eprintln!(
                "[{tag}] NOT DETERMINISTIC: frame hash {:016x} vs {:016x}, state hash {:016x} vs {:016x} on an identical rerun",
                r.hash, again.hash, r.state_hash, again.state_hash
            );
            return Ok(3);
        }
        say!("[{tag}] deterministic: two identical runs produced the same final frame and state");
    }
    if let Some(text) = &o.expect_state_hash {
        let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")).unwrap_or(text);
        let Ok(want) = u64::from_str_radix(digits, 16) else {
            eprintln!("[{tag}] --expect-state-hash: '{text}' is not a hex number");
            return Ok(64);
        };
        if want != r.state_hash {
            eprintln!("[{tag}] STATE HASH MISMATCH: expected {want:016x}, got {:016x}", r.state_hash);
            return Ok(4);
        }
        say!("[{tag}] state hash matches the golden value");
    }
    if r.check != 0 {
        eprintln!("[{tag}] FAILED (check returned {})", r.check);
        return Ok(2);
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Scene;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parse_int_is_strict() {
        assert_eq!(parse_int("42", 0, 100), Ok(42));
        assert_eq!(parse_int("-7", -10, 10), Ok(-7));
        assert!(parse_int("", 0, 100).is_err());
        assert!(parse_int("abc", 0, 100).unwrap_err().contains("not an integer"));
        assert!(parse_int("12abc", 0, 100).is_err(), "atoi() would have accepted this as 12");
        assert!(parse_int("1.5", 0, 100).is_err());
        assert!(parse_int("5 ", 0, 100).is_err());
        assert!(parse_int(" 5", 0, 100).is_err());
        assert!(parse_int("101", 0, 100).unwrap_err().contains("out of range"));
        assert!(parse_int("-1", 0, 100).is_err());
        assert!(
            parse_int("99999999999999999999999", 0, i64::MAX).unwrap_err().contains("out of range"),
            "overflow, not wraparound"
        );
    }

    #[derive(Default)]
    struct Opts {
        flag: bool,
        n: i64,
        lo: i64,
        seed: u64,
        path: String,
        pairs: Vec<(i64, String)>,
    }

    fn opts_cli() -> Cli<Opts> {
        let mut cli = Cli::<Opts>::new();
        cli.flag("--flag", "a flag", |o| o.flag = true);
        cli.integer("--n", "N", "a number", 1..=10, |o, v| o.n = v);
        cli.integer("--lo", "N", "negative allowed", -5..=5, |o, v| o.lo = v);
        cli.unsigned64("--seed", "N", "seed", |o, v| o.seed = v);
        cli.text("--path", "P", "a path", |o, v| o.path = v);
        cli.custom("--pair", 2, "A B", "two values", |o, a| {
            o.pairs.push((parse_int(&a[0], 0, 99)?, a[1].clone()));
            Ok(())
        });
        cli
    }

    #[test]
    fn cli_parses_and_reports_errors() {
        let cli = opts_cli();
        let mut o = Opts { n: 7, ..Opts::default() };
        assert!(cli.parse(&mut o, &[]).is_ok());
        let ok = args(&["--flag", "--n", "3", "--lo", "-4", "--seed", "123456789012", "--path", "a b.png"]);
        assert!(cli.parse(&mut o, &ok).is_ok());
        assert!(o.flag && o.n == 3 && o.lo == -4 && o.seed == 123_456_789_012 && o.path == "a b.png");
        assert!(cli.parse(&mut o, &args(&["--pair", "1", "x", "--pair", "2", "y"])).is_ok());
        assert_eq!(o.pairs, vec![(1, "x".to_owned()), (2, "y".to_owned())]);

        // each failure names the offending option and none of them is silently accepted
        let err = |a: &[&str]| cli.parse(&mut Opts::default(), &args(a)).unwrap_err();
        assert!(err(&["--n", "abc"]).contains("--n"));
        assert!(err(&["--n", "11"]).contains("out of range"));
        assert!(err(&["--n"]).contains("needs 1 value"));
        assert!(err(&["--pair", "1"]).contains("needs 2 values"));
        assert!(err(&["--nope"]).contains("unknown option '--nope'"));
        assert!(err(&["--flag", "stray"]).contains("unknown option 'stray'"));
        assert!(!err(&["--seed", "-1"]).is_empty(), "seeds are unsigned");
        let mut o = Opts { n: 5, ..Opts::default() };
        assert!(cli.parse(&mut o, &args(&["--n", "99"])).is_err());
        assert_eq!(o.n, 5, "a rejected value does not clobber the old one");

        assert!(cli.has("--flag") && !cli.has("--nope"));
        let u = cli.usage("prog");
        assert!(u.starts_with("prog [options]") && u.contains("--pair A B") && u.contains("a path"));
    }

    // ---- a tiny game to drive the runner end to end ----

    struct Counter {
        ticks: u32,
    }
    impl Scene for Counter {
        fn on_fixed_update(&mut self, _: &mut Engine, _: f32) {
            self.ticks += 1;
        }
        fn on_hash(&self, _: &Engine, h: &mut crate::hash::StateHasher) {
            h.add_u32(self.ticks);
        }
    }

    struct Tiny;
    #[derive(Default)]
    struct TinyOpts {
        need: i64,
    }
    impl Game for Tiny {
        type Options = TinyOpts;
        const BINARY: &'static str = "tiny";
        const TITLE: &'static str = "Tiny";
        const TAG: &'static str = "tiny";
        const DEFAULT_FRAMES: i32 = 30;
        fn add_options(cli: &mut GameCli<TinyOpts>) {
            cli.integer("--need", "N", "fail below N ticks", 0..=1_000_000, |o, v| o.need = v);
        }
        fn make_scene(_: &CommonOptions, _: &TinyOpts) -> Result<Box<dyn Scene>, String> {
            Ok(Box::new(Counter { ticks: 0 }))
        }
        fn summary(e: &Engine, _: &TinyOpts) -> String {
            format!("ticks {}", e.scene::<Counter>().map_or(0, |c| c.ticks))
        }
        fn check(e: &Engine, o: &TinyOpts) -> i32 {
            i32::from(i64::from(e.scene::<Counter>().map_or(0, |c| c.ticks)) < o.need)
        }
    }

    #[test]
    fn runner_exit_codes() {
        let run = |a: &[&str]| run_game_with_args::<Tiny>(&args(a));
        assert_eq!(run(&["--headless", "--size", "64x64", "--verify-determinism"]), 0);
        assert_eq!(run(&["--headless", "--size", "64x64", "--need", "100000"]), 2, "the game's own check failed");
        assert_eq!(run(&["--headless", "--size", "64x64", "--expect-state-hash", "1234"]), 4);
        assert_eq!(run(&["--headless", "--size", "64x64", "--expect-state-hash", "zz"]), 64);
        assert_eq!(run(&["--frames", "abc"]), 64);
        assert_eq!(run(&["--bogus"]), 64);
        assert_eq!(run(&["--help"]), 0);
        assert_eq!(run(&["--press", "3", "notakey"]), 64);
        assert_eq!(run(&["--size", "10x10"]), 64);
    }

    #[test]
    fn state_hash_golden_roundtrip_and_trace() {
        let dir = std::env::temp_dir().join(format!("prism-harness-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let trace = dir.join("trace.txt");
        let shot = dir.join("shot.png");
        let (t, s) = (trace.to_string_lossy().into_owned(), shot.to_string_lossy().into_owned());
        let code = run_game_with_args::<Tiny>(&args(&[
            "--headless",
            "--size",
            "64x64",
            "--frames",
            "10",
            "--state-trace",
            &t,
            "--shot",
            "5",
            &s,
        ]));
        assert_eq!(code, 0);
        let lines: Vec<String> = std::fs::read_to_string(&trace).unwrap().lines().map(str::to_owned).collect();
        assert_eq!(lines.len(), 10);
        assert!(lines[0].starts_with("0 ") && lines[9].starts_with("9 "));
        let last = lines[9].split(' ').nth(1).unwrap().to_owned();
        let again = run_game_with_args::<Tiny>(&args(&[
            "--headless",
            "--size",
            "64x64",
            "--frames",
            "10",
            "--expect-state-hash",
            &last,
        ]));
        assert_eq!(again, 0, "the traced final hash is the golden value");
        assert!(crate::image::Image::load_png(&shot).is_ok(), "the screenshot is a valid PNG");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
