//! Readable snapshots of the simulation: `--dump-state PATH --dump-at FRAME`.
//!
//! A dump is a JSON document with every live entity and its components, so a person or an AI agent can *look* at
//! the world at one frame instead of inferring it from a hash. Dumping is opt-in per component type: a type
//! implements [`Dump`] and is registered with [`DumpRegistry::register`]. The engine's own components are registered
//! for you; a game adds its own (`Game::register_dump`) and may add whole-game facts through `Scene::on_dump`.
//!
//! Dumping reads the world and never changes it: the state hash and every golden are unaffected.

use crate::animation::Animator;
use crate::components::{
    BodyType, CameraTarget, Collider, Lifetime, PlayerTag, RigidBody, Shape, Sprite, Transform, Velocity,
};
use crate::ecs::{Entity, World};
use crate::json::JsonWriter;
use crate::types::{BlendMode, Color, Vec2};

/// Writes one component as a JSON value (normally an object).
pub trait Dump {
    fn dump(&self, w: &mut JsonWriter);
}

type WriteFn = Box<dyn Fn(&World, Entity, &mut JsonWriter)>;

struct Entry {
    name: String,
    write: WriteFn,
}

/// Which component types appear in a dump, and under what name.
#[derive(Default)]
pub struct DumpRegistry {
    entries: Vec<Entry>,
}

impl std::fmt::Debug for DumpRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.entries.iter().map(|e| e.name.as_str())).finish()
    }
}

impl DumpRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        DumpRegistry::default()
    }

    /// The registry the engine starts with: `Transform`, `Velocity`, `RigidBody`, `Collider`, `Sprite`, `Lifetime`,
    /// `CameraTarget`, `PlayerTag` and `Animator`.
    pub fn engine_defaults() -> Self {
        let mut r = DumpRegistry::new();
        r.register::<Transform>("Transform");
        r.register::<Velocity>("Velocity");
        r.register::<RigidBody>("RigidBody");
        r.register::<Collider>("Collider");
        r.register::<Sprite>("Sprite");
        r.register::<Lifetime>("Lifetime");
        r.register::<CameraTarget>("CameraTarget");
        r.register::<PlayerTag>("PlayerTag");
        r.register::<Animator>("Animator");
        r
    }

    /// Shows component type `T` in dumps under `name`. Registering the same name again replaces it (keeping its
    /// place), so a game can override how an engine component is shown.
    pub fn register<T: Dump + 'static>(&mut self, name: &str) {
        let key = name.to_owned();
        let write: WriteFn = Box::new(move |world, e, w| {
            if let Some(c) = world.get::<T>(e) {
                w.key(&key);
                c.dump(w);
            }
        });
        let entry = Entry { name: name.to_owned(), write };
        match self.entries.iter_mut().find(|old| old.name == name) {
            Some(old) => *old = entry,
            None => self.entries.push(entry),
        }
    }

    /// The registered names, in dump order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| e.name.as_str())
    }

    /// Writes `"entities": [...]` (inside the object `w` is currently writing).
    pub fn write_entities(&self, world: &World, w: &mut JsonWriter) {
        w.field_u64("entity_count", world.len() as u64);
        w.key("entities").begin_array();
        for e in world.entities() {
            w.begin_object();
            w.field_u64("id", u64::from(e.index));
            w.field_u64("generation", u64::from(e.generation));
            let name = world.name(e);
            if !name.is_empty() {
                w.field_str("name", name);
            }
            w.key("components").begin_object();
            for entry in &self.entries {
                (entry.write)(world, e, w);
            }
            w.end_object();
            w.end_object();
        }
        w.end_array();
    }
}

fn vec2(w: &mut JsonWriter, key: &str, v: Vec2) {
    w.field_vec2(key, v.x, v.y);
}

fn color(w: &mut JsonWriter, key: &str, c: Color) {
    w.key(key).begin_array().f32(c.r).f32(c.g).f32(c.b).f32(c.a).end_array();
}

fn entity_ref(w: &mut JsonWriter, key: &str, e: Entity) {
    if e.valid() {
        w.key(key)
            .begin_object()
            .field_u64("id", u64::from(e.index))
            .field_u64("generation", u64::from(e.generation))
            .end_object();
    } else {
        w.key(key).null();
    }
}

impl Dump for Transform {
    fn dump(&self, w: &mut JsonWriter) {
        w.begin_object();
        vec2(w, "position", self.position);
        w.field_f32("rotation", self.rotation);
        vec2(w, "scale", self.scale);
        w.end_object();
    }
}

impl Dump for Velocity {
    fn dump(&self, w: &mut JsonWriter) {
        w.begin_object();
        vec2(w, "linear", self.linear);
        w.field_f32("angular", self.angular);
        w.end_object();
    }
}

