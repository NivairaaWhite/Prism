//! Prism: a small, deterministic 2D game engine.
//!
//! An ECS core, sub-stepped rigid-body physics, a tilemap, sprite animation, particles, a camera,
//! PNG load/save and a CPU rasteriser. The whole engine runs headless and bit-for-bit
//! deterministically, which is how it is tested. See `docs/DETERMINISM.md`.

#![deny(unsafe_code)]

pub mod animation;
pub mod assets;
pub mod atlas;
pub mod audio;
#[cfg(feature = "sound")]
pub mod audio_device;
pub mod camera;
pub mod components;
pub mod content;
pub mod diag;
pub mod dump;
/// The only module with `unsafe`: the multi-pool query machinery (see the safety notes there).
#[allow(unsafe_code)]
pub mod ecs;
pub mod engine;
pub mod fmath;
pub mod font;
pub mod gamepad;
#[cfg(feature = "gamepad")]
pub mod gamepad_device;
pub mod harness;
pub mod hash;
pub mod image;
pub mod input;
pub mod jobs;
pub mod json;
pub mod pacing;
pub mod pak;
pub mod particles;
pub mod physics;
pub mod quality;
pub mod renderer;
pub mod script;
pub mod software_renderer;
pub mod stats;
pub mod textfmt;
pub mod tilemap;
pub mod touch;
pub mod types;
pub mod ui;
#[cfg(feature = "window")]
pub mod window;

/// Everything a game usually needs.
pub mod prelude {
    pub use crate::animation::{AnimClip, Animator, Clips};
    pub use crate::atlas::{Atlas, AtlasBuilder, AtlasOptions};
    pub use crate::audio::{Audio, Bus, PlayParams, Sound, SoundId, VoiceId};
    pub use crate::camera::Camera2D;
    pub use crate::components::*;
    pub use crate::content::{Content, Load};
    pub use crate::dump::{Dump, DumpRegistry};
    pub use crate::ecs::{Entity, NULL_ENTITY, World};
    pub use crate::engine::{Engine, EngineConfig, EngineError, Scene, ScriptedInput, ScriptedKey};
    pub use crate::fmath as fm;
    pub use crate::gamepad::{MAX_PADS, PadAxis, PadButton, Stick};
    pub use crate::hash::StateHasher;
    pub use crate::image::{Image, rgba};
    pub use crate::impl_dump;
    pub use crate::impl_load;
    pub use crate::input::{Input, InputEvent, Key, MAX_TOUCHES, MouseButton, Source, Touch, TouchPhase};
    pub use crate::json::JsonWriter;
    pub use crate::particles::{ParticleBurst, ParticleSystem};
    pub use crate::physics::{
        CollisionEvent, ContactPoint, Physics, PhysicsConfig, PhysicsEvent, PhysicsFault, RayFilter, RayHit,
        TriggerEvent,
    };
    pub use crate::renderer::{Backend, RenderStats, Renderer, SpriteInstance};
    pub use crate::tilemap::{TileDef, Tilemap};
    pub use crate::touch::{TouchStick, TouchZone};
    pub use crate::types::*;
    pub use crate::ui::{Ui, UiStyle};
}

// The code blocks in these documents are compiled by `cargo test` (rustdoc), so they cannot rot. Blocks that are
// not complete programs are marked `ignore`; programs that open a window are marked `no_run`.
#[cfg(doctest)]
mod documented_examples {
    #[doc = include_str!("../../../AGENTS.md")]
    pub struct AgentsMd;
    #[doc = include_str!("../../../README.md")]
    pub struct Readme;
    #[doc = include_str!("../../../docs/DETERMINISM.md")]
    pub struct Determinism;
    #[doc = include_str!("../../../docs/RENDERING.md")]
    pub struct Rendering;
}
