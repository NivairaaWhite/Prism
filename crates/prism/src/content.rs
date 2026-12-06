//! Data-driven content: scenes and prefabs written as text files instead of Rust.
//!
//! ```text
//! prism scene 1
//! prefab coin                                   # a reusable entity
//!   Collider shape=circle radius=6 trigger=true
//!   Sprite size=12,12 color=#FFD166 z=3
//!
//! entity ground                                 # an entity written out in full
//!   Transform position=0,200
//!   Collider size=2000,80
//!   RigidBody type=static friction=0.6
//!   Sprite size=2000,80 color=#3A5A40
//!
//! spawn coin at=120,150                         # an instance of a prefab, with changes
//! spawn coin at=160,150 name=bonus Sprite.color=#FF0000
//! ```
//!
//! A component line is `Name key=value ...`; the settings each built-in component reads are listed in
//! `docs/DATA_FORMATS.md`. A game makes its own components loadable with one line,
//! `impl_load!(Pickup { value, spin => "spin_speed" });`, and registers them with
//! [`Content::component`]. The same file always builds the same entities in the same order, so a scene loaded from
//! data has the same state hash as one built by code.
//!
//! [`Content`] never touches the disk: [`Content::load_str`] takes text, so loose files, `include_str!` and `.pak`
//! entries all work. Everything a file refers to (textures, layers, other prefabs) must be loaded or registered
//! before the file, and every error in the file is reported when it is loaded, not when it is first spawned.

use std::collections::BTreeMap;

use crate::components::*;
use crate::diag::ParseError;
use crate::ecs::{Entity, World};
use crate::textfmt::{Doc, Fields, Line, Pair, Tok, expect_words, one_of};
use crate::types::{BlendMode, IRect, TextureId, Vec2, vec2};

/// A component that can be written in a data file. Read every setting with `f.get`/`f.require` and return the value;
/// the loader itself reports settings nobody asked for. For a plain struct, [`impl_load!`](crate::impl_load) writes
/// this for you.
pub trait Load: Sized + 'static {
    fn load(f: &mut Fields, content: &Content) -> Result<Self, ParseError>;
}

/// Implements [`Load`] for a struct that has a `Default`: each listed field is a setting with the field's name (or
/// the name after `=>`) and the default's value when the file leaves it out.
/// `impl_load!(Pickup { value, spin => "spin_speed" });`
#[macro_export]
macro_rules! impl_load {
    ($ty:ty { $($field:ident $(=> $name:literal)?),* $(,)? }) => {
        impl $crate::content::Load for $ty {
            #[allow(unused_mut, unused_variables)]
            fn load(
                f: &mut $crate::textfmt::Fields,
                _: &$crate::content::Content,
            ) -> Result<Self, $crate::diag::ParseError> {
                let mut v = <$ty as ::core::default::Default>::default();
                $(v.$field = f.get($crate::impl_load!(@key $field $($name)?), v.$field)?;)*
                Ok(v)
            }
        }
    };
    (@key $field:ident) => { stringify!($field) };
    (@key $field:ident $name:literal) => { $name };
}

type Loader = Box<dyn Fn(&mut Fields, &Content, &mut World, Entity) -> Result<(), ParseError>>;

/// One component line, kept as text until an entity is built from it.
#[derive(Clone, Debug)]
pub struct Spec {
    pub name: Tok,
    pub pairs: Vec<Pair>,
}

/// What to build for one entity: its name and its component lines, in order.
#[derive(Clone, Debug)]
pub struct EntityDef {
    pub name: String,
    /// Where it is defined (for errors).
    pub at: Tok,
    pub specs: Vec<Spec>,
}

/// The kinds of file [`Content::load_str`] reads, with the newest version of each.
const KINDS: &[(&str, u32)] = &[("scene", 1), ("prefab", 1)];

/// Everything loaded from data files, plus what the files may refer to.
pub struct Content {
    loaders: Vec<(String, Loader)>,
    /// Texture names a `Sprite` may use (`texture=player`). The game fills this from what it has loaded.
    pub textures: BTreeMap<String, TextureId>,
    /// Layer names a `Collider` may use (`layer=player mask=wall|enemy`).
    pub layers: Vec<(String, u32)>,
    prefabs: BTreeMap<String, EntityDef>,
    scenes: BTreeMap<String, Vec<EntityDef>>,
}

