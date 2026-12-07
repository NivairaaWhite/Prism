//! My Game: start here. `src/game.rs` is the game, `data/` is what it is made of, and `docs/FIRST_GAME.md` in the
//! Prism checkout walks through changing both.

// A release build on Windows is a window, not a console program with a window behind it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod game;

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = prism::harness::run_game_with_args::<game::MyGame>(&args);
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}
