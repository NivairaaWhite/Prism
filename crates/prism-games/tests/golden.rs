//! End-to-end golden runs: a bot plays each game headlessly through the real physics, renderer and
//! harness, and the final *simulation state hash* must equal the value recorded in
//! `tests/golden/runs.txt` - the same on every compiler, OS and CPU, and the same value the original
//! C++ Prism produced. Also covers the command-line contract (exit codes, screenshots, traces).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn binary(name: &str) -> &'static str {
    match name {
        "prism_demo" => env!("CARGO_BIN_EXE_prism_demo"),
        "prism_arena" => env!("CARGO_BIN_EXE_prism_arena"),
        "prism_hello" => env!("CARGO_BIN_EXE_prism_hello"),
        other => panic!("unknown binary {other}"),
    }
}

fn run(bin: &str, args: &[&str]) -> Output {
    Command::new(binary(bin)).args(args).output().unwrap_or_else(|e| panic!("cannot start {bin}: {e}"))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn scratch_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("prism_golden_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

/// Runs the named line of `runs.txt` and requires success (the binary checks its own hash through
/// `--expect-state-hash`, so a mismatch exits with status 4).
fn golden(name: &str) {
    let table = include_str!("golden/runs.txt");
    let line = table
        .lines()
        .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
        .find(|l| l.split('|').next().is_some_and(|n| n.trim() == name))
        .unwrap_or_else(|| panic!("no golden run named {name}"));
    let f: Vec<&str> = line.split('|').map(str::trim).collect();
    assert_eq!(f.len(), 4, "malformed golden line: {line}");
    let args: Vec<String> = f[2].split_whitespace().map(|a| a.replace("@ROOT@", ROOT)).collect();
    let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
    args.extend(["--expect-state-hash", f[3]]);

    let out = run(f[1], &args);
    assert!(
        out.status.success(),
        "golden run {name} failed ({:?})\nstdout: {}\nstderr: {}",
        out.status.code(),
        text(&out.stdout),
        text(&out.stderr)
    );
    assert!(text(&out.stdout).contains(&format!("state hash {}", f[3])), "{name}: result line lacks the golden hash");
}

#[test]
fn golden_demo_autopilot() {
    golden("demo_autopilot");
}

#[test]
fn golden_demo_short_seed7() {
    golden("demo_short_seed7");
}

#[test]
fn golden_arena_autopilot() {
    golden("arena_autopilot");
}

#[test]
fn golden_arena_custom_map() {
    golden("arena_custom_map");
}

#[test]
fn golden_arena_seed42() {
    golden("arena_seed42");
}

#[test]
fn golden_hello() {
    golden("hello_120");
}

#[test]
fn every_line_of_the_table_has_a_test() {
    let table = include_str!("golden/runs.txt");
    let names: Vec<&str> = table
        .lines()
        .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| l.split('|').next())
        .map(str::trim)
        .collect();
    assert_eq!(
        names,
        ["demo_autopilot", "demo_short_seed7", "arena_autopilot", "arena_custom_map", "arena_seed42", "hello_120"]
    );
}

// ───────────────────────────── command-line contract ─────────────────────────────

#[test]
fn a_malformed_map_is_refused_with_the_usage_status() {
    let bad = Path::new(ROOT).join("tests/data/bad_map.txt");
    let out = run("prism_arena", &["--headless", "--map", bad.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(64), "{}", text(&out.stderr));
    let err = text(&out.stderr);
    assert!(err.contains("row 3 is 11 columns wide, expected 12"), "the message names the offending row: {err}");
}

#[test]
fn a_missing_map_file_is_a_usage_error() {
    let out = run("prism_arena", &["--headless", "--map", "/definitely/not/here.txt"]);
    assert_eq!(out.status.code(), Some(64));
    assert!(text(&out.stderr).contains("cannot open map file"));
}

#[test]
fn unknown_options_and_out_of_range_values_are_usage_errors() {
    for args in [&["--bogus"][..], &["--headless", "--frames", "-4"], &["--difficulty", "5"], &["--expect-coins", "x"]]
    {
        let bin = if args.contains(&"--difficulty") { "prism_arena" } else { "prism_demo" };
        let out = run(bin, args);
        assert_eq!(out.status.code(), Some(64), "{bin} {args:?}: {}", text(&out.stderr));
        assert!(text(&out.stderr).contains("[options]"), "usage is printed: {}", text(&out.stderr));
    }
}

#[test]
fn help_goes_to_stdout_and_succeeds() {
    for bin in ["prism_demo", "prism_arena"] {
        let out = run(bin, &["--help"]);
        assert!(out.status.success());
        let help = text(&out.stdout);
        assert!(help.starts_with(&format!("{bin} [options]")), "{help}");
        assert!(help.contains("--verify-determinism") && help.contains("--state-trace"));
    }
    assert!(text(&run("prism_arena", &["--help"]).stdout).contains("--difficulty PCT"));
    assert!(text(&run("prism_demo", &["--help"]).stdout).contains("--expect-coins N"));
}

#[test]
fn a_wrong_golden_hash_exits_with_status_4() {
    let out = run(
        "prism_demo",
        &["--headless", "--autopilot", "--size", "160x90", "--frames", "30", "--expect-state-hash", "0123456789abcdef"],
    );
    assert_eq!(out.status.code(), Some(4));
    assert!(text(&out.stderr).contains("STATE HASH MISMATCH"));
}

#[test]
fn a_malformed_golden_hash_is_a_usage_error() {
    let out = run("prism_demo", &["--headless", "--frames", "5", "--size", "160x90", "--expect-state-hash", "zzz"]);
    assert_eq!(out.status.code(), Some(64));
}

#[test]
fn unmet_expectations_exit_with_status_2() {
    let out =
        run("prism_demo", &["--headless", "--autopilot", "--size", "160x90", "--frames", "30", "--expect-coins", "24"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("[demo] expected at least 24 coins, got 2"));

    let out =
        run("prism_arena", &["--headless", "--autopilot", "--size", "160x90", "--frames", "30", "--expect-wave", "9"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("[arena] expected to reach wave 9, reached 0"));

    let out = run(
        "prism_arena",
        &["--headless", "--autopilot", "--size", "160x90", "--frames", "30", "--expect-score", "100"],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("[arena] expected a best score of at least 100, got 0"));
}

#[test]
fn the_result_line_reports_the_game_summary() {
    let out = run("prism_arena", &["--headless", "--autopilot", "--size", "160x90", "--frames", "40", "--no-title"]);
    assert!(out.status.success());
    let line = text(&out.stdout);
    assert!(line.contains("[arena] 40 frames, wave 0, best score 0, runs 1, kills 0, frame hash "), "{line}");
    let out = run("prism_demo", &["--headless", "--autopilot", "--size", "160x90", "--frames", "10"]);
    assert!(text(&out.stdout).contains("[demo] 10 frames, coins 0/24, frame hash "));
}

#[test]
fn screenshots_are_valid_pngs_of_the_requested_size() {
    let dir = scratch_dir("shot");
    let shot = dir.join("arena.png");
    let out = run(
        "prism_arena",
        &["--headless", "--autopilot", "--size", "320x180", "--frames", "200", "--shot", "150", shot.to_str().unwrap()],
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let img = prism::image::Image::load_png(&shot).expect("a decodable PNG");
    assert_eq!((img.width, img.height), (320, 180));
    assert!(img.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255), "the framebuffer is opaque");
    let distinct: std::collections::HashSet<u32> =
        (0..img.width * img.height).map(|i| img.get_pixel(i % img.width, i / img.width)).collect();
    assert!(distinct.len() > 40, "the picture has content ({} colours)", distinct.len());

    // A shot frame beyond the run is reported, not silently dropped.
    let out = run(
        "prism_demo",
        &["--headless", "--size", "160x90", "--frames", "5", "--shot", "50", dir.join("late.png").to_str().unwrap()],
    );
    assert!(out.status.success());
    assert!(text(&out.stderr).contains("never fired"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_state_trace_has_one_hash_per_frame_and_ends_on_the_final_hash() {
    let dir = scratch_dir("trace");
    let trace = dir.join("trace.txt");
    let out = run(
        "prism_demo",
        &["--headless", "--autopilot", "--size", "160x90", "--frames", "60", "--state-trace", trace.to_str().unwrap()],
    );
    assert!(out.status.success());
    let lines: Vec<String> = std::fs::read_to_string(&trace).unwrap().lines().map(str::to_owned).collect();
    assert_eq!(lines.len(), 60);
    for (i, l) in lines.iter().enumerate() {
        let (n, h) = l.split_once(' ').expect("`frame hash` per line");
        assert_eq!(n.parse::<usize>().unwrap(), i);
        assert_eq!(h.len(), 16);
    }
    let last = lines.last().unwrap().split_once(' ').unwrap().1;
    assert!(text(&out.stdout).contains(&format!("state hash {last}")));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn different_seeds_and_difficulties_change_the_simulation() {
    let hash = |bin: &str, extra: &[&str]| {
        let mut args = vec!["--headless", "--autopilot", "--size", "160x90", "--frames", "300", "--no-title"];
        if bin == "prism_demo" {
            args.pop();
        }
        args.extend_from_slice(extra);
        let out = run(bin, &args);
        assert!(out.status.success(), "{}", text(&out.stderr));
        text(&out.stdout).split("state hash ").nth(1).expect("hash in result line").trim().to_owned()
    };
    assert_eq!(hash("prism_arena", &["--seed", "1"]), hash("prism_arena", &["--seed", "1"]));
    assert_ne!(hash("prism_arena", &["--seed", "1"]), hash("prism_arena", &["--seed", "2"]));
    assert_ne!(hash("prism_arena", &["--difficulty", "100"]), hash("prism_arena", &["--difficulty", "300"]));
    // The platformer's simulation does not draw random numbers, so the seed must not matter there
    // unless the player does something with it; the run itself must still be repeatable.
    assert_eq!(hash("prism_demo", &["--seed", "3"]), hash("prism_demo", &["--seed", "3"]));
}

#[test]
fn pausing_freezes_the_simulation_and_resuming_continues_it() {
    // Pausing the arena at frame 100 and resuming at 160 must give a different history from not pausing
    // (the bot and the world stood still for 60 frames) yet still be deterministic.
    let go = |extra: &[&str]| {
        let mut args = vec!["--headless", "--autopilot", "--size", "160x90", "--frames", "400", "--no-title"];
        args.extend_from_slice(extra);
        let out = run("prism_arena", &args);
        assert!(out.status.success(), "{}", text(&out.stderr));
        text(&out.stdout).split("state hash ").nth(1).unwrap().trim().to_owned()
    };
    let free = go(&[]);
    let paused = go(&["--press", "100", "p", "--press", "160", "p"]);
    assert_ne!(free, paused);
    assert_eq!(paused, go(&["--press", "100", "p", "--press", "160", "p"]));
}