impl Default for Content {
    fn default() -> Self {
        Content::new()
    }
}

impl Content {
    /// Knows the engine's own components: `Transform Velocity Collider RigidBody Sprite Lifetime CameraTarget PlayerTag`.
    pub fn new() -> Content {
        let mut c = Content {
            loaders: Vec::new(),
            textures: BTreeMap::new(),
            layers: Vec::new(),
            prefabs: BTreeMap::new(),
            scenes: BTreeMap::new(),
        };
        c.component::<Transform>("Transform");
        c.component::<Velocity>("Velocity");
        c.component::<Collider>("Collider");
        c.component::<RigidBody>("RigidBody");
        c.component::<Sprite>("Sprite");
        c.component::<Lifetime>("Lifetime");
        c.component::<CameraTarget>("CameraTarget");
        c.component::<PlayerTag>("PlayerTag");
        c
    }

    /// Lets data files use component `T` under `name`. Registering a name again replaces its loader.
    pub fn component<T: Load>(&mut self, name: &str) {
        let load: Loader = Box::new(|f, content, world, e| {
            let value = T::load(f, content)?;
            f.finish()?;
            world.insert(e, value);
            Ok(())
        });
        match self.loaders.iter_mut().find(|(n, _)| n == name) {
            Some(slot) => slot.1 = load,
            None => self.loaders.push((name.to_owned(), load)),
        }
    }

    /// Reads a scene or prefab file (`kind` comes from its header). On any error nothing is kept. A file loaded
    /// again replaces what it defined before; two files may not define the same prefab.
    pub fn load_str(&mut self, file: &str, text: &str) -> Result<(), ParseError> {
        let doc = Doc::parse(file, text, KINDS)?;
        let is_scene = doc.kind == "scene";
        let mut prefabs: Vec<(String, EntityDef)> = Vec::new();
        let mut entities = Vec::new();
        for (head, body) in doc.blocks()? {
            let word = &head.toks[0];
            match word.text.as_str() {
                "prefab" => {
                    expect_words(head, 2, "prefab NAME")?;
                    let name = head.toks[1].text.clone();
                    let def = self.parse_entity(&name, head, body)?;
                    if let Some(old) = self.prefabs.get(&name).filter(|o| o.at.file != word.file) {
                        let message = format!("prefab '{name}' is already defined in {}:{}", old.at.file, old.at.line);
                        return Err(head.toks[1].error(message, "rename one of them"));
                    }
                    if prefabs.iter().any(|(n, _)| *n == name) {
                        return Err(
                            head.toks[1].error(format!("prefab '{name}' is defined twice in this file"), "rename one")
                        );
                    }
                    self.check(&def)?;
                    prefabs.push((name, def));
                }
                "entity" if is_scene => {
                    if head.toks.len() > 2 {
                        expect_words(head, 2, "entity NAME")?;
                    }
                    let name = head.toks.get(1).map_or("", |t| t.text.as_str());
                    let def = self.parse_entity(name, head, body)?;
                    self.check(&def)?;
                    entities.push(def);
                }
                "spawn" if is_scene => {
                    if let Some(extra) = body.first() {
                        let message = "a spawn line takes no indented lines under it";
                        return Err(extra.toks[0].error(
                            message,
                            "change the instance with settings like Sprite.color=#FF0000, or use an `entity` block",
                        ));
                    }
                    if head.toks.len() < 2 {
                        return Err(word.error("`spawn` needs the prefab to make", "write `spawn PREFAB at=x,y`"));
                    }
                    let name = &head.toks[1];
                    let local = prefabs.iter().find(|(n, _)| *n == name.text).map(|(_, d)| d);
                    let Some(prefab) = local.or_else(|| self.prefabs.get(&name.text)) else {
                        let all =
                            prefabs.iter().map(|(n, _)| n.as_str()).chain(self.prefabs.keys().map(String::as_str));
                        return Err(name.error(format!("no prefab named '{}'", name.text), one_of(&name.text, all)));
                    };
                    let def = with_overrides(prefab, &Pair::parse_all(&head.toks[2..])?)?;
                    self.check(&def)?;
                    entities.push(def);
                }
                other => {
                    let allowed =
                        if is_scene { ["prefab", "entity", "spawn"].as_slice() } else { ["prefab"].as_slice() };
                    let message = format!("'{other}' is not allowed at the left margin of a {} file", doc.kind);
                    return Err(word.error(message, one_of(other, allowed.iter().copied())));
                }
            }
        }
        for (name, def) in prefabs {
            self.prefabs.insert(name, def);
        }
        if is_scene {
            self.scenes.insert(scene_name(file), entities);
        }
        Ok(())
    }

