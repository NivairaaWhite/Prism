//! The Prism example games as a library, so tests and tools can run the very same scenes the executables run.
//!
//! * [`hello`]: the smallest scene, a box on the ground
//! * [`demo`]: the platformer
//! * [`arena`]: the top-down survival shooter
//!
//! Each executable in `src/bin` is a one-line `main` over `prism::harness::run_game`.

pub mod arena;
pub mod demo;
pub mod hello;
pub mod source;
