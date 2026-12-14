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
//! --input FILE --size WxH --seed N --colliders --stats --verify-determinism --expect-state-hash HEX
//! --state-trace PATH --report PATH --dump-state PATH --dump-at FRAME --help`.
//!
//! For tools and AI agents: `--report PATH` writes the whole outcome of a headless run as JSON (status, exit code,
//! hashes, which screenshots were taken, every problem found), `--input FILE` replays a script of key events
//! ([`crate::script`]) and `--dump-state PATH` writes a readable JSON snapshot of the world ([`crate::dump`]).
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

use crate::audio::{AudioStats, WavSink};
use crate::diag::{ParseError, did_you_mean};
use crate::dump::DumpRegistry;
use crate::engine::{Engine, EngineConfig, Scene, ScriptedInput};
use crate::input::Key;
use crate::json::JsonWriter;
use crate::renderer::Backend;
use crate::script;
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

/// A 64-bit hash in hex, with or without a `0x` prefix.
pub fn parse_hex(text: &str) -> Result<u64, String> {
    let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")).unwrap_or(text);
    u64::from_str_radix(digits, 16)
        .map_err(|_| format!("'{text}' is not a hex number (1 to 16 digits 0-9 a-f, as printed in `state hash ...`)"))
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
                let hint = match did_you_mean(&args[i], self.opts.iter().map(|o| o.name.as_str())) {
                    Some(s) => format!(" (did you mean '{s}'?)"),
                    None => String::new(),
                };
                return Err(format!("unknown option '{}'{hint}; --help lists every option", args[i]));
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
    /// Windowed: do not open the sound card (the game runs silent).
    pub no_sound: bool,
    /// Windowed: do not read real controllers.
    pub no_gamepad: bool,
    /// Print the wall-clock frame-time summary (p50, p99, max) when the run ends.
    pub frame_report: bool,
    /// Hex; `None` = no expectation.
    pub expect_state_hash: Option<String>,
    /// Path; `None` = off.
    pub state_trace: Option<String>,
    /// Path of the JSON run report; `None` = off.
    pub report: Option<String>,
    /// Path of the `--input` script (parsed into `input_script` before the run); `None` = off.
    pub input_file: Option<String>,
    /// Events from the `--input` script.
    pub input_script: Vec<ScriptedInput>,
    /// Path of the JSON world dump; `None` = off.
    pub dump_state: Option<String>,
    /// Path of the WAV file everything the game plays is written to (headless); `None` = off.
    pub audio_dump: Option<String>,
    /// Frame after whose step the world is dumped; `None` = after the last frame.
    pub dump_at: Option<i32>,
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
            no_sound: false,
            no_gamepad: false,
            frame_report: false,
            expect_state_hash: None,
            state_trace: None,
            report: None,
            input_file: None,
            input_script: Vec::new(),
            dump_state: None,
            audio_dump: None,
            dump_at: None,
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
    /// Adds the game's own component types to the `--dump-state` snapshot (the engine's are already there).
    fn register_dump(_dump: &mut DumpRegistry) {}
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
    /// For every `--shot`, in command-line order: did the run reach its frame?
    shots_reached: Vec<bool>,
    /// `--dump-state` given: was the file written (`false`: its frame was beyond `--frames`)?
    dump_written: Option<bool>,
    frame_times: FrameStats,
    /// What the mixer produced: frames, hash of the samples, peak level, sounds started.
    audio: AudioStats,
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
    G::register_dump(&mut engine.dump);
    engine.debug_colliders = run.common.debug_colliders;
    engine.debug_overlay = run.common.debug_overlay;
    Ok(engine)
}

/// Frame whose step the `--dump-state` snapshot follows (the last frame unless `--dump-at` says otherwise).
fn dump_frame(o: &CommonOptions, frames: i32) -> i32 {
    o.dump_at.unwrap_or(frames - 1)
}

/// The scripted input of a run: every `--press` as a tap, then the `--input` file's events.
fn input_events(o: &CommonOptions) -> Vec<ScriptedInput> {
    let mut events: Vec<ScriptedInput> =
        o.presses.iter().flat_map(|&(f, key)| script::tap(f as u64, key)).map(ScriptedInput::from).collect();
    events.extend_from_slice(&o.input_script);
    events
}