    fn parse_entity(&self, name: &str, head: &Line, body: &[Line]) -> Result<EntityDef, ParseError> {
        let mut specs: Vec<Spec> = Vec::new();
        for line in body {
            let word = &line.toks[0];
            if !self.loaders.iter().any(|(n, _)| *n == word.text) {
                let names = self.loaders.iter().map(|(n, _)| n.as_str());
                return Err(word.error(format!("unknown component '{}'", word.text), one_of(&word.text, names)));
            }
            if specs.iter().any(|s| s.name.text == word.text) {
                return Err(
                    word.error(format!("{} is listed twice for this entity", word.text), "keep one line per component")
                );
            }
            specs.push(Spec { name: word.clone(), pairs: Pair::parse_all(&line.toks[1..])? });
        }
        Ok(EntityDef { name: name.to_owned(), at: head.toks[0].clone(), specs })
    }

    /// Builds the entity into a throw-away world so every mistake in it is found now.
    fn check(&self, def: &EntityDef) -> Result<(), ParseError> {
        self.spawn(&mut World::new(), def).map(|_| ())
    }

    /// Creates one entity from `def`. On error nothing is left in the world.
    pub fn spawn(&self, world: &mut World, def: &EntityDef) -> Result<Entity, ParseError> {
        let e = world.create();
        if !def.name.is_empty() {
            world.set_name(e, def.name.as_str());
        }
        for spec in &def.specs {
            let Some((_, load)) = self.loaders.iter().find(|(n, _)| *n == spec.name.text) else {
                world.destroy(e);
                let names = self.loaders.iter().map(|(n, _)| n.as_str());
                return Err(spec
                    .name
                    .error(format!("unknown component '{}'", spec.name.text), one_of(&spec.name.text, names)));
            };
            let mut fields = Fields::new(&spec.name.text, &spec.name, &spec.pairs);
            if let Err(err) = load(&mut fields, self, world, e) {
                world.destroy(e);
                return Err(err);
            }
        }
        Ok(e)
    }

    /// Creates every entity of the scene loaded from `<name>.scene`, in file order. On error nothing is left behind.
    pub fn spawn_scene(&self, world: &mut World, name: &str) -> Result<Vec<Entity>, ParseError> {
        let Some(defs) = self.scenes.get(name) else {
            return Err(ParseError::whole(
                name,
                format!("no scene named '{name}'"),
                one_of(name, self.scenes.keys().map(String::as_str)),
            ));
        };
        let mut made = Vec::with_capacity(defs.len());
        for def in defs {
            match self.spawn(world, def) {
                Ok(e) => made.push(e),
                Err(err) => {
                    made.into_iter().for_each(|e| world.destroy(e));
                    return Err(err);
                }
            }
        }
        Ok(made)
    }

    /// Creates an instance of a prefab from game code, with the same changes a `spawn` line takes:
    /// `spawn_prefab(world, "coin", &[("at", "120,150"), ("Sprite.color", "#FF0000")])`.
    pub fn spawn_prefab(&self, world: &mut World, name: &str, changes: &[(&str, &str)]) -> Result<Entity, ParseError> {
        let Some(prefab) = self.prefabs.get(name) else {
            return Err(ParseError::whole(
                name,
                format!("no prefab named '{name}'"),
                one_of(name, self.prefabs.keys().map(String::as_str)),
            ));
        };
        let pairs: Vec<Pair> =
            changes.iter().map(|(k, v)| Pair { key: Tok::synthetic(k), val: Tok::synthetic(v) }).collect();
        self.spawn(world, &with_overrides(prefab, &pairs)?)
    }

    pub fn scene_names(&self) -> impl Iterator<Item = &str> {
        self.scenes.keys().map(String::as_str)
    }

