//! The smallest useful Prism program: a controllable box on the ground.
//!
//! Run it with `cargo run -p prism-games --bin prism_hello`. Move with A/D or the arrow keys, jump
//! with Space/W/Up. It has the same command line as the other games (`--help` lists it), so
//! `prism_hello --headless --frames 60 --shot 59 hello.png --report run.json` works without a display.
//! Started with no arguments and no usable window, it renders two seconds to `hello.png` instead.

use prism::harness::run_game_with_args;
use prism_games::hello::HelloGame;

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = run_game_with_args::<HelloGame>(&args);
    if code == 1 && args.is_empty() {
        eprintln!("No window available; rendering 2 s headless to hello.png instead");
        let fallback: Vec<String> =
            ["--headless", "--shot", "119", "hello.png"].iter().map(|s| (*s).to_owned()).collect();
        let code = run_game_with_args::<HelloGame>(&fallback);
        if code == 0 {
            println!("wrote hello.png");
        }
        return std::process::ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}
