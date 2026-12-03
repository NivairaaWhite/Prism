//! Prism platformer demo: `prism_demo --help` lists every option. The game itself is in `prism_games::demo`.

fn main() -> std::process::ExitCode {
    prism::harness::run_game::<prism_games::demo::Demo>()
}