    pub fn prefab_names(&self) -> impl Iterator<Item = &str> {
        self.prefabs.keys().map(String::as_str)
    }
}

/// `levels/arena.scene` is the scene `arena`.
fn scene_name(file: &str) -> String {
    let base = file.rsplit(['/', '\\']).next().unwrap_or(file);
    base.split('.').next().unwrap_or(base).to_owned()
}

/// A copy of `prefab` with the changes of a `spawn` line applied: `name=`, `at=` and `Component.setting=value`.
fn with_overrides(prefab: &EntityDef, changes: &[Pair]) -> Result<EntityDef, ParseError> {
    let mut def = prefab.clone();
    for p in changes {
        let key = p.key.text.as_str();
        let (component, setting) = match key {
            "name" => {
                def.name.clone_from(&p.val.text);
                continue;
            }
            "at" => ("Transform", "position"),
            _ => key.split_once('.').ok_or_else(|| {
                p.key.error(
                    format!("'{key}' is not something a spawn line can change"),
                    "use name=, at=, or Component.setting=value",
                )
            })?,
        };
        let at = match def.specs.iter().position(|s| s.name.text == component) {
            Some(i) => i,
            None if key == "at" => {
                def.specs
                    .insert(0, Spec { name: Tok { text: component.to_owned(), ..p.key.clone() }, pairs: Vec::new() });
                0
            }
            None => {
                let have: Vec<&str> = def.specs.iter().map(|s| s.name.text.as_str()).collect();
                let message = format!("this prefab has no {component} to change");
                return Err(p.key.error(message, one_of(component, have)));
            }
        };
        let pair = Pair { key: Tok { text: setting.to_owned(), ..p.key.clone() }, val: p.val.clone() };
        match def.specs[at].pairs.iter_mut().find(|q| q.key.text == setting) {
            Some(slot) => *slot = pair,
            None => def.specs[at].pairs.push(pair),
        }
    }
    Ok(def)
}

// ───────────────────────────── the engine's own components ─────────────────────────────

impl Load for Transform {
    fn load(f: &mut Fields, _: &Content) -> Result<Self, ParseError> {
        let position = f.get("position", Vec2::ZERO)?;
        let rotation = f.get("rotation", 0.0)?;
        let scale = f.get("scale", vec2(1.0, 1.0))?;
        Ok(Transform::with(position, rotation, scale))
    }
}

impl_load!(Velocity { linear, angular });
impl_load!(Lifetime { remaining => "seconds" });
impl_load!(CameraTarget { offset });
impl_load!(PlayerTag {});

impl Load for Collider {
    fn load(f: &mut Fields, c: &Content) -> Result<Self, ParseError> {
        let d = Collider::default();
        let shape = f.choice("shape", &[("box", Shape::Box), ("circle", Shape::Circle)], d.shape)?;
        let size = f.get("size", d.half_extents * 2.0)?;
        Ok(Collider {
            shape,
            half_extents: size * 0.5,
            radius: f.get("radius", d.radius)?,
            offset: f.get("offset", d.offset)?,
            is_trigger: f.get("trigger", d.is_trigger)?,
            one_way: f.get("one_way", d.one_way)?,
            layer: f.bits("layer", &c.layers, d.layer)?,
            mask: f.bits("mask", &c.layers, d.mask)?,
        })
    }
}

impl Load for RigidBody {
    fn load(f: &mut Fields, _: &Content) -> Result<Self, ParseError> {
        let kinds = [("dynamic", BodyType::Dynamic), ("static", BodyType::Static), ("kinematic", BodyType::Kinematic)];
        let mut b = match f.choice("type", &kinds, BodyType::Dynamic)? {
            BodyType::Dynamic => RigidBody::dynamic(1.0),
            BodyType::Static => RigidBody::fixed(RigidBody::default().friction),
            BodyType::Kinematic => RigidBody::kinematic(),
        };
        b.mass = f.get("mass", b.mass)?;
        b.gravity_scale = f.get("gravity_scale", b.gravity_scale)?;
        b.friction = f.get("friction", b.friction)?;
        b.restitution = f.get("restitution", b.restitution)?;
        b.linear_damping = f.get("damping", b.linear_damping)?;
        Ok(b)
    }
}

