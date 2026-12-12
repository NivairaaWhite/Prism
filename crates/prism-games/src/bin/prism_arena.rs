//! Prism Arena, a top-down survival shooter: `prism_arena --help` lists every option. The game itself is in
//! `prism_games::arena`.

fn main() -> std::process::ExitCode {
    prism::harness::run_game::<prism_games::arena::Arena>()
}