/// One complete deterministic headless run in a fresh engine: exactly one fixed step per frame.
fn run_headless<G: Game>(run: &Run<G::Options>, frames: i32, with_shots: bool) -> Result<RunResult, String> {
    let o = &run.common;
    let mut engine = new_engine::<G>(run, true)?;

    let events = input_events(o);
    if !events.is_empty() {
        engine.set_input_events(events);
    }

    let mut trace = None;
    if with_shots && let Some(path) = &o.state_trace {
        match File::create(path) {
            Ok(f) => trace = Some(BufWriter::new(f)),
            Err(e) => eprintln!("[{}] cannot write {path}: {e}", G::TAG),
        }
    }
    if with_shots && let Some(path) = &o.audio_dump {
        let file = File::create(path).map_err(|e| format!("cannot write the --audio-dump file {path}: {e}"))?;
        let sink = WavSink::new(BufWriter::new(file))
            .map_err(|e| format!("cannot write the --audio-dump file {path}: {e}"))?;
        engine.audio.set_sink(Box::new(sink));
    }
    let dump_path = if with_shots { o.dump_state.as_deref() } else { None };
    let mut dump_written = dump_path.map(|_| false);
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
        if let Some(path) = dump_path
            && f == dump_frame(o, frames)
        {
            std::fs::write(path, engine.dump_state())
                .map_err(|e| format!("cannot write the --dump-state file {path}: {e}"))?;
            dump_written = Some(true);
        }
    }
    if let Some(mut t) = trace {
        let _ = t.flush();
    }
    if with_shots && let Some(path) = &o.audio_dump {
        engine.audio.finish().map_err(|e| format!("cannot write the --audio-dump file {path}: {e}"))?;
    }
    Ok(RunResult {
        hash: engine.capture_frame().map_or(0, |img| img.hash()),
        state_hash: engine.state_hash(),
        summary: G::summary(&engine, &run.game),
        check: G::check(&engine, &run.game),
        shots_reached: if with_shots { fired } else { Vec::new() },
        dump_written,
        frame_times: engine.frame_stats().clone(),
        audio: engine.audio.stats(),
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
                let hint = match did_you_mean(&a[1], script::KEY_NAMES.iter().copied()) {
                    Some(s) => format!("did you mean '{s}'? "),
                    None => String::new(),
                };
                return Err(format!("'{}' is not a key name ({hint}try a letter, space, enter, left, f1, ...)", a[1]));
            }
            r.common.presses.push((f as i32, key));
            Ok(())
        },
    );
    cli.text(
        "--input",
        "FILE",
        "headless: replay key events from FILE, one `FRAME KEY down|up|tap` per line (see docs/AGENTS.md)",
        |r, v| r.common.input_file = Some(v),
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
    cli.flag("--no-sound", "windowed: do not open the sound card (headless runs never do)", |r| {
        r.common.no_sound = true
    });
    cli.flag("--no-gamepad", "windowed: do not read real controllers (scripts can still plug in pads)", |r| {
        r.common.no_gamepad = true;
    });
    cli.flag("--frame-report", "print frame-time statistics (p50, p99, max, spread) when the run ends", |r| {
        r.common.frame_report = true;
    });
    cli.flag("--hash", "accepted for compatibility (the frame hash is always printed)", |r| r.common.print_hash = true);
    cli.flag("--verify-determinism", "run twice from scratch and fail (exit 3) unless both final frames match", |r| {
        r.common.verify_determinism = true;
    });
    cli.custom(
        "--expect-state-hash",
        1,
        "HEX",
        "fail (exit 4) unless the final simulation state hash equals HEX",
        |r, a| {
            parse_hex(&a[0])?;
            r.common.expect_state_hash = Some(a[0].clone());
            Ok(())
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
    cli.text(
        "--report",
        "PATH",
        "write the outcome of the run (status, exit code, hashes, problems) to PATH as JSON",
        |r, v| r.common.report = Some(v),
    );
    cli.text(
        "--dump-state",
        "PATH",
        "headless: write a JSON snapshot of every entity and component to PATH (after the last frame, or --dump-at)",
        |r, v| r.common.dump_state = Some(v),
    );
    cli.custom(
        "--dump-at",
        1,
        "FRAME",
        "with --dump-state: dump after this frame's step instead of the last",
        |r, a| {
            r.common.dump_at = Some(parse_int(&a[0], 0, 100_000_000)? as i32);
            Ok(())
        },
    );
    cli.text(
        "--audio-dump",
        "PATH",
        "headless: write everything the game plays to PATH as a 48 kHz stereo WAV (the report always carries its hash)",
        |r, v| r.common.audio_dump = Some(v),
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

/// What the `--report` file says about a run.
struct Report<'a> {
    code: i32,
    /// `None` for a windowed run that has no fixed frame count.
    frames: Option<i32>,
    result: Option<&'a RunResult>,
    deterministic: Option<bool>,
    golden_match: Option<bool>,
    problems: &'a [String],
}

/// Writes `--report` (best effort in error paths: the caller decides what a failure to write means).
fn write_report<G: Game>(run: &Run<G::Options>, report: &Report<'_>) -> Result<(), String> {
    let o = &run.common;
    let Some(path) = &o.report else { return Ok(()) };
    let mut w = JsonWriter::new();
    w.begin_object();
    w.field_u64("format", 1);
    w.field_str("game", G::BINARY);
    w.field_str("engine_version", env!("CARGO_PKG_VERSION"));
    w.field_str(
        "status",
        match report.code {
            0 => "pass",
            1 | 64 => "error",
            _ => "fail",
        },
    );
    w.field_i64("exit_code", i64::from(report.code));
    w.field_str("mode", if o.headless { "headless" } else { "windowed" });
    match report.frames {
        Some(f) => w.field_i64("frames", i64::from(f)),
        None => w.key("frames").null(),
    };
    w.field_u64("seed", o.seed);
    w.key("size").begin_array().i64(i64::from(o.width)).i64(i64::from(o.height)).end_array();
    w.field_bool("autopilot", o.autopilot);
    match report.result {
        Some(r) => {
            w.field_hex("frame_hash", r.hash);
            w.field_hex("state_hash", r.state_hash);
            w.field_str("summary", &r.summary);
            w.field_i64("game_check", i64::from(r.check));
        }
        None => {
            w.key("frame_hash").null();
            w.key("state_hash").null();
            w.key("summary").null();
            w.key("game_check").null();
        }
    }
    match report.deterministic {
        Some(b) => w.field_bool("deterministic", b),
        None => w.key("deterministic").null(),
    };
    match report.result {
        Some(r) => {
            let a = &r.audio;
            w.key("audio").begin_object();
            w.field_u64("frames", a.frames).field_hex("hash", a.hash).field_f64("peak", f64::from(a.peak));
            w.field_u64("voices_started", a.started).field_u64("voices_stolen", a.stolen);
            match &o.audio_dump {
                Some(path) => w.field_str("dump", path),
                None => w.key("dump").null(),
            };
            w.end_object();
        }
        None => {
            w.key("audio").null();
        }
    }
    match &o.expect_state_hash {
        Some(h) => w.field_str("expected_state_hash", h),
        None => w.key("expected_state_hash").null(),
    };
    match report.golden_match {
        Some(b) => w.field_bool("state_hash_matches", b),
        None => w.key("state_hash_matches").null(),
    };
    w.key("input").begin_object();
    w.field_u64("presses", o.presses.len() as u64);
    match &o.input_file {
        Some(f) => w.field_str("script_file", f),
        None => w.key("script_file").null(),
    };
    w.field_u64("script_events", o.input_script.len() as u64);
    w.end_object();
    w.key("shots").begin_array();
    for (i, (frame, shot_path)) in o.shots.iter().enumerate() {
        let reached = report.result.and_then(|r| r.shots_reached.get(i).copied());
        w.begin_object().field_i64("frame", i64::from(*frame)).field_str("path", shot_path);
        match reached {
            Some(b) => w.field_bool("reached", b),
            None => w.key("reached").null(),
        };
        w.end_object();
    }
    w.end_array();
    match (&o.dump_state, report.frames) {
        (Some(dump_path), frames) => {
            w.key("dump").begin_object().field_str("path", dump_path);
            match frames.map(|f| dump_frame(o, f)) {
                Some(f) => w.field_i64("frame", i64::from(f)),
                None => w.key("frame").null(),
            };
            match report.result.and_then(|r| r.dump_written) {
                Some(b) => w.field_bool("written", b),
                None => w.key("written").null(),
            };
            w.end_object();
        }
        (None, _) => {
            w.key("dump").null();
        }
    }
    if o.frame_report
        && let Some(r) = report.result
    {
        let t = &r.frame_times;
        w.key("timing").begin_object();
        w.field_u64("frames", t.count()).field_f64("mean_ms", t.mean_ms());
        w.field_f64("p50_ms", t.percentile_ms(50.0)).field_f64("p99_ms", t.percentile_ms(99.0));
        w.field_f64("max_ms", t.max_ms()).field_f64("spread", t.spread());
        w.end_object();
    }
    w.key("problems").begin_array();
    for p in report.problems {
        w.string(p);
    }
    w.end_array();
    w.end_object();
    std::fs::write(path, w.finish()).map_err(|e| format!("cannot write the --report file {path}: {e}"))
}

/// A report for a run that never started (bad command line, unreadable script, fatal error).
fn write_failure_report<G: Game>(run: &Run<G::Options>, code: i32, problem: &str) {
    let report = Report {
        code,
        frames: None,
        result: None,
        deterministic: None,
        golden_match: None,
        problems: &[problem.to_owned()],
    };
    if let Err(e) = write_report::<G>(run, &report) {
        eprintln!("{}: {e}", G::BINARY);
    }
}

/// Like [`run_game`] with explicit arguments (without the program name); returns the exit code.
pub fn run_game_with_args<G: Game>(args: &[String]) -> i32 {
    let mut cli = Cli::<Run<G::Options>>::new();
    common_options::<G>(&mut cli);
    G::add_options(&mut GameCli { cli: &mut cli });

    let mut run = Run { common: CommonOptions::default(), game: G::Options::default() };
    if let Err(e) = cli.parse(&mut run, args) {
        eprint!("{}: {e}\n\n{}", G::BINARY, cli.usage(G::BINARY));
        write_failure_report::<G>(&run, 64, &format!("{}: {e}", G::BINARY));
        return 64;
    }
    if run.common.help {
        let _ = write!(std::io::stdout(), "{}", cli.usage(G::BINARY));
        return 0;
    }
    if run.common.dump_at.is_some() && run.common.dump_state.is_none() {
        let e = ParseError::whole(
            "--dump-at",
            "has no effect without --dump-state",
            "add --dump-state PATH, or remove --dump-at",
        );
        eprintln!("{}: {e}", G::BINARY);
        write_failure_report::<G>(&run, 64, &e.to_string());
        return 64;
    }
    if let Some(path) = run.common.input_file.clone() {
        match script::load(&path) {
            Ok(events) => run.common.input_script = events,
            Err(e) => {
                eprintln!("{}: {e}", G::BINARY);
                write_failure_report::<G>(&run, 64, &e.to_string());
                return 64;
            }
        }
    }

    if !run.common.headless && !cfg!(feature = "window") {
        say!("[{}] this build has no window backend; running the headless autopilot instead", G::TAG);
        run.common.headless = true;
        run.common.autopilot = true;
    }
    if !run.common.headless
        && (!run.common.presses.is_empty()
            || run.common.input_file.is_some()
            || run.common.dump_state.is_some()
            || !run.common.shots.is_empty())
    {
        eprintln!(
            "[{}] warning: --press, --input, --shot and --dump-state only apply with --headless; this windowed run ignores them",
            G::TAG
        );
    }
    match execute::<G>(&run) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("Fatal: {e}");
            if !run.common.headless {
                eprintln!("(no usable display? try --headless)");
            }
            write_failure_report::<G>(&run, 1, &e);
            1
        }
    }
}

/// A window gets the sound card and the real controllers (when compiled in and not switched off). A headless run
/// never does: it must reproduce, and a machine without either must still run it. Neither is fatal when missing: the
/// game starts silent, or on the keyboard, and says so on stderr.
#[cfg_attr(not(any(feature = "sound", feature = "gamepad")), allow(unused_variables))]
fn attach_devices<G: Game>(engine: &mut Engine, o: &CommonOptions) {
    #[cfg(feature = "sound")]
    if !o.no_sound {
        match crate::audio_device::DeviceSink::open() {
            Ok(sink) => {
                say!("[{}] sound: {}", G::TAG, sink.description());
                engine.audio.set_sink(Box::new(sink));
            }
            Err(e) => eprintln!("[{}] no sound: {e} (--no-sound stops this message)", G::TAG),
        }
    }
    #[cfg(feature = "gamepad")]
    if !o.no_gamepad {
        match crate::gamepad_device::GilrsPads::open() {
            Ok(pads) => {
                let names = pads.names();
                if !names.is_empty() {
                    say!("[{}] controllers: {}", G::TAG, names.join(", "));
                }
                engine.set_pad_source(Box::new(pads));
            }
            Err(e) => eprintln!("[{}] no controllers: {e} (--no-gamepad stops this message)", G::TAG),
        }
    }
}

fn execute<G: Game>(run: &Run<G::Options>) -> Result<i32, String> {
    let o = &run.common;
    if !o.headless {
        let mut engine = new_engine::<G>(run, false)?;
        attach_devices::<G>(&mut engine, o);
        if o.frames > 0 {
            engine.run_frames(o.frames as u64);
        } else {
            engine.run();
        }
        let _ = engine.audio.finish(); // a sound card that ran dry says so once, here
        if o.frame_report {
            say!("[{}] frame times: {}", G::TAG, engine.frame_stats().summary());
        }
        let report = Report {
            code: 0,
            frames: (o.frames > 0).then_some(o.frames),
            result: None,
            deterministic: None,
            golden_match: None,
            problems: &[],
        };
        write_report::<G>(run, &report)?;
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
    let mut problems: Vec<String> = Vec::new();
    let unreached = r.shots_reached.iter().filter(|&&b| !b).count();
    if unreached > 0 {
        let m = format!("{unreached} --shot frame(s) were beyond --frames {frames} and never fired");
        eprintln!("[{tag}] warning: {m}");
        problems.push(m);
    }
    if r.dump_written == Some(false) {
        let m = format!("--dump-at {} is beyond --frames {frames}; no state was dumped", dump_frame(o, frames));
        eprintln!("[{tag}] warning: {m}");
        problems.push(m);
    }

    // Every check runs so the report lists every problem; the exit code is the first failure in this order.
    let mut code = 0;
    let mut deterministic = None;
    let mut golden_match = None;
    if o.verify_determinism {
        let again = run_headless::<G>(run, frames, false)?;
        if again.hash != r.hash || again.state_hash != r.state_hash || again.audio != r.audio {
            let m = format!(
                "NOT DETERMINISTIC: frame hash {:016x} vs {:016x}, state hash {:016x} vs {:016x}, audio hash {:016x} vs \
                 {:016x} on an identical rerun",
                r.hash, again.hash, r.state_hash, again.state_hash, r.audio.hash, again.audio.hash
            );
            eprintln!("[{tag}] {m}");
            problems.push(m);
            deterministic = Some(false);
            code = 3;
        } else {
            say!("[{tag}] deterministic: two identical runs produced the same final frame, state and sound");
            deterministic = Some(true);
        }
    }
    if let Some(text) = &o.expect_state_hash {
        match parse_hex(text) {
            Err(e) => {
                let m = format!("--expect-state-hash: {e}");
                eprintln!("[{tag}] {m}");
                problems.push(m);
                if code == 0 {
                    code = 64;
                }
            }
            Ok(want) if want != r.state_hash => {
                let m = format!("STATE HASH MISMATCH: expected {want:016x}, got {:016x}", r.state_hash);
                eprintln!("[{tag}] {m}");
                problems.push(m);
                golden_match = Some(false);
                if code == 0 {
                    code = 4;
                }
            }
            Ok(_) => {
                say!("[{tag}] state hash matches the golden value");
                golden_match = Some(true);
            }
        }
    }
    if r.check != 0 {
        let m = format!("FAILED (check returned {})", r.check);
        eprintln!("[{tag}] {m}");
        problems.push(m);
        if code == 0 {
            code = 2;
        }
    }
    let report =
        Report { code, frames: Some(frames), result: Some(&r), deterministic, golden_match, problems: &problems };
    write_report::<G>(run, &report)?;
    Ok(code)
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

    /// Plays a one-second tone at frame 5 of the run, from `on_update` like a real game would.
    struct Chime {
        frame: u32,
    }
    impl Scene for Chime {
        fn on_enter(&mut self, e: &mut Engine) {
            let tone: Vec<i16> = (0..48_000).map(|i| if (i / 50) % 2 == 0 { 9000 } else { -9000 }).collect();
            e.audio.add("tone", crate::audio::Sound::from_pcm16(48_000, 1, tone).unwrap());
        }
        fn on_update(&mut self, e: &mut Engine, _: f32) {
            if self.frame == 5 {
                e.audio.play_named("tone", crate::audio::PlayParams::default().pan(-1.0));
            }
            self.frame += 1;
        }
    }

    struct ChimeGame;
    impl Game for ChimeGame {
        type Options = ();
        const BINARY: &'static str = "chime";
        const TITLE: &'static str = "Chime";
        const TAG: &'static str = "chime";
        const DEFAULT_FRAMES: i32 = 30;
        fn make_scene(_: &CommonOptions, _: &()) -> Result<Box<dyn Scene>, String> {
            Ok(Box::new(Chime { frame: 0 }))
        }
    }

    #[test]
    fn what_a_game_plays_is_dumped_hashed_reported_and_checked_for_determinism() {
        let dir = std::env::temp_dir().join(format!("prism-audio-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (wav, a, b) = (dir.join("play.wav"), dir.join("a.json"), dir.join("b.json"));
        let p = |path: &std::path::Path| path.to_string_lossy().into_owned();
        let run = |extra: &[&str], report: &std::path::Path| {
            let mut a = args(&["--headless", "--size", "64x64", "--frames", "30", "--verify-determinism"]);
            a.extend(extra.iter().map(|s| (*s).to_owned()));
            a.extend(args(&["--report", &p(report)]));
            run_game_with_args::<ChimeGame>(&a)
        };
        assert_eq!(run(&["--audio-dump", &p(&wav)], &a), 0);
        assert_eq!(run(&[], &b), 0);

        let sound = crate::audio::Sound::decode_wav("play.wav", &std::fs::read(&wav).unwrap()).unwrap();
        assert_eq!((sound.rate(), sound.channels(), sound.frames()), (48_000, 2, 30 * 800), "30 frames at 60 Hz");
        let (left, right): (Vec<i16>, Vec<i16>) = sound.samples().chunks(2).map(|f| (f[0], f[1])).unzip();
        assert!(left[..5 * 800].iter().all(|&x| x == 0), "silence until the tone starts at frame 5");
        assert!(left[5 * 800..].iter().any(|&x| x > 8000), "then the tone, on the left");
        assert!(right.iter().all(|&x| x == 0), "panned hard left");

        let (a, b) = (std::fs::read_to_string(&a).unwrap(), std::fs::read_to_string(&b).unwrap());
        for needle in ["\"audio\": {", "\"frames\": 24000", "\"voices_started\": 1", "\"voices_stolen\": 0"] {
            assert!(a.contains(needle), "report lacks {needle}:\n{a}");
        }
        let hash_of = |json: &str| {
            json.split("\"audio\"").nth(1).and_then(|t| t.split("\"hash\": ").nth(1)).map(|t| t[..18].to_owned())
        };
        assert_eq!(hash_of(&a), hash_of(&b), "dumping the sound to a file does not change it");
        assert!(a.contains("play.wav") && b.contains("\"dump\": null"), "{a}\n{b}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unwritable_audio_dump_is_a_fatal_error_not_silence() {
        let code = run_game_with_args::<ChimeGame>(&args(&[
            "--headless",
            "--size",
            "64x64",
            "--frames",
            "3",
            "--audio-dump",
            "/this/folder/does/not/exist/out.wav",
        ]));
        assert_eq!(code, 1);
    }
}