impl Load for Sprite {
    fn load(f: &mut Fields, c: &Content) -> Result<Self, ParseError> {
        let d = Sprite::default();
        let (color, size, z_index) = (f.get("color", d.color)?, f.get("size", d.size)?, f.get("z", d.z_index)?);
        let texture = match f.word("texture") {
            None => d.texture,
            Some(t) => *c.textures.get(&t.text).ok_or_else(|| {
                t.error(
                    format!("no texture named '{}'", t.text),
                    one_of(&t.text, c.textures.keys().map(String::as_str)),
                )
            })?,
        };
        let blends =
            [("alpha", BlendMode::Alpha), ("additive", BlendMode::Additive), ("multiply", BlendMode::Multiply)];
        Ok(Sprite {
            color,
            size,
            z_index,
            texture,
            src: f.get("src", IRect::default())?,
            flip_x: f.get("flip_x", d.flip_x)?,
            flip_y: f.get("flip_y", d.flip_y)?,
            visible: f.get("visible", d.visible)?,
            blend: f.choice("blend", &blends, d.blend)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Color;

    fn load(text: &str) -> Result<Content, ParseError> {
        let mut c = Content::new();
        c.layers = vec![("wall".to_owned(), 1), ("coin".to_owned(), 4)];
        c.textures.insert("hero".to_owned(), 7);
        c.load_str("t.scene", text).map(|()| c)
    }

    fn err(text: &str) -> ParseError {
        load(text).err().expect("should fail")
    }

    const OK: &str = "prism scene 1
prefab coin
  Collider shape=circle radius=6 trigger=true layer=coin mask=wall
  Sprite size=12,12 color=#FFD166 z=3

entity ground
  Transform position=0,200
  RigidBody type=static friction=0.6
  Collider size=2000,80

spawn coin at=120,150
spawn coin at=160,150 name=bonus Sprite.color=#FF0000 Sprite.z=9
";

    #[test]
    fn builds_the_entities_the_file_describes() {
        let c = load(OK).unwrap();
        let mut w = World::new();
        let made = c.spawn_scene(&mut w, "t").unwrap();
        assert_eq!(made.len(), 3, "entity, spawn, spawn");
        let ground = made[0];
        assert_eq!(w.get::<Transform>(ground).unwrap().position, vec2(0.0, 200.0));
        let body = w.get::<RigidBody>(ground).unwrap();
        assert_eq!((body.body_type, body.mass, body.friction), (BodyType::Static, 0.0, 0.6));
        assert_eq!(w.get::<Collider>(ground).unwrap().half_extents, vec2(1000.0, 40.0));
        let coin = made[1];
        let col = w.get::<Collider>(coin).unwrap();
        assert!(col.is_trigger && col.shape == Shape::Circle && (col.layer, col.mask) == (4, 1));
        assert_eq!(w.get::<Transform>(coin).unwrap().position, vec2(120.0, 150.0), "at= adds the Transform");
        assert_eq!(w.get::<Sprite>(coin).unwrap().color, Color::from_hex(0xFFD166));
        let bonus = made[2];
        assert_eq!(w.name(bonus), "bonus");
        assert_eq!(w.get::<Sprite>(bonus).unwrap().color, Color::from_hex(0xFF0000));
        assert_eq!(w.get::<Sprite>(bonus).unwrap().z_index, 9);
        assert_eq!(w.get::<Sprite>(coin).unwrap().z_index, 3, "the prefab itself is unchanged");
    }

    #[test]
    fn spawn_prefab_from_code_takes_the_same_changes() {
        let c = load(OK).unwrap();
        let mut w = World::new();
        let e = c.spawn_prefab(&mut w, "coin", &[("at", "5,6"), ("Collider.radius", "9")]).unwrap();
        assert_eq!(w.get::<Transform>(e).unwrap().position, vec2(5.0, 6.0));
        assert_eq!(w.get::<Collider>(e).unwrap().radius, 9.0);
        let e = c.spawn_prefab(&mut w, "cion", &[]).unwrap_err();
        assert_eq!(e.fix, "did you mean `coin`?");
        let e = c.spawn_prefab(&mut w, "coin", &[("Sprite.size", "x")]).unwrap_err();
        assert!(e.message.contains("size must be two numbers"), "{e}");
        assert_eq!(w.len(), 1, "a failed spawn leaves nothing behind");
    }

    #[test]
    fn textures_and_every_setting_of_the_builtin_components() {
        let c = load(
            "prism scene 1
entity e
  Transform position=1,2 rotation=0.5 scale=2,3
  Velocity linear=4,5 angular=6
  Collider shape=box size=10,20 offset=1,1 one_way=true layer=wall mask=none
  RigidBody type=kinematic gravity_scale=0.5 restitution=0.25 damping=0.1
  Sprite texture=hero src=0,0,16,16 flip_x=true visible=false blend=additive
  Lifetime seconds=2
  CameraTarget offset=0,-20
  PlayerTag
",
        )
        .unwrap();
        let mut w = World::new();
        let e = c.spawn_scene(&mut w, "t").unwrap()[0];
        let t = w.get::<Transform>(e).unwrap();
        assert_eq!(
            (t.position, t.prev_position, t.rotation, t.scale),
            (vec2(1.0, 2.0), vec2(1.0, 2.0), 0.5, vec2(2.0, 3.0))
        );
        assert_eq!(w.get::<Velocity>(e).unwrap().angular, 6.0);
        let col = w.get::<Collider>(e).unwrap();
        assert!(col.one_way && col.mask == 0 && col.layer == 1);
        let b = w.get::<RigidBody>(e).unwrap();
        assert_eq!(
            (b.body_type, b.gravity_scale, b.restitution, b.linear_damping),
            (BodyType::Kinematic, 0.5, 0.25, 0.1)
        );
        let s = w.get::<Sprite>(e).unwrap();
        assert!(s.texture == 7 && s.flip_x && !s.visible && s.blend == BlendMode::Additive);
        assert_eq!(s.src, IRect { x: 0, y: 0, w: 16, h: 16 });
        assert_eq!(w.get::<Lifetime>(e).unwrap().remaining, 2.0);
        assert!(w.has::<PlayerTag>(e) && w.has::<CameraTarget>(e));
    }

    #[test]
    fn errors_are_found_at_load_time_with_line_and_column() {
        let e = err("prism scene 1\nentity a\n  Sprite colour=#FF0000\n");
        assert_eq!((e.file.as_str(), e.line, e.column), ("t.scene", 3, 10));
        assert_eq!(e.fix, "did you mean `color`?");

        let e = err("prism scene 1\nentity a\n  Sprit size=1,1\n");
        assert_eq!((e.line, e.column, e.fix.as_str()), (3, 3, "did you mean `Sprite`?"));

        let e = err("prism scene 1\nentity a\n  Sprite texture=hreo\n");
        assert_eq!((e.line, e.column, e.fix.as_str()), (3, 18, "did you mean `hero`?"));

        let e = err("prism scene 1\nentity a\n  Collider layer=wal\n");
        assert_eq!((e.line, e.fix.as_str()), (3, "did you mean `wall`?"));

        let e = err("prism scene 1\nspawn ghost at=1,1\n");
        assert_eq!((e.line, e.column), (2, 7));
        assert!(e.message.contains("no prefab named 'ghost'") && e.fix.contains("none are defined"), "{e}");

        let e = err("prism scene 1\nprefab a\n  Sprite\nspawn a Sprite.color=1\n");
        assert_eq!((e.line, e.column), (4, 22));
        assert!(e.message.contains("color must be a colour"), "{e}");

        let e = err("prism scene 1\nprefab a\n  Sprite\nspawn a Collider.size=1,1\n");
        assert!(e.message.contains("this prefab has no Collider") && e.fix == "use one of: Sprite", "{e}");

        let e = err("prism scene 1\nprefab a\n  Sprite\nspawn a colour=1\n");
        assert!(e.message.contains("not something a spawn line can change"), "{e}");

        let e = err("prism scene 1\nentity a\n  Sprite\n  Sprite\n");
        assert_eq!((e.line, e.column), (4, 3));

        let e = err("prism scene 1\nspawn\n");
        assert!(e.message.contains("needs the prefab"), "{e}");
        let e = err("prism scene 1\nprefab a\nprefab a\n");
        assert_eq!(e.line, 3);
        let e = err("prism scene 1\nentity a\n  Lifetime seconds=1\n  Transform x=1\n");
        assert!(e.message.contains("unknown setting 'x' for Transform"), "{e}");
        let e = err("prism scene 1\nentity a\nspawn\n  Sprite\n");
        assert!(e.message.contains("takes no indented lines") || e.message.contains("needs the prefab"), "{e}");
        let e = err("prism scene 1\nscenery a\n");
        assert_eq!((e.line, e.column, e.fix.as_str()), (2, 1, "use one of: prefab, entity, spawn"));
    }

    #[test]
    fn prefab_files_only_define_prefabs_and_may_not_clash() {
        let mut c = Content::new();
        c.load_str("a.prefab", "prism prefab 1\nprefab box\n  Sprite size=8,8\n").unwrap();
        let e = c.load_str("b.prefab", "prism prefab 1\nentity x\n").unwrap_err();
        assert!(e.message.contains("not allowed at the left margin of a prefab file"), "{e}");
        let e = c.load_str("b.prefab", "prism prefab 1\nprefab box\n  Sprite size=9,9\n").unwrap_err();
        assert!(e.message.contains("already defined in a.prefab:2"), "{e}");
        c.load_str("a.prefab", "prism prefab 1\nprefab box\n  Sprite size=9,9\n").unwrap(); // the same file again replaces
        c.load_str("l.scene", "prism scene 1\nspawn box at=1,1\n").unwrap();
        let mut w = World::new();
        let e = c.spawn_scene(&mut w, "l").unwrap()[0];
        assert_eq!(w.get::<Sprite>(e).unwrap().size, vec2(9.0, 9.0));
        let e = c.spawn_scene(&mut w, "lx").unwrap_err();
        assert_eq!(e.fix, "use one of: l", "too short to guess from");
    }

    #[test]
    fn a_failed_load_keeps_nothing() {
        let mut c = Content::new();
        let e =
            c.load_str("x.scene", "prism scene 1\nprefab good\n  Sprite\nprefab bad\n  Sprite size=1\n").unwrap_err();
        assert_eq!(e.line, 5);
        assert_eq!(c.prefab_names().count(), 0);
        assert_eq!(c.scene_names().count(), 0);
    }

    /// Every ```prism block of docs/DATA_FORMATS.md is a real file: loading them in order must work.
    #[test]
    fn documented_formats_load() {
        let page = include_str!("../../../docs/DATA_FORMATS.md");
        let mut c = Content::new();
        c.layers = vec![("wall".to_owned(), 1), ("enemy".to_owned(), 2)];
        let mut loaded = 0;
        for (i, block) in page.split("```prism\n").skip(1).enumerate() {
            let text = block.split("```").next().unwrap_or_default();
            let kind = text.split_whitespace().nth(1).unwrap_or("?");
            c.load_str(&format!("DATA_FORMATS.md-block{}.{kind}", i + 1), text).unwrap_or_else(|e| panic!("{e}"));
            loaded += 1;
        }
        assert!(loaded >= 2, "the page shows a scene and a prefab file");
        let mut w = World::new();
        assert_eq!(c.spawn_scene(&mut w, "DATA_FORMATS").unwrap().len(), 3);
        assert!(c.prefab_names().any(|n| n == "crate") && c.prefab_names().any(|n| n == "coin"));
    }

    #[derive(Clone, Debug, Default, PartialEq)]
    struct Pickup {
        value: i32,
        spin: f32,
        tint: Color,
    }
    impl_load!(Pickup { value, spin => "spin_speed", tint });

    #[test]
    fn games_register_their_own_components_with_one_line() {
        let mut c = Content::new();
        c.component::<Pickup>("Pickup");
        c.load_str("p.scene", "prism scene 1\nentity gem\n  Pickup value=5 spin_speed=2.5\n").unwrap();
        let mut w = World::new();
        let e = c.spawn_scene(&mut w, "p").unwrap()[0];
        assert_eq!(*w.get::<Pickup>(e).unwrap(), Pickup { value: 5, spin: 2.5, tint: Color::WHITE });
        let e = c.load_str("q.scene", "prism scene 1\nentity gem\n  Pickup spin_spead=1\n").unwrap_err();
        assert_eq!(e.fix, "did you mean `spin_speed`?");
    }
}
