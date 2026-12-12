//! The flags that make a run machine-readable (`--report`, `--input`, `--dump-state`) and the error messages that
//! tell a person or an AI agent how to fix a command: tested end to end against the real game binaries.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use prism::json::validate;

fn demo(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_prism_demo")).args(args).output().expect("cannot start prism_demo")
}

fn arena(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_prism_arena")).args(args).output().expect("cannot start prism_arena")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("prism_agent_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// The 16 hex digits after `state hash ` in the result line.
fn state_hash(out: &Output) -> String {
    let stdout = text(&out.stdout);
    let at = stdout.find("state hash ").unwrap_or_else(|| panic!("no result line:\n{stdout}")) + "state hash ".len();
    stdout[at..at + 16].to_owned()
}

fn frame_hash(out: &Output) -> String {
    let stdout = text(&out.stdout);
    let at = stdout.find("frame hash ").unwrap_or_else(|| panic!("no result line:\n{stdout}")) + "frame hash ".len();
    stdout[at..at + 16].to_owned()
}

const BASE: [&str; 5] = ["--headless", "--size", "160x90", "--frames", "300"];

#[test]
fn an_input_script_of_taps_is_the_same_run_as_press() {
    let dir = scratch("input");
    let script = dir.join("run.txt");
    std::fs::write(&script, "# two nudges to the right\n130 right tap\n\n140 right tap   # again\n").unwrap();

    let mut by_press = BASE.to_vec();
    by_press.extend(["--press", "130", "right", "--press", "140", "right"]);
    let mut by_file = BASE.to_vec();
    by_file.extend(["--input", s(&script)]);
    let (a, b, none) = (demo(&by_press), demo(&by_file), demo(&BASE));
    assert!(a.status.success() && b.status.success() && none.status.success(), "{}", text(&b.stderr));
    assert_eq!(state_hash(&a), state_hash(&b), "--input taps must reproduce --press, hash for hash");
    assert_ne!(state_hash(&a), state_hash(&none), "the taps must change the run, or this test proves nothing");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn held_keys_in_a_script_move_the_player() {
    let dir = scratch("held");
    let script = dir.join("run.txt");
    std::fs::write(&script, "130 right down\n170 right up\n").unwrap();
    let mut held = BASE.to_vec();
    held.extend(["--input", s(&script)]);
    let (a, none) = (demo(&held), demo(&BASE));
    assert!(a.status.success(), "{}", text(&a.stderr));
    assert_ne!(state_hash(&a), state_hash(&none));
    assert_eq!(state_hash(&a), state_hash(&demo(&held)), "scripted runs are deterministic");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bad_script_is_a_usage_error_with_line_column_and_fix() {
    let dir = scratch("badinput");
    let script = dir.join("run.txt");
    std::fs::write(&script, "10 space tap\n20 spcae tap\n").unwrap();
    let report = dir.join("report.json");
    let out = demo(&["--headless", "--input", s(&script), "--report", s(&report)]);
    assert_eq!(out.status.code(), Some(64));
    let err = text(&out.stderr);
    assert!(err.contains("run.txt:2:4: 'spcae' is not a key name"), "{err}");
    assert!(err.contains("fix: did you mean 'space'?"), "{err}");
    let json = std::fs::read_to_string(&report).expect("a failed command still leaves a report");
    assert_eq!(validate(&json), Ok(()), "{json}");
    assert!(json.contains("\"status\": \"error\"") && json.contains("\"exit_code\": 64"), "{json}");
    assert!(json.contains("run.txt:2:4"), "{json}");

    let missing = demo(&["--headless", "--input", "/definitely/not/here.txt"]);
    assert_eq!(missing.status.code(), Some(64));
    assert!(text(&missing.stderr).contains("cannot read the input script"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_report_describes_a_passing_run_and_is_reproducible() {
    let dir = scratch("report");
    let (r1, r2) = (dir.join("a.json"), dir.join("b.json"));
    let shot = dir.join("shot.png");
    let run = |report: &Path| {
        demo(&[
            "--headless",
            "--autopilot",
            "--size",
            "160x90",
            "--frames",
            "90",
            "--seed",
            "7",
            "--verify-determinism",
            "--shot",
            "50",
            s(&shot),
            "--report",
            s(report),
        ])
    };
    let out = run(&r1);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(run(&r2).status.success());
    let (a, b) = (std::fs::read_to_string(&r1).unwrap(), std::fs::read_to_string(&r2).unwrap());
    assert_eq!(a, b, "no wall-clock data in a report unless --frame-report asks for it");
    assert_eq!(validate(&a), Ok(()), "{a}");
    for needle in [
        "\"format\": 1",
        "\"game\": \"prism_demo\"",
        "\"status\": \"pass\"",
        "\"exit_code\": 0",
        "\"mode\": \"headless\"",
        "\"frames\": 90",
        "\"seed\": 7",
        "\"autopilot\": true",
        "\"deterministic\": true",
        "\"reached\": true",
        "\"problems\": []",
    ] {
        assert!(a.contains(needle), "report lacks {needle}:\n{a}");
    }
    assert!(a.contains(&format!("\"state_hash\": \"{}\"", state_hash(&out))), "{a}");
    assert!(!a.contains("timing"), "{a}");

    let timed = dir.join("timed.json");
    let out = demo(&[
        "--headless",
        "--autopilot",
        "--size",
        "160x90",
        "--frames",
        "30",
        "--frame-report",
        "--report",
        s(&timed),
    ]);
    assert!(out.status.success());
    let t = std::fs::read_to_string(&timed).unwrap();
    assert_eq!(validate(&t), Ok(()), "{t}");
    assert!(t.contains("\"p99_ms\""), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_report_lists_every_problem_and_keeps_the_first_exit_code() {
    let dir = scratch("problems");
    let report = dir.join("r.json");
    // wrong golden hash (exit 4) AND the game's own expectation fails (exit 2) AND a shot beyond --frames
    let out = demo(&[
        "--headless",
        "--autopilot",
        "--size",
        "160x90",
        "--frames",
        "30",
        "--expect-state-hash",
        "0123456789abcdef",
        "--expect-coins",
        "24",
        "--shot",
        "500",
        s(&dir.join("late.png")),
        "--report",
        s(&report),
    ]);
    assert_eq!(out.status.code(), Some(4), "exit codes keep their order of precedence");
    let json = std::fs::read_to_string(&report).unwrap();
    assert_eq!(validate(&json), Ok(()), "{json}");
    assert!(json.contains("\"status\": \"fail\"") && json.contains("\"exit_code\": 4"), "{json}");
    assert!(json.contains("\"state_hash_matches\": false"), "{json}");
    assert!(
        json.contains("STATE HASH MISMATCH") && json.contains("FAILED (check returned") && json.contains("never fired"),
        "{json}"
    );
    assert!(json.contains("\"reached\": false"), "{json}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bad_command_line_still_leaves_a_report_when_one_was_asked_for() {
    let dir = scratch("cli");
    let report = dir.join("r.json");
    let out = demo(&["--report", s(&report), "--frmes", "5"]);
    assert_eq!(out.status.code(), Some(64));
    let err = text(&out.stderr);
    assert!(err.contains("unknown option '--frmes' (did you mean '--frames'?)"), "{err}");
    let json = std::fs::read_to_string(&report).unwrap();
    assert_eq!(validate(&json), Ok(()), "{json}");
    assert!(json.contains("\"status\": \"error\"") && json.contains("did you mean"), "{json}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dump_state_writes_a_readable_snapshot_that_matches_the_trace() {
    let dir = scratch("dump");
    let (trace, dump) = (dir.join("trace.txt"), dir.join("dump.json"));
    fn args<'a>(extra: &[&'a str]) -> Vec<&'a str> {
        let mut a: Vec<&str> = vec!["--headless", "--autopilot", "--size", "160x90", "--frames", "60"];
        a.extend_from_slice(extra);
        a
    }
    let plain = demo(&args(&[]));
    let with = args(&["--state-trace", s(&trace), "--dump-state", s(&dump), "--dump-at", "30"]);
    let dumped = demo(&with);
    assert!(dumped.status.success(), "{}", text(&dumped.stderr));
    assert_eq!(state_hash(&plain), state_hash(&dumped), "dumping must not change the simulation");

    let json = std::fs::read_to_string(&dump).unwrap();
    assert_eq!(validate(&json), Ok(()), "{json}");
    let want = std::fs::read_to_string(&trace)
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("30 "))
        .expect("trace has frame 30")
        .to_owned();
    assert!(
        json.contains(&format!("\"state_hash\": \"{want}\"")),
        "dump at 30 must carry the trace's hash {want}:\n{}",
        &json[..400.min(json.len())]
    );
    assert!(json.contains("\"frames_completed\": 31"), "{}", &json[..300.min(json.len())]);
    assert!(json.contains("\"entities\": ["), "{json}");
    assert!(json.contains("\"Transform\"") && json.contains("\"Collider\"") && json.contains("\"position\""), "{json}");

    // without --dump-at the dump follows the last frame, and the same run dumps the same bytes
    let last = dir.join("last.json");
    let again = dir.join("again.json");
    assert!(demo(&args(&["--dump-state", s(&last)])).status.success());
    assert!(demo(&args(&["--dump-state", s(&again)])).status.success());
    let last_json = std::fs::read_to_string(&last).unwrap();
    assert_eq!(last_json, std::fs::read_to_string(&again).unwrap());
    assert!(
        last_json.contains(&format!("\"state_hash\": \"{}\"", state_hash(&plain))),
        "{}",
        &last_json[..300.min(last_json.len())]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_arena_dump_includes_the_games_own_facts() {
    let dir = scratch("arena_dump");
    let dump = dir.join("d.json");
    let out = arena(&[
        "--headless",
        "--autopilot",
        "--size",
        "160x90",
        "--frames",
        "120",
        "--no-title",
        "--dump-state",
        s(&dump),
    ]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let json = std::fs::read_to_string(&dump).unwrap();
    assert_eq!(validate(&json), Ok(()), "{json}");
    assert!(
        json.contains("\"scene\": {") && json.contains("\"wave\""),
        "the arena reports its wave state:\n{}",
        &json[json.len().saturating_sub(600)..]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dump_options_are_checked() {
    let out = demo(&["--headless", "--frames", "5", "--dump-at", "3"]);
    assert_eq!(out.status.code(), Some(64));
    let err = text(&out.stderr);
    assert!(err.contains("--dump-at: has no effect without --dump-state") && err.contains("fix:"), "{err}");

    let dir = scratch("dump_beyond");
    let (dump, report) = (dir.join("d.json"), dir.join("r.json"));
    let out = demo(&[
        "--headless",
        "--size",
        "160x90",
        "--frames",
        "5",
        "--dump-state",
        s(&dump),
        "--dump-at",
        "50",
        "--report",
        s(&report),
    ]);
    assert!(out.status.success(), "a dump frame beyond the run is a warning, as for --shot");
    assert!(!dump.exists());
    assert!(text(&out.stderr).contains("--dump-at 50 is beyond --frames 5"));
    let json = std::fs::read_to_string(&report).unwrap();
    assert!(json.contains("\"written\": false") && json.contains("is beyond --frames"), "{json}");

    let out = demo(&["--headless", "--frames", "5", "--dump-state", "/definitely/not/a/dir/d.json"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("cannot write the --dump-state file"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_report_that_cannot_be_written_is_a_fatal_error() {
    let out = demo(&["--headless", "--frames", "5", "--size", "160x90", "--report", "/definitely/not/a/dir/r.json"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("cannot write the --report file"));
}

#[test]
fn key_name_typos_get_suggestions_on_the_command_line_too() {
    let out = demo(&["--headless", "--press", "5", "spce"]);
    assert_eq!(out.status.code(), Some(64));
    let err = text(&out.stderr);
    assert!(err.contains("did you mean 'space'?"), "{err}");
}

// ───────────────────────────── located map errors ─────────────────────────────

fn map_error(tag: &str, rows: &[&str]) -> String {
    let dir = scratch(tag);
    let path = dir.join("arena.txt");
    std::fs::write(&path, rows.join("\n")).unwrap();
    let out = arena(&["--headless", "--map", s(&path)]);
    assert_eq!(out.status.code(), Some(64), "{}", text(&out.stderr));
    let _ = std::fs::remove_dir_all(&dir);
    text(&out.stderr).replace(s(&path), "arena.txt")
}

const WALL: &str = "############";

fn room<'a>(mid: &[&'a str]) -> Vec<&'a str> {
    let mut rows = vec![WALL];
    rows.extend_from_slice(mid);
    rows.push(WALL);
    rows
}

#[test]
fn map_errors_say_where_and_how_to_fix() {
    let mid_ok = [
        "#P.....S...#",
        "#..........#",
        "#.........S#",
        "#..........#",
        "#..........#",
        "#..........#",
        "#..........#",
        "#..........#",
        "#..........#",
        "#..........#",
    ];

    // unknown tile: row 3, column 5
    let mut rows = room(&mid_ok);
    rows[3] = "#...x.....S#";
    let e = map_error("tile", &rows);
    assert!(e.contains("arena.txt:4:5: row 4, column 5: unknown tile 'x'"), "{e}");
    assert!(e.contains("fix: use # for wall"), "{e}");

    // open border
    let mut rows = room(&mid_ok);
    rows[5] = "...........#";
    let e = map_error("border", &rows);
    assert!(e.contains("arena.txt:6:1: row 6, column 1: the border must be solid wall"), "{e}");
    assert!(e.contains("fix: change this tile to #"), "{e}");

    // long row
    let mut rows = room(&mid_ok);
    rows[2] = "#.........S#.";
    let e = map_error("long", &rows);
    assert!(e.contains("arena.txt:3:14: row 3 is 13 columns wide, expected 12"), "{e}");
    assert!(e.contains("fix: remove 1 tile(s) from the end of row 3"), "{e}");

    // a second player start is pointed at, and the first is named
    let mut rows = room(&mid_ok);
    rows[4] = "#....P.....#";
    let e = map_error("players", &rows);
    assert!(e.contains("arena.txt:5:6: the map needs exactly one 'P'"), "{e}");
    assert!(e.contains("the first is at row 2, column 2"), "{e}");

    // no player at all: whole-file error
    let mut rows = room(&mid_ok);
    rows[1] = "#......S...#";
    let e = map_error("noplayer", &rows);
    assert!(e.contains("arena.txt: the map needs exactly one 'P' (player start), found 0"), "{e}");
    assert!(e.contains("fix: put a 'P'"), "{e}");

    // a spawn walled off from the player
    let mut rows = room(&mid_ok);
    rows[6] = "#####......#";
    rows[7] = "#...#......#";
    rows[8] = "#.S.#......#";
    rows[9] = "#####......#";
    let e = map_error("walled", &rows);
    assert!(e.contains("arena.txt:9:3: the spawn at row 9, column 3 cannot be reached"), "{e}");
    assert!(e.contains("fix: open a path"), "{e}");

    // too few rows
    let e = map_error("few", &[WALL, "#P.......S.#", "#........S.#", WALL]);
    assert!(e.contains("arena.txt: map must have 12..200 rows (has 4)"), "{e}");
    assert!(e.contains("fix: add 8 more row(s)"), "{e}");
}

#[test]
fn an_empty_or_missing_map_file_names_the_file() {
    let dir = scratch("emptymap");
    let path = dir.join("empty.txt");
    std::fs::write(&path, "\n\n").unwrap();
    let out = arena(&["--headless", "--map", s(&path)]);
    assert_eq!(out.status.code(), Some(64));
    let err = text(&out.stderr);
    assert!(err.contains("empty.txt: map file is empty") && err.contains("fix: write the arena as rows"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hello_has_the_same_command_line_as_the_games() {
    let dir = scratch("hello");
    let (shot, report, dump) = (dir.join("hello.png"), dir.join("r.json"), dir.join("d.json"));
    let out = Command::new(env!("CARGO_BIN_EXE_prism_hello"))
        .args(["--headless", "--frames", "60", "--shot", "59", s(&shot), "--report", s(&report)])
        .args(["--dump-state", s(&dump), "--verify-determinism"])
        .output()
        .expect("cannot start prism_hello");
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("[hello] 60 frames"), "{}", text(&out.stdout));
    assert!(prism::image::Image::load_png(&shot).is_ok());
    let json = std::fs::read_to_string(&report).unwrap();
    assert_eq!(validate(&json), Ok(()), "{json}");
    assert!(json.contains("\"game\": \"prism_hello\"") && json.contains("\"deterministic\": true"), "{json}");
    let world = std::fs::read_to_string(&dump).unwrap();
    assert_eq!(validate(&world), Ok(()), "{world}");
    assert!(world.contains("\"CameraTarget\""), "the hello dump lost its CameraTarget component:\n{world}");
    assert!(
        world.contains("\"entity_count\": 2"),
        "hello is expected to hold 2 entities (ground and player). If you added or removed one on purpose, update this \
         number; the dump follows:\n{world}"
    );

    let bad = Command::new(env!("CARGO_BIN_EXE_prism_hello")).arg("--frmes").output().unwrap();
    assert_eq!(bad.status.code(), Some(64));
    assert!(text(&bad.stderr).contains("did you mean '--frames'?"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Copies a data folder with everything in it (pictures in `art/`, sounds in `sfx/`, ...).
fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_dir(&path, &target);
        } else {
            std::fs::copy(&path, &target).unwrap();
        }
    }
}

fn platformer_data() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("data/platformer")
}

#[test]
fn the_platformer_runs_the_same_from_its_data_folder_as_from_the_program() {
    let dir = platformer_data();
    let inside = demo(&["--headless", "--autopilot", "--size", "320x180", "--frames", "300", "--seed", "7"]);
    let loose =
        demo(&["--headless", "--autopilot", "--size", "320x180", "--frames", "300", "--seed", "7", "--data", s(&dir)]);
    assert!(inside.status.success() && loose.status.success(), "{}", text(&loose.stderr));
    assert_eq!(state_hash(&inside), state_hash(&loose));
}

#[test]
fn a_mistake_in_a_platformer_data_file_is_reported_with_its_place_and_stops_the_run() {
    let copy = scratch("platformer_data");
    copy_dir(&platformer_data(), &copy);
    let prefab = copy.join("platformer.prefab");
    let broken = std::fs::read_to_string(&prefab).unwrap().replacen("color=", "colour=", 1);
    std::fs::write(&prefab, broken).unwrap();

    let out = demo(&["--headless", "--size", "160x90", "--frames", "5", "--data", s(&copy)]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    let err = text(&out.stderr);
    assert!(err.contains("platformer.prefab:") && err.contains("unknown setting 'colour'"), "{err}");
    assert!(err.contains("fix:"), "{err}");
}

fn arena_data() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("data/arena")
}

/// A copy of the arena's data folder to break.
fn copy_arena_data(name: &str) -> PathBuf {
    let copy = scratch(name);
    copy_dir(&arena_data(), &copy);
    copy
}

/// A gamepad plays both games through `--input`, with the same recorded-script path the keyboard uses.
#[test]
fn a_scripted_gamepad_plays_the_platformer_and_the_arena() {
    let dir = scratch("gamepad_runs");
    let run = |game: &str, script: Option<&str>, frames: &str| {
        let mut a = vec!["--headless", "--size", "320x180", "--frames", frames, "--seed", "5"];
        let (input, world) = (dir.join(format!("{game}.txt")), dir.join(format!("{game}-{}.json", script.is_some())));
        if let Some(text) = script {
            std::fs::write(&input, text).unwrap();
            a.extend(["--input", s(&input)]);
        }
        a.extend(["--dump-state", s(&world)]);
        let out = if game == "demo" { demo(&a) } else { arena(&a) };
        assert!(out.status.success(), "{game}: {}", text(&out.stderr));
        std::fs::read_to_string(&world).unwrap()
    };

    // platformer: push the left stick right, press the south button to jump
    let walk = "10 pad leftx 1\n60 pad south tap\n";
    assert!(run("demo", None, "120").contains("\"coins_got\": 0"), "standing still collects nothing");
    let walked = run("demo", Some(walk), "120");
    assert!(!walked.contains("\"coins_got\": 0"), "the stick walks the player into coins:\n{walked}");
    assert_eq!(walked, run("demo", Some(walk), "120"), "and a pad run is as reproducible as any other");

    // arena: the right stick aims (the mouse never moves), a trigger fires
    let compact = |json: String| json.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let play = "5 pad south tap\n40 pad leftx 1\n60 pad rt 1\n";
    let aimed = compact(run("arena", Some(&format!("{play}40 pad rightx -1\n")), "200"));
    assert!(aimed.contains("\"aim\":[-1,0]"), "the aim follows the right stick, not the idle mouse:\n{aimed}");
    let mouse_aimed = compact(run("arena", Some(play), "200"));
    assert!(mouse_aimed.contains("\"wave\""), "the south button starts the game: {mouse_aimed}");
    assert!(!mouse_aimed.contains("\"aim\":[-1,0]"), "without the right stick the mouse still aims");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The numbers of the first `"key": [x, y]` after `anchor` in a whitespace-free dump.
fn pair_after(json: &str, anchor: &str, key: &str) -> (f32, f32) {
    let from = json.find(anchor).unwrap_or_else(|| panic!("no {anchor} in:\n{json}"));
    let tail = &json[from..];
    let at = tail.find(key).unwrap_or_else(|| panic!("no {key} after {anchor}")) + key.len();
    let inner = tail[at..].split(']').next().unwrap();
    let (x, y) = inner.split_once(',').unwrap();
    (x.parse().unwrap(), y.parse().unwrap())
}

/// Fingers play the arena through the same input a pad or the keys use: a thumb on the left half steers, one on the
/// right half aims and fires, the buttons dash and pause, and a tap starts the game like a click.
#[test]
fn a_scripted_touch_plays_the_arena() {
    let dir = scratch("touch_runs");
    let run = |name: &str, script: &str| -> (String, u64) {
        let (input, world, report) = (
            dir.join(format!("{name}.txt")),
            dir.join(format!("{name}.json")),
            dir.join(format!("{name}-report.json")),
        );
        std::fs::write(&input, script).unwrap();
        let out = arena(&[
            "--headless",
            "--size",
            "320x180",
            "--frames",
            "240",
            "--seed",
            "5",
            "--input",
            s(&input),
            "--dump-state",
            s(&world),
            "--report",
            s(&report),
        ]);
        assert!(out.status.success(), "{name}: {}", text(&out.stderr));
        let json: String = std::fs::read_to_string(&world).unwrap().chars().filter(|c| !c.is_whitespace()).collect();
        let report = std::fs::read_to_string(&report).unwrap();
        let tail = report.split("\"voices_started\": ").nth(1).expect("voices in the report");
        let voices = tail.split(|c: char| !c.is_ascii_digit()).next().unwrap().parse().unwrap();
        (json, voices)
    };
    let start = "5 touch 1 tap 160 90\n"; // a tap on the title screen is a click: the game starts
    let (idle, idle_voices) = run("idle", start);
    assert!(idle.contains("\"wave\":"), "the tap starts the game:\n{idle}");
    assert!(idle.contains("\"paused\":false"), "{idle}");

    // the left thumb steers: it drags right, the player goes right
    let steer = format!("{start}40 touch 2 down 40 120\n44 touch 2 move 120 120\n");
    let (steered, _) = run("steered", &steer);
    let (idle_at, steered_at) = (
        pair_after(&idle, "\"name\":\"Player\"", "\"position\":["),
        pair_after(&steered, "\"name\":\"Player\"", "\"position\":["),
    );
    assert!(steered_at.0 > idle_at.0 + 50.0, "steered {steered_at:?} vs idle {idle_at:?}");
    assert_eq!(steered, run("steered-again", &steer).0, "a touch run is as reproducible as any other");

    // the right thumb aims where it is and fires while it is down
    let (aimed, aimed_voices) = run("aimed", &format!("{start}60 touch 3 down 230 30\n"));
    let (ax, ay) = pair_after(&aimed, "\"name\":\"arenaplay\"", "\"aim\":[");
    assert!(ax > 0.3 && ay < -0.3, "toward the finger, up and right of the player: ({ax}, {ay})");
    assert!(aimed_voices > idle_voices, "holding the aim finger fires: {aimed_voices} voices vs {idle_voices}");
    // lifting it keeps the aim: the stale emulated mouse does not take over
    let (lifted, _) = run("lifted", &format!("{start}60 touch 3 down 230 30\n100 touch 3 up\n"));
    let (lx, ly) = pair_after(&lifted, "\"name\":\"arenaplay\"", "\"aim\":[");
    assert!(lx > 0.3 && ly < -0.3, "({lx}, {ly})");

    // the buttons: DASH (bottom right) makes the dash sound, PAUSE (right edge) freezes and unfreezes the game
    let (_, dash_voices) = run("dash", &format!("{start}60 touch 4 tap 276 136\n"));
    assert!(dash_voices > idle_voices, "the dash button dashes: {dash_voices} vs {idle_voices}");
    let (paused, _) = run("paused", &format!("{start}60 touch 5 tap 297 50\n"));
    assert!(paused.contains("\"paused\":true"), "{paused}");
    let (resumed, _) = run("resumed", &format!("{start}60 touch 5 tap 297 50\n100 touch 5 tap 297 50\n"));
    assert!(resumed.contains("\"paused\":false"), "{resumed}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The audio hash a run's `--report` carries.
fn audio_hash(report: &Path) -> String {
    let json = std::fs::read_to_string(report).expect("a report");
    let tail = json.split("\"audio\": {").nth(1).unwrap_or_else(|| panic!("no audio block:\n{json}"));
    let at = tail.find("\"hash\": \"").unwrap_or_else(|| panic!("no audio hash:\n{json}")) + "\"hash\": \"".len();
    tail[at..at + 16].to_owned()
}

/// The sounds are data like the pictures: the same bytes make the same mix whether they come from inside the program,
/// from a folder, or from a `.pak`, and a game that plays sounds has a nonzero, reproducible audio hash.
#[test]
fn the_sound_is_the_same_from_the_program_a_folder_and_a_pak() {
    let dir = scratch("sound_modes");
    for (game, data, args) in [
        ("demo", platformer_data(), vec!["--autopilot", "--frames", "400", "--seed", "7"]),
        ("arena", arena_data(), vec!["--autopilot", "--frames", "900", "--seed", "3"]),
    ] {
        let pak = dir.join(format!("{game}.pak"));
        std::fs::write(&pak, prism::pak::pack_dir(&data).unwrap()).unwrap();
        let run = |extra: &[&str], report: &Path| {
            let mut a = vec!["--headless", "--size", "320x180", "--report", s(report)];
            a.extend(&args);
            a.extend(extra);
            let out = if game == "demo" { demo(&a) } else { arena(&a) };
            assert!(out.status.success(), "{game}: {}", text(&out.stderr));
            let json = std::fs::read_to_string(report).unwrap();
            assert!(
                !json.contains("\"voices_started\": 0,") && !json.contains("\"peak\": 0.0,"),
                "{game} is silent:\n{json}"
            );
            audio_hash(report)
        };
        let inside = run(&[], &dir.join(format!("{game}-inside.json")));
        let loose = run(&["--data", s(&data)], &dir.join(format!("{game}-loose.json")));
        let packed = run(&["--data", s(&pak)], &dir.join(format!("{game}-pak.json")));
        assert_eq!(inside, loose, "{game}: a folder plays the same");
        assert_eq!(inside, packed, "{game}: a pak plays the same");
        let again = run(&[], &dir.join(format!("{game}-again.json")));
        assert_eq!(inside, again, "{game}: and the same every time");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_arena_runs_the_same_from_its_data_folder_as_from_the_program() {
    let args = ["--headless", "--autopilot", "--size", "320x180", "--frames", "900", "--seed", "3"];
    let inside = arena(&args);
    let dir = arena_data();
    let loose = arena(&[&args[..], &["--data", s(&dir)][..]].concat());
    assert!(inside.status.success() && loose.status.success(), "{}", text(&loose.stderr));
    assert_eq!(state_hash(&inside), state_hash(&loose));
    assert_eq!(frame_hash(&inside), frame_hash(&loose));
}

#[test]
fn a_mistake_in_an_arena_data_file_is_reported_with_its_place_and_stops_the_run() {
    let copy = copy_arena_data("arena_data");
    let clips = copy.join("arena.clips");
    let broken = std::fs::read_to_string(&clips).unwrap().replacen("fps=5", "fpz=5", 1);
    std::fs::write(&clips, broken).unwrap();
    let out = arena(&["--headless", "--size", "160x90", "--frames", "5", "--data", s(&copy)]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stdout));
    let err = text(&out.stderr);
    assert!(err.contains("arena.clips:") && err.contains("fpz") && err.contains("fix:"), "{err}");
}

#[test]
fn a_mistake_in_the_arena_numbers_stops_the_game_before_it_starts() {
    let copy = copy_arena_data("arena_balance");
    let file = copy.join("arena.balance");
    let broken = std::fs::read_to_string(&file).unwrap().replacen("hp=14", "hp=0", 1);
    std::fs::write(&file, broken).unwrap();
    let out = arena(&["--headless", "--size", "160x90", "--frames", "5", "--data", s(&copy)]);
    assert!(!out.status.success(), "{}", text(&out.stdout));
    let err = text(&out.stderr);
    assert!(err.contains("arena.balance:") && err.contains("enemy brute: hp must be more than 0"), "{err}");
    assert!(err.contains("fix:"), "{err}");
}