impl Dump for RigidBody {
    fn dump(&self, w: &mut JsonWriter) {
        w.begin_object();
        w.field_str(
            "body_type",
            match self.body_type {
                BodyType::Static => "static",
                BodyType::Kinematic => "kinematic",
                BodyType::Dynamic => "dynamic",
            },
        );
        w.field_f32("mass", self.mass).field_f32("gravity_scale", self.gravity_scale);
        w.field_f32("friction", self.friction).field_f32("restitution", self.restitution);
        w.field_f32("linear_damping", self.linear_damping);
        w.field_bool("on_ground", self.on_ground).field_bool("on_ceiling", self.on_ceiling);
        w.field_bool("on_wall_left", self.on_wall_left).field_bool("on_wall_right", self.on_wall_right);
        entity_ref(w, "ground_entity", self.ground_entity);
        w.end_object();
    }
}

impl Dump for Collider {
    fn dump(&self, w: &mut JsonWriter) {
        w.begin_object();
        match self.shape {
            Shape::Box => {
                w.field_str("shape", "box");
                vec2(w, "half_extents", self.half_extents);
            }
            Shape::Circle => {
                w.field_str("shape", "circle");
                w.field_f32("radius", self.radius);
            }
        }
        vec2(w, "offset", self.offset);
        w.field_bool("is_trigger", self.is_trigger).field_bool("one_way", self.one_way);
        w.field_u64("layer", u64::from(self.layer)).field_u64("mask", u64::from(self.mask));
        w.end_object();
    }
}

impl Dump for Sprite {
    fn dump(&self, w: &mut JsonWriter) {
        w.begin_object();
        color(w, "color", self.color);
        vec2(w, "size", self.size);
        w.field_i64("z_index", i64::from(self.z_index));
        w.field_u64("texture", u64::from(self.texture));
        w.field_bool("visible", self.visible);
        w.field_str(
            "blend",
            match self.blend {
                BlendMode::Alpha => "alpha",
                BlendMode::Additive => "additive",
                BlendMode::Multiply => "multiply",
            },
        );
        w.end_object();
    }
}

impl Dump for Lifetime {
    fn dump(&self, w: &mut JsonWriter) {
        w.begin_object().field_f32("remaining", self.remaining).end_object();
    }
}

impl Dump for CameraTarget {
    fn dump(&self, w: &mut JsonWriter) {
        w.begin_object();
        vec2(w, "offset", self.offset);
        w.end_object();
    }
}

impl Dump for PlayerTag {
    fn dump(&self, w: &mut JsonWriter) {
        w.begin_object().end_object();
    }
}

impl Dump for Animator {
    fn dump(&self, w: &mut JsonWriter) {
        w.begin_object();
        w.field_i64("current_clip", i64::from(self.current));
        w.field_i64("frame", i64::from(self.frame));
        w.field_f32("time", self.time);
        w.field_bool("finished", self.finished);
        w.end_object();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::validate;
    use crate::types::vec2;

    struct Health(i32);
    impl Dump for Health {
        fn dump(&self, w: &mut JsonWriter) {
            w.begin_object().field_i64("hp", i64::from(self.0)).end_object();
        }
    }

    fn world() -> World {
        let mut world = World::new();
        let a = world.create();
        world.set_name(a, "hero \"one\"");
        world.insert(a, Transform { position: vec2(1.5, -2.0), ..Default::default() });
        world.insert(a, Health(7));
        world.insert(a, Sprite::default());
        let b = world.create();
        world.insert(b, Collider::circle(4.0));
        world.insert(b, PlayerTag);
        let c = world.create();
        world.destroy(c);
        world
    }

    #[test]
    fn dumps_registered_components_of_live_entities() {
        let world = world();
        let mut reg = DumpRegistry::engine_defaults();
        reg.register::<Health>("Health");
        let mut w = JsonWriter::new();
        w.begin_object();
        reg.write_entities(&world, &mut w);
        w.end_object();
        let text = w.finish();
        assert_eq!(validate(&text), Ok(()), "{text}");
        assert!(text.contains("\"entity_count\": 2"), "{text}");
        assert!(text.contains(r#""name": "hero \"one\"""#), "{text}");
        assert!(text.contains("\"Health\": {\n"), "{text}");
        assert!(text.contains("\"hp\": 7"), "{text}");
        assert!(text.contains("\"shape\": \"circle\""), "{text}");
        assert!(text.contains("\"PlayerTag\": {}"), "{text}");
        assert!(!text.contains("Velocity"), "components an entity lacks are omitted");
    }

    #[test]
    fn an_unregistered_type_is_not_shown_and_reregistering_replaces() {
        let world = world();
        let reg = DumpRegistry::engine_defaults();
        let mut w = JsonWriter::new();
        w.begin_object();
        reg.write_entities(&world, &mut w);
        w.end_object();
        assert!(!w.finish().contains("Health"));

        struct Loud;
        impl Dump for Loud {
            fn dump(&self, w: &mut JsonWriter) {
                w.string("loud");
            }
        }
        let mut reg = DumpRegistry::new();
        reg.register::<Health>("X");
        reg.register::<Loud>("X");
        assert_eq!(reg.names().collect::<Vec<_>>(), ["X"]);
    }

    #[test]
    fn the_same_world_dumps_to_the_same_bytes() {
        let make = || {
            let world = world();
            let reg = DumpRegistry::engine_defaults();
            let mut w = JsonWriter::new();
            w.begin_object();
            reg.write_entities(&world, &mut w);
            w.end_object();
            w.finish()
        };
        assert_eq!(make(), make());
    }
}
