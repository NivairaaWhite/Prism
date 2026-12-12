//! The engine's built-in components.

use crate::ecs::{Entity, NULL_ENTITY};
use crate::types::{BlendMode, Color, IRect, TextureId, Vec2, vec2};

/// Position in world units (pixels, +Y is down). `prev_position` is the position at the start of
/// the last fixed step; the renderer blends `prev_position -> position` for smooth motion when the
/// render rate and physics rate differ. Use [`teleport`](Transform::teleport) to move instantly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub position: Vec2,
    /// Radians, clockwise on screen; rotates the sprite (colliders stay axis-aligned).
    pub rotation: f32,
    pub scale: Vec2,
    pub prev_position: Vec2,
}

impl Default for Transform {
    fn default() -> Self {
        Transform { position: Vec2::ZERO, rotation: 0.0, scale: vec2(1.0, 1.0), prev_position: Vec2::ZERO }
    }
}

impl Transform {
    pub fn new(position: Vec2) -> Self {
        Transform { position, prev_position: position, ..Default::default() }
    }

    pub fn with(position: Vec2, rotation: f32, scale: Vec2) -> Self {
        Transform { position, rotation, scale, prev_position: position }
    }

    pub fn teleport(&mut self, p: Vec2) {
        self.position = p;
        self.prev_position = p;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Velocity {
    pub linear: Vec2,
    pub angular: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Shape {
    #[default]
    Box,
    Circle,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Collider {
    pub shape: Shape,
    /// Box only.
    pub half_extents: Vec2,
    /// Circle only.
    pub radius: f32,
    /// From `Transform::position`.
    pub offset: Vec2,
    /// Reports overlaps, never resolves them.
    pub is_trigger: bool,
    /// Solid only when approached from above.
    pub one_way: bool,
    pub layer: u32,
    /// Layers this collider interacts with.
    pub mask: u32,
}

impl Default for Collider {
    fn default() -> Self {
        Collider {
            shape: Shape::Box,
            half_extents: vec2(16.0, 16.0),
            radius: 16.0,
            offset: Vec2::ZERO,
            is_trigger: false,
            one_way: false,
            layer: 1,
            mask: 0xFFFF_FFFF,
        }
    }
}

impl Collider {
    pub fn boxed(half: Vec2) -> Self {
        Collider { half_extents: half, ..Default::default() }
    }

    pub fn circle(radius: f32) -> Self {
        Collider { shape: Shape::Circle, radius, ..Default::default() }
    }

    pub fn sensor_box(half: Vec2) -> Self {
        Collider { is_trigger: true, ..Collider::boxed(half) }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum BodyType {
    Static,
    Kinematic,
    #[default]
    Dynamic,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RigidBody {
    pub body_type: BodyType,
    pub mass: f32,
    pub gravity_scale: f32,
    pub friction: f32,
    pub restitution: f32,
    pub linear_damping: f32,
    /// `> 0`: fall through one-way platforms (seconds).
    pub ignore_one_way_timer: f32,

    // Written by the physics step each frame:
    pub on_ground: bool,
    pub on_ceiling: bool,
    /// Something solid on our left.
    pub on_wall_left: bool,
    /// Something solid on our right.
    pub on_wall_right: bool,
    pub ground_entity: Entity,
    /// Velocity of what we stand on (moving platforms).
    pub ground_velocity: Vec2,
}

impl Default for RigidBody {
    fn default() -> Self {
        RigidBody {
            body_type: BodyType::Dynamic,
            mass: 1.0,
            gravity_scale: 1.0,
            friction: 0.4,
            restitution: 0.0,
            linear_damping: 0.0,
            ignore_one_way_timer: 0.0,
            on_ground: false,
            on_ceiling: false,
            on_wall_left: false,
            on_wall_right: false,
            ground_entity: NULL_ENTITY,
            ground_velocity: Vec2::ZERO,
        }
    }
}

impl RigidBody {
    pub fn dynamic(mass: f32) -> Self {
        RigidBody { mass, ..Default::default() }
    }

    pub fn fixed(friction: f32) -> Self {
        RigidBody { body_type: BodyType::Static, mass: 0.0, gravity_scale: 0.0, friction, ..Default::default() }
    }

    pub fn kinematic() -> Self {
        RigidBody { body_type: BodyType::Kinematic, mass: 0.0, gravity_scale: 0.0, friction: 0.6, ..Default::default() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sprite {
    /// Fill colour, or tint when a texture is set.
    pub color: Color,
    pub size: Vec2,
    pub z_index: i32,
    /// `0` = flat-coloured rectangle.
    pub texture: TextureId,
    /// Region of the texture; `w == 0` means the whole texture.
    pub src: IRect,
    pub flip_x: bool,
    pub flip_y: bool,
    pub visible: bool,
    /// Alpha, Additive (glow) or Multiply (shadow).
    pub blend: BlendMode,
}

impl Default for Sprite {
    fn default() -> Self {
        Sprite {
            color: Color::WHITE,
            size: vec2(32.0, 32.0),
            z_index: 0,
            texture: 0,
            src: IRect::default(),
            flip_x: false,
            flip_y: false,
            visible: true,
            blend: BlendMode::Alpha,
        }
    }
}

impl Sprite {
    /// A flat-coloured rectangle.
    pub fn colored(color: Color, size: Vec2, z_index: i32) -> Self {
        Sprite { color, size, z_index, ..Default::default() }
    }

    /// A textured sprite showing `src` (pass `IRect::default()` for the whole texture).
    pub fn textured(texture: TextureId, src: IRect, size: Vec2, z_index: i32) -> Self {
        Sprite { texture, src, size, z_index, ..Default::default() }
    }
}

/// Destroys the entity after `remaining` seconds of simulation time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lifetime {
    pub remaining: f32,
}

impl Default for Lifetime {
    fn default() -> Self {
        Lifetime { remaining: 1.0 }
    }
}

impl Lifetime {
    pub fn new(seconds: f32) -> Self {
        Lifetime { remaining: seconds }
    }
}

/// Marks the player's entity (games use it however they like).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerTag;

/// The engine's camera eases toward the (interpolated) position of the entity with this tag.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraTarget {
    pub offset: Vec2,
}
