//! Data-driven content: everything a game can describe in text instead of Rust.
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
//! Five kinds of file are read by [`Content::load_str`]: `scene` and `prefab` (entities), `clips` (sprite animation),
//! `inputmap` (action names and their keys) and `materials` (friction and bounce by name). `docs/DATA_FORMATS.md` lists
//! every setting. A game makes its own components loadable with one line,
//! `impl_load!(Pickup { value, spin => "spin_speed" });`, and registers them with [`Content::component`]. The same file
//! always builds the same entities in the same order, so a scene loaded from data has the same state hash as one built
//! by code.
//!
//! [`Content`] never touches the disk: [`Content::load_str`] takes text, so loose files, `include_str!` and `.pak`
//! entries all work. Everything a file refers to (textures, layers, materials, animators, prefabs) must be loaded or
//! registered before the file, and every error in the file is reported when it is loaded, not when it is first used.

use std::collections::BTreeMap;
use std::time::Instant;

use crate::animation::{AnimClip, Animator, Clips};
use crate::assets::{AssetSource, HotReload};
use crate::audio::SoundId;
use crate::components::*;
use crate::diag::ParseError;
use crate::ecs::{Entity, World};
use crate::engine::Engine;
use crate::gamepad::{PadAxis, PadButton, axis_hint, button_hint};
use crate::image::Image;
use crate::input::{Input, Key, Source};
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

/// Two lines are equal when they say the same thing; where in which file does not matter.
impl PartialEq for Spec {
    fn eq(&self, other: &Spec) -> bool {
        let words = |s: &Spec| s.pairs.iter().map(|p| (p.key.text.clone(), p.val.text.clone())).collect::<Vec<_>>();
        self.name.text == other.name.text && words(self) == words(other)
    }
}

/// What to build for one entity: its name and its component lines, in order.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityDef {
    pub name: String,
    pub specs: Vec<Spec>,
    /// Set for an instance of a prefab.
    pub from: Option<PrefabRef>,
}

/// Put on every entity made from a prefab: which one, and the changes its `spawn` line made. This is how a reload finds
/// the live instances to update.
#[derive(Clone, Debug, PartialEq)]
pub struct PrefabRef {
    pub prefab: String,
    pub changes: Vec<Pair>,
}

/// What a reload did.
#[derive(Debug, Default)]
pub struct Reload {
    /// Files that were read and applied.
    pub reloaded: Vec<String>,
    /// Files that changed but could not be applied. The game keeps running with what it had.
    pub errors: Vec<ParseError>,
    /// Watched files `Content` does not know how to apply (a game's own map, say): the game handles these.
    pub other: Vec<String>,
}

/// Friction and bounce by name (`RigidBody material=ice`). A value the file leaves out keeps the body's own.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Material {
    pub friction: Option<f32>,
    pub restitution: Option<f32>,
    pub damping: Option<f32>,
}

/// A sprite sheet's layout and its clips; `Animator def=NAME` makes an [`Animator`] from it.
#[derive(Clone, Debug)]
pub struct AnimatorDef {
    pub columns: i32,
    pub frame_w: i32,
    pub frame_h: i32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub clips: Clips,
}

impl AnimatorDef {
    /// A fresh animator sharing this definition's clips (cheap: the clips are reference counted).
    pub fn to_animator(&self) -> Animator {
        Animator {
            clips: self.clips.clone(),
            columns: self.columns,
            frame_w: self.frame_w,
            frame_h: self.frame_h,
            origin_x: self.origin_x,
            origin_y: self.origin_y,
            ..Animator::default()
        }
    }
}

/// Named things loaded from files. Each remembers where it was defined, so a second file defining the same name is an
/// error, while the same file loaded again (a reload) replaces it.
struct Named<T>(BTreeMap<String, (Tok, T)>);

impl<T> Named<T> {
    fn get(&self, name: &str) -> Option<&T> {
        self.0.get(name).map(|(_, v)| v)
    }

    fn keys(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    /// Stores `items` unless two share a name or one is already defined by another file.
    fn commit(&mut self, items: Vec<(Tok, T)>, what: &str) -> Result<(), ParseError> {
        for (i, (name, _)) in items.iter().enumerate() {
            if items[..i].iter().any(|(n, _)| n.text == name.text) {
                return Err(
                    name.error(format!("{what} '{}' is defined twice in this file", name.text), "rename one of them")
                );
            }
            if let Some((old, _)) = self.0.get(&name.text).filter(|(old, _)| old.file != name.file) {
                let message = format!("{what} '{}' is already defined in {}:{}", name.text, old.file, old.line);
                return Err(name.error(message, "rename one of them"));
            }
        }
        for (name, v) in items {
            self.0.insert(name.text.clone(), (name, v));
        }
        Ok(())
    }
}

/// The kinds of file [`Content::load_str`] reads, with the newest version of each.
const KINDS: &[(&str, u32)] = &[("scene", 1), ("prefab", 1), ("clips", 1), ("inputmap", 1), ("materials", 1)];

/// Everything loaded from data files, plus what the files may refer to.
pub struct Content {
    loaders: Vec<(String, Loader)>,
    /// Texture names a `Sprite` may use (`texture=player`). The game fills this from what it has loaded.
    pub textures: BTreeMap<String, TextureId>,
    /// Layer names a `Collider` may use (`layer=player mask=wall|enemy`).
    pub layers: Vec<(String, u32)>,
    prefabs: Named<EntityDef>,
    materials: Named<Material>,
    animators: Named<AnimatorDef>,
    scenes: BTreeMap<String, Vec<EntityDef>>,
    inputmaps: BTreeMap<String, Vec<(String, Vec<Source>)>>,
    /// Where `load_file` reads from, and what hot reload polls.
    source: Option<Box<dyn AssetSource>>,
    hot: HotReload,
    /// Poll the source for edits in [`poll`](Content::poll). On in debug builds, off in release builds.
    pub hot_reload: bool,
    texture_files: BTreeMap<String, TextureId>,
    /// Loaded `.wav` file -> the name of the sound in `engine.audio`.
    sound_files: BTreeMap<String, String>,
    bound_inputs: Vec<String>,
}

impl Default for Content {
    fn default() -> Self {
        Content::new()
    }
}

impl Content {
    /// Knows the engine's own components:
    /// `Transform Velocity Collider RigidBody Sprite Animator Lifetime CameraTarget PlayerTag`.
    pub fn new() -> Content {
        let mut c = Content {
            loaders: Vec::new(),
            textures: BTreeMap::new(),
            layers: Vec::new(),
            prefabs: Named(BTreeMap::new()),
            materials: Named(BTreeMap::new()),
            animators: Named(BTreeMap::new()),
            scenes: BTreeMap::new(),
            inputmaps: BTreeMap::new(),
            source: None,
            hot: HotReload::default(),
            hot_reload: cfg!(debug_assertions),
            texture_files: BTreeMap::new(),
            sound_files: BTreeMap::new(),
            bound_inputs: Vec::new(),
        };
        c.component::<Transform>("Transform");
        c.component::<Velocity>("Velocity");
        c.component::<Collider>("Collider");
        c.component::<RigidBody>("RigidBody");
        c.component::<Sprite>("Sprite");
        c.component::<Animator>("Animator");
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

    /// Reads a file of any of the five kinds (its header says which). On any error nothing is kept. A file loaded
    /// again replaces what it defined before; two files may not define the same name.
    pub fn load_str(&mut self, file: &str, text: &str) -> Result<(), ParseError> {
        let doc = Doc::parse(file, text, KINDS)?;
        match doc.kind.as_str() {
            "clips" => self.load_clips(&doc),
            "inputmap" => self.load_inputmap(&doc),
            "materials" => self.load_materials(&doc),
            _ => self.load_world(&doc),
        }
    }

    fn load_world(&mut self, doc: &Doc) -> Result<(), ParseError> {
        let is_scene = doc.kind == "scene";
        let mut prefabs: Vec<(Tok, EntityDef)> = Vec::new();
        let mut entities = Vec::new();
        for (head, body) in doc.blocks()? {
            let word = &head.toks[0];
            match word.text.as_str() {
                "prefab" => {
                    expect_words(head, 2, "prefab NAME")?;
                    let def = self.parse_entity(&head.toks[1].text, body)?;
                    self.check(&def)?;
                    prefabs.push((head.toks[1].clone(), def));
                }
                "entity" if is_scene => {
                    if head.toks.len() > 2 {
                        expect_words(head, 2, "entity NAME")?;
                    }
                    let def = self.parse_entity(head.toks.get(1).map_or("", |t| t.text.as_str()), body)?;
                    self.check(&def)?;
                    entities.push(def);
                }
                "spawn" if is_scene => {
                    if let Some(extra) = body.first() {
                        let message = "a spawn line takes no indented lines under it";
                        let fix =
                            "change the instance with settings like Sprite.color=#FF0000, or use an `entity` block";
                        return Err(extra.toks[0].error(message, fix));
                    }
                    let Some(name) = head.toks.get(1) else {
                        return Err(word.error("`spawn` needs the prefab to make", "write `spawn PREFAB at=x,y`"));
                    };
                    let local = prefabs.iter().find(|(n, _)| n.text == name.text).map(|(_, d)| d);
                    let Some(prefab) = local.or_else(|| self.prefabs.get(&name.text)) else {
                        let all = prefabs.iter().map(|(n, _)| n.text.as_str()).chain(self.prefabs.keys());
                        return Err(name.error(format!("no prefab named '{}'", name.text), one_of(&name.text, all)));
                    };
                    let def = with_overrides(&name.text, prefab, &Pair::parse_all(&head.toks[2..])?)?;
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
        self.prefabs.commit(prefabs, "prefab")?;
        if is_scene {
            self.scenes.insert(stem(&doc.file), entities);
        }
        Ok(())
    }

    fn parse_entity(&self, name: &str, body: &[Line]) -> Result<EntityDef, ParseError> {
        let mut specs: Vec<Spec> = Vec::new();
        for line in body {
            let word = &line.toks[0];
            if !self.loaders.iter().any(|(n, _)| *n == word.text) {
                return Err(self.unknown_component(word));
            }
            if specs.iter().any(|s| s.name.text == word.text) {
                return Err(
                    word.error(format!("{} is listed twice for this entity", word.text), "keep one line per component")
                );
            }
            specs.push(Spec { name: word.clone(), pairs: Pair::parse_all(&line.toks[1..])? });
        }
        Ok(EntityDef { name: name.to_owned(), specs, from: None })
    }

    fn unknown_component(&self, word: &Tok) -> ParseError {
        word.error(
            format!("unknown component '{}'", word.text),
            one_of(&word.text, self.loaders.iter().map(|(n, _)| n.as_str())),
        )
    }

    fn load_materials(&mut self, doc: &Doc) -> Result<(), ParseError> {
        let mut out = Vec::new();
        for (head, body) in doc.blocks()? {
            let (name, rest) = directive(head, body, "material", false)?;
            let pairs = Pair::parse_all(rest)?;
            let mut f = Fields::new("material", &head.toks[0], &pairs);
            let material = Material {
                friction: f.opt_num("friction", 0.0, 10.0)?,
                restitution: f.opt_num("restitution", 0.0, 1.0)?,
                damping: f.opt_num("damping", 0.0, 100.0)?,
            };
            f.finish()?;
            out.push((name.clone(), material));
        }
        self.materials.commit(out, "material")
    }

    fn load_inputmap(&mut self, doc: &Doc) -> Result<(), ParseError> {
        let mut actions: Vec<(Tok, Vec<Source>)> = Vec::new();
        for (head, body) in doc.blocks()? {
            let (name, words) = directive(head, body, "action", false)?;
            if words.is_empty() {
                let message = format!("action '{}' has no keys", name.text);
                return Err(name.error(
                    message,
                    "list its keys after the name, like `action jump space w up` (gamepad: `pad:south`, `pad:leftx-`)",
                ));
            }
            let keys = words.iter().map(source_of).collect::<Result<Vec<_>, _>>()?;
            if let Some((first, _)) = actions.iter().find(|(n, _)| n.text == name.text) {
                let message = format!("action '{}' is already defined on line {}", name.text, first.line);
                return Err(name.error(message, "list all its keys on one line"));
            }
            actions.push((name.clone(), keys));
        }
        self.inputmaps.insert(stem(&doc.file), actions.into_iter().map(|(n, k)| (n.text, k)).collect());
        Ok(())
    }

    fn load_clips(&mut self, doc: &Doc) -> Result<(), ParseError> {
        let mut out = Vec::new();
        for (head, body) in doc.blocks()? {
            let (name, rest) = directive(head, body, "animator", true)?;
            let pairs = Pair::parse_all(rest)?;
            let mut f = Fields::new("animator", &head.toks[0], &pairs);
            let columns = f.get("columns", 1)?;
            let (frame_w, frame_h) = f.get("frame", (16, 16))?;
            let (origin_x, origin_y) = f.get("origin", (0, 0))?;
            f.finish()?;
            if columns < 1 || frame_w < 1 || frame_h < 1 {
                let at = pairs.first().map_or(&head.toks[0], |p| &p.key);
                return Err(at.error("columns and frame sizes must be at least 1", "write columns=8 frame=16,16"));
            }
            let mut clips = Clips::new();
            for line in body {
                let clip = parse_clip(line)?;
                if clips.iter().any(|c| c.name == clip.name) {
                    return Err(
                        line.toks[1].error(format!("clip '{}' is defined twice", clip.name), "rename one of them")
                    );
                }
                clips.push(clip);
            }
            out.push((name.clone(), AnimatorDef { columns, frame_w, frame_h, origin_x, origin_y, clips }));
        }
        self.animators.commit(out, "animator")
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
        if let Some(from) = &def.from {
            world.insert(e, from.clone());
        }
        for spec in &def.specs {
            if let Err(err) = self.apply_spec(world, e, spec) {
                world.destroy(e);
                return Err(err);
            }
        }
        Ok(e)
    }

    /// Builds one component line and puts it on `e` (replacing the component it already has).
    fn apply_spec(&self, world: &mut World, e: Entity, spec: &Spec) -> Result<(), ParseError> {
        let Some((_, load)) = self.loaders.iter().find(|(n, _)| *n == spec.name.text) else {
            return Err(self.unknown_component(&spec.name));
        };
        let mut fields = Fields::new(&spec.name.text, &spec.name, &spec.pairs);
        load(&mut fields, self, world, e)
    }

    /// Creates every entity of the scene loaded from `<name>.scene`, in file order. On error nothing is left behind.
    pub fn spawn_scene(&self, world: &mut World, name: &str) -> Result<Vec<Entity>, ParseError> {
        let Some(defs) = self.scenes.get(name) else {
            return Err(unknown("scene", name, self.scenes.keys().map(String::as_str)));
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
        let Some(prefab) = self.prefabs.get(name) else { return Err(unknown("prefab", name, self.prefabs.keys())) };
        let pairs: Vec<Pair> =
            changes.iter().map(|(k, v)| Pair { key: Tok::synthetic(k), val: Tok::synthetic(v) }).collect();
        self.spawn(world, &with_overrides(name, prefab, &pairs)?)
    }

    /// Binds every action of the input map loaded from `<name>.inputmap` (a later call rebinds).
    pub fn bind_inputs(&mut self, input: &mut Input, name: &str) -> Result<(), ParseError> {
        let Some(actions) = self.inputmaps.get(name) else {
            return Err(unknown("input map", name, self.inputmaps.keys().map(String::as_str)));
        };
        actions.iter().for_each(|(action, sources)| input.bind_sources(action, sources));
        if !self.bound_inputs.iter().any(|n| n == name) {
            self.bound_inputs.push(name.to_owned()); // a reload of its file rebinds it
        }
        Ok(())
    }

    // ───────────────────────── loose files and hot reload ─────────────────────────

    /// Where [`load_file`](Content::load_file), [`load_texture`](Content::load_texture) and
    /// [`load_sound`](Content::load_sound) read from.
    pub fn set_source(&mut self, source: impl AssetSource + 'static) {
        self.source = Some(Box::new(source));
    }

    fn source(&self) -> Result<&dyn AssetSource, ParseError> {
        self.source.as_deref().ok_or_else(|| {
            ParseError::whole(
                "content",
                "has no source of files",
                "call content.set_source(DirSource::new(\"data\")) first",
            )
        })
    }

    /// Reads `name` from the source and loads it as [`load_str`](Content::load_str) does, then watches it for edits.
    pub fn load_file(&mut self, name: &str) -> Result<(), ParseError> {
        let text = self.source()?.read_text(name)?;
        self.load_str(name, &text)?;
        self.watch(name);
        Ok(())
    }

    /// The text of a file from the source: a map or other data the game reads itself. [`watch`](Content::watch) it to
    /// hear about edits in [`Reload::other`].
    pub fn read_text(&self, name: &str) -> Result<String, ParseError> {
        self.source()?.read_text(name)
    }

    /// Watches a file for edits without loading it: [`poll`](Content::poll) lists it in `Reload::other` when it
    /// changes, for the game to handle (an ASCII map, say).
    pub fn watch(&mut self, name: &str) {
        if let Some(source) = &self.source {
            self.hot.watch(source.as_ref(), name);
        }
    }

    /// Reads a PNG from the source, uploads it, and registers it as texture `name` for `Sprite texture=NAME`.
    /// An edit to the file later replaces the pixels of the same texture, so every sprite using it changes at once.
    pub fn load_texture(&mut self, e: &mut Engine, name: &str, file: &str) -> Result<TextureId, ParseError> {
        let img = decode(file, &self.source()?.read(file)?)?;
        let id = e.add_texture(&img);
        if id == 0 {
            return Err(ParseError::whole(
                file,
                "could not be uploaded as a texture",
                "is it larger than the renderer allows?",
            ));
        }
        self.textures.insert(name.to_owned(), id);
        self.texture_files.insert(file.to_owned(), id);
        self.watch(file);
        Ok(id)
    }

    /// Reads a WAV file from the source and adds it to `engine.audio` as sound `name`. An edit to the file later
    /// replaces the sound under the same [`SoundId`]: the next `play` uses the new one.
    ///
    /// # Errors
    /// The file is not in the source, or is not a WAV Prism reads ([`crate::audio::Sound::decode_wav`] says what is
    /// wrong).
    pub fn load_sound(&mut self, e: &mut Engine, name: &str, file: &str) -> Result<SoundId, ParseError> {
        let id = e.audio.add_wav(name, file, &self.source()?.read(file)?)?;
        self.sound_files.insert(file.to_owned(), name.to_owned());
        self.watch(file);
        Ok(id)
    }

    /// Call once per frame from `Scene::on_update` (never from a fixed update: the simulation does not read files).
    /// At most four times a second, and only when [`hot_reload`](Content::hot_reload) is on, it checks the watched
    /// files and applies the ones that changed. Cheap when nothing changed.
    pub fn poll(&mut self, e: &mut Engine) -> Reload {
        if !self.hot_reload {
            return Reload::default();
        }
        let Some(source) = self.source.take() else { return Reload::default() };
        let changed = self.hot.poll(source.as_ref(), Instant::now());
        let out = self.reload_files(e, source.as_ref(), changed);
        self.source = Some(source);
        out
    }

    /// Like [`poll`](Content::poll) but right now, whatever [`hot_reload`](Content::hot_reload) says (a "reload" key, tests).
    pub fn reload_now(&mut self, e: &mut Engine) -> Reload {
        let Some(source) = self.source.take() else { return Reload::default() };
        let changed = self.hot.changed(source.as_ref());
        let out = self.reload_files(e, source.as_ref(), changed);
        self.source = Some(source);
        out
    }

    fn reload_files(&mut self, e: &mut Engine, source: &dyn AssetSource, names: Vec<String>) -> Reload {
        let mut out = Reload::default();
        for name in names {
            let result = if let Some(&id) = self.texture_files.get(&name) {
                reload_texture(e, source, &name, id)
            } else if let Some(sound) = self.sound_files.get(&name) {
                reload_sound(e, source, &name, sound)
            } else if name.rsplit_once('.').is_some_and(|(_, ext)| FILE_EXTENSIONS.contains(&ext)) {
                self.reload_text(e, source, &name)
            } else {
                out.other.push(name);
                continue;
            };
            match result {
                Ok(()) => out.reloaded.push(name),
                Err(err) => {
                    eprintln!("{err}");
                    out.errors.push(err);
                }
            }
        }
        out
    }

    /// Loads the new text. Nothing is spawned or moved: prefab instances already in the world get the components whose
    /// line changed (not `Transform` or `Velocity`, which hold the game's state), and a rebound input map takes effect.
    fn reload_text(&mut self, e: &mut Engine, source: &dyn AssetSource, name: &str) -> Result<(), ParseError> {
        let text = source.read_text(name)?;
        let before: Vec<(String, EntityDef)> =
            self.prefabs.0.iter().map(|(k, (_, d))| (k.clone(), d.clone())).collect();
        self.load_str(name, &text)?;
        let mut first_error = None;
        for (prefab, old) in before {
            let Some(new) = self.prefabs.get(&prefab).filter(|new| **new != old) else { continue };
            let mut live = Vec::new();
            e.world.each_ref::<&PrefabRef>(|ent, r| {
                if r.prefab == prefab {
                    live.push((ent, r.clone()));
                }
            });
            for (ent, r) in live {
                if let Err(err) = self.refresh_instance(&mut e.world, ent, &r, &old, new) {
                    first_error.get_or_insert(err);
                }
            }
        }
        let stem = stem(name);
        if name.ends_with(".inputmap") && self.bound_inputs.contains(&stem) {
            self.bind_inputs(&mut e.input, &stem)?;
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Re-applies, to one live instance, the component lines the new prefab changed.
    fn refresh_instance(
        &self,
        world: &mut World,
        ent: Entity,
        r: &PrefabRef,
        old: &EntityDef,
        new: &EntityDef,
    ) -> Result<(), ParseError> {
        let old = with_overrides(&r.prefab, old, &r.changes)?;
        let new = with_overrides(&r.prefab, new, &r.changes)?;
        for spec in &new.specs {
            let state = matches!(spec.name.text.as_str(), "Transform" | "Velocity");
            if !state && !old.specs.contains(spec) {
                self.apply_spec(world, ent, spec)?;
            }
        }
        Ok(())
    }

    pub fn animator(&self, name: &str) -> Option<&AnimatorDef> {
        self.animators.get(name)
    }

    pub fn material(&self, name: &str) -> Option<&Material> {
        self.materials.get(name)
    }

    pub fn scene_names(&self) -> impl Iterator<Item = &str> {
        self.scenes.keys().map(String::as_str)
    }

    pub fn prefab_names(&self) -> impl Iterator<Item = &str> {
        self.prefabs.keys()
    }
}

/// The file extensions [`Content::load_file`] data goes by; a change to one of these is applied by a reload.
const FILE_EXTENSIONS: &[&str] = &["scene", "prefab", "clips", "inputmap", "materials"];

fn decode(file: &str, bytes: &[u8]) -> Result<Image, ParseError> {
    Image::decode_png(bytes)
        .map_err(|err| ParseError::whole(file, format!("is not a readable PNG: {err}"), "save it as a PNG again"))
}

fn reload_texture(e: &mut Engine, source: &dyn AssetSource, file: &str, id: TextureId) -> Result<(), ParseError> {
    let img = decode(file, &source.read(file)?)?;
    if e.renderer.update_texture(id, &img) {
        Ok(())
    } else {
        Err(ParseError::whole(file, "its texture no longer exists in the renderer", "restart the game"))
    }
}

fn reload_sound(e: &mut Engine, source: &dyn AssetSource, file: &str, sound: &str) -> Result<(), ParseError> {
    e.audio.add_wav(sound, file, &source.read(file)?).map(|_| ())
}

/// One word of an `action` line: a key (`space`) or a gamepad source (`pad:south`, `pad:leftx-`, `pad:rt`).
fn source_of(t: &Tok) -> Result<Source, ParseError> {
    let lower = t.text.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("pad:") else {
        return Key::from_name(&t.text)
            .map(Source::Key)
            .ok_or_else(|| t.error(format!("'{}' is not a key name", t.text), Key::name_hint(&t.text)));
    };
    let (name, sign) = match rest.as_bytes().last() {
        Some(b'-') => (&rest[..rest.len() - 1], Some(true)),
        Some(b'+') => (&rest[..rest.len() - 1], Some(false)),
        _ => (rest, None),
    };
    if sign.is_none()
        && let Some(button) = PadButton::from_name(name)
    {
        return Ok(Source::Pad(button));
    }
    let Some(axis) = PadAxis::from_name(name) else {
        let fix = match sign {
            None => button_hint(name),
            Some(_) => axis_hint(name),
        };
        return Err(t.error(format!("'{}' is not a gamepad button or axis", t.text), fix));
    };
    match (axis.stick(), sign) {
        (Some(_), None) => Err(t.error(
            format!("'{}' needs a direction", t.text),
            format!("a stick goes two ways: write `pad:{0}-` for one and `pad:{0}+` for the other", axis.name()),
        )),
        (None, Some(true)) => Err(t.error(
            format!("'{}' is a trigger and only goes one way", t.text),
            format!("write `pad:{}` (a trigger has no negative side)", axis.name()),
        )),
        (_, sign) => Ok(Source::PadAxis { axis, negative: sign == Some(true) }),
    }
}

fn unknown<'a>(what: &str, name: &str, known: impl IntoIterator<Item = &'a str>) -> ParseError {
    ParseError::whole(name, format!("no {what} named '{name}'"), one_of(name, known))
}

/// `levels/arena.scene` is the scene `arena`.
fn stem(file: &str) -> String {
    let base = file.rsplit(['/', '\\']).next().unwrap_or(file);
    base.split('.').next().unwrap_or(base).to_owned()
}

/// A left-margin line `keyword NAME settings...`: returns the name and the words after it. `body_ok` says whether
/// indented lines may follow.
fn directive<'a>(
    head: &'a Line,
    body: &[Line],
    keyword: &str,
    body_ok: bool,
) -> Result<(&'a Tok, &'a [Tok]), ParseError> {
    let word = &head.toks[0];
    if word.text != keyword {
        let message = format!("'{}' is not allowed at the left margin of this file", word.text);
        return Err(word.error(message, format!("start each line with `{keyword}`")));
    }
    if let Some(extra) = body.first().filter(|_| !body_ok) {
        let message = format!("a `{keyword}` line takes no indented lines under it");
        return Err(extra.toks[0].error(message, "put everything on the one line"));
    }
    let Some(name) = head.toks.get(1) else {
        return Err(word.error(format!("`{keyword}` needs a name"), format!("write `{keyword} NAME ...`")));
    };
    Ok((name, &head.toks[2..]))
}

/// `clip NAME FIRST..LAST fps=F loop=B` (or a single frame `clip NAME 3`).
fn parse_clip(line: &Line) -> Result<AnimClip, ParseError> {
    expect_clip_shape(line)?;
    let (name, frames) = (&line.toks[1], &line.toks[2]);
    let bad = || {
        frames.error(
            format!("'{}' is not a frame range", frames.text),
            "write FIRST..LAST (like 0..3) or one frame number",
        )
    };
    let (first, last) = match frames.text.split_once("..") {
        Some((a, b)) => (a.parse::<i32>().map_err(|_| bad())?, b.parse::<i32>().map_err(|_| bad())?),
        None => {
            let n = frames.text.parse::<i32>().map_err(|_| bad())?;
            (n, n)
        }
    };
    if first < 0 || last < first {
        let message = format!("frames {first}..{last} must count up from 0 or more");
        return Err(frames.error(message, "the first frame comes first, as in 0..3"));
    }
    let pairs = Pair::parse_all(&line.toks[3..])?;
    let mut f = Fields::new("clip", &line.toks[0], &pairs);
    let fps = f.num("fps", 10.0, 0.1, 240.0)?;
    let looping = f.get("loop", true)?;
    f.finish()?;
    Ok(AnimClip::new(&name.text, first, last, fps, looping))
}

fn expect_clip_shape(line: &Line) -> Result<(), ParseError> {
    let word = &line.toks[0];
    if word.text != "clip" {
        let message = format!("'{}' is not allowed under an animator", word.text);
        return Err(word.error(message, "write `clip NAME FIRST..LAST fps=12`"));
    }
    if line.toks.len() < 3 {
        return Err(
            line.toks[line.toks.len() - 1].error("a clip needs a name and its frames", "write `clip run 8..13 fps=12`")
        );
    }
    Ok(())
}

/// A copy of `prefab` with the changes of a `spawn` line applied: `name=`, `at=` and `Component.setting=value`.
fn with_overrides(name: &str, prefab: &EntityDef, changes: &[Pair]) -> Result<EntityDef, ParseError> {
    let mut def = prefab.clone();
    def.from = Some(PrefabRef { prefab: name.to_owned(), changes: changes.to_vec() });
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
    fn load(f: &mut Fields, c: &Content) -> Result<Self, ParseError> {
        let kinds = [("dynamic", BodyType::Dynamic), ("static", BodyType::Static), ("kinematic", BodyType::Kinematic)];
        let mut b = match f.choice("type", &kinds, BodyType::Dynamic)? {
            BodyType::Dynamic => RigidBody::dynamic(1.0),
            BodyType::Static => RigidBody::fixed(RigidBody::default().friction),
            BodyType::Kinematic => RigidBody::kinematic(),
        };
        if let Some(name) = f.word("material") {
            let Some(m) = c.materials.get(&name.text) else {
                return Err(
                    name.error(format!("no material named '{}'", name.text), one_of(&name.text, c.materials.keys()))
                );
            };
            b.friction = m.friction.unwrap_or(b.friction);
            b.restitution = m.restitution.unwrap_or(b.restitution);
            b.linear_damping = m.damping.unwrap_or(b.linear_damping);
        }
        b.mass = f.get("mass", b.mass)?;
        b.gravity_scale = f.get("gravity_scale", b.gravity_scale)?;
        b.friction = f.num("friction", b.friction, 0.0, 10.0)?;
        b.restitution = f.num("restitution", b.restitution, 0.0, 1.0)?;
        b.linear_damping = f.num("damping", b.linear_damping, 0.0, 100.0)?;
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

impl Load for Animator {
    fn load(f: &mut Fields, c: &Content) -> Result<Self, ParseError> {
        let name: String = f.require("def")?;
        let Some(def) = c.animators.get(&name) else {
            return Err(f.error_at("def", format!("no animator named '{name}'"), one_of(&name, c.animators.keys())));
        };
        let mut animator = def.to_animator();
        if let Some(clip) = f.opt::<String>("play")? {
            if !animator.clips.iter().any(|x| x.name == clip) {
                let names = animator.clips.iter().map(|x| x.name.as_str());
                return Err(f.error_at(
                    "play",
                    format!("animator '{name}' has no clip '{clip}'"),
                    one_of(&clip, names),
                ));
            }
            animator.play(&clip);
        }
        Ok(animator)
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
        // A Windows checkout may have turned the page's line ends into CRLF (`.gitattributes` asks for LF, but a copy
        // of the page may not have come through git): the fences below are matched on LF.
        let page = include_str!("../../../docs/DATA_FORMATS.md").replace("\r\n", "\n");
        let mut c = Content::new();
        c.layers = vec![("wall".to_owned(), 1), ("enemy".to_owned(), 2)];
        let mut loaded = 0;
        for (i, block) in page.split("```prism\n").skip(1).enumerate() {
            let text = block.split("```").next().unwrap_or_default();
            let kind = text.split_whitespace().nth(1).unwrap_or("?");
            c.load_str(&format!("DATA_FORMATS.md-block{}.{kind}", i + 1), text).unwrap_or_else(|e| panic!("{e}"));
            loaded += 1;
        }
        assert!(loaded >= 6, "the page shows a scene, prefabs, clips, an input map and materials");
        let mut w = World::new();
        assert_eq!(c.spawn_scene(&mut w, "DATA_FORMATS").unwrap().len(), 3);
        assert!(c.prefab_names().any(|n| n == "crate") && c.prefab_names().any(|n| n == "slider"));
        assert!(c.animator("hero").is_some() && c.material("rubber").is_some());
        c.bind_inputs(&mut Input::default(), "DATA_FORMATS").unwrap();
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

    const CLIPS: &str = "prism clips 1
animator hero columns=8 frame=16,24 origin=4,2
  clip idle 0..3 fps=6
  clip run  8..13 fps=12 loop=true
  clip jump 16 fps=1 loop=false
";

    #[test]
    fn clips_build_animators_that_share_their_clips() {
        let mut c = Content::new();
        c.load_str("hero.clips", CLIPS).unwrap();
        let def = c.animator("hero").unwrap().clone();
        assert_eq!((def.columns, def.frame_w, def.frame_h, def.origin_x, def.origin_y), (8, 16, 24, 4, 2));
        assert_eq!(def.clips[1], AnimClip::new("run", 8, 13, 12.0, true));
        assert_eq!(def.clips[2], AnimClip::new("jump", 16, 16, 1.0, false));
        c.load_str("p.prefab", "prism prefab 1\nprefab hero\n  Sprite size=16,24\n  Animator def=hero play=run\n")
            .unwrap();
        let mut w = World::new();
        let (a, b) = (
            c.spawn_prefab(&mut w, "hero", &[]).unwrap(),
            c.spawn_prefab(&mut w, "hero", &[("Animator.play", "idle")]).unwrap(),
        );
        let (a, b) = (w.get::<Animator>(a).unwrap(), w.get::<Animator>(b).unwrap());
        assert_eq!((a.current_name(), b.current_name()), ("run", "idle"));
        assert!(a.clips == b.clips && a.clips == def.clips, "the clips are shared, not copied per entity");
    }

    #[test]
    fn clip_errors_point_at_the_word() {
        let bad = |body: &str| {
            let mut c = Content::new();
            c.load_str("x.clips", &format!("prism clips 1\nanimator a columns=4\n{body}")).unwrap_err()
        };
        let e = bad("  clip run 3..1 fps=5\n");
        assert_eq!((e.line, e.column), (3, 12));
        assert!(e.message.contains("frames 3..1 must count up"), "{e}");
        let e = bad("  clip run a..b\n");
        assert_eq!((e.line, e.column, e.fix.contains("FIRST..LAST")), (3, 12, true));
        let e = bad("  clip run 0..3 fps=0\n");
        assert!(e.message.contains("fps must be between 0.1 and 240, found '0'"), "{e}");
        let e = bad("  clip run 0..3 fpss=5\n");
        assert_eq!((e.fix.as_str(), e.column), ("did you mean `fps`?", 17));
        let e = bad("  clip run 0..3\n  clip run 4..5\n");
        assert_eq!(e.line, 4);
        assert!(e.message.contains("defined twice"), "{e}");
        let e = bad("  clap run 0..3\n");
        assert!(e.message.contains("'clap' is not allowed under an animator"), "{e}");
        let e = bad("  clip run\n");
        assert!(e.message.contains("needs a name and its frames"), "{e}");
        let mut c = Content::new();
        let e = c.load_str("x.clips", "prism clips 1\nanimator a columns=0\n").unwrap_err();
        assert!(e.message.contains("at least 1"), "{e}");
        c.load_str("x.clips", CLIPS).unwrap();
        let e = c.load_str("y.prefab", "prism prefab 1\nprefab p\n  Animator def=hreo\n").unwrap_err();
        assert_eq!((e.line, e.column, e.fix.as_str()), (3, 16, "did you mean `hero`?"));
        let e = c.load_str("y.prefab", "prism prefab 1\nprefab p\n  Animator def=hero play=runn\n").unwrap_err();
        assert_eq!(e.fix, "did you mean `run`?");
        let e = c.load_str("y.prefab", "prism prefab 1\nprefab p\n  Animator\n").unwrap_err();
        assert_eq!(e.fix, "add def=name to the line");
        let e = c.load_str("z.clips", CLIPS).unwrap_err();
        assert!(e.message.contains("animator 'hero' is already defined in x.clips:2"), "{e}");
    }

    #[test]
    fn input_maps_bind_actions() {
        let mut c = Content::new();
        c.load_str("game.inputmap", "prism inputmap 1\n# movement\naction left a Left\naction jump space W up\n")
            .unwrap();
        let mut i = Input::default();
        c.bind_inputs(&mut i, "game").unwrap();
        i.begin_frame();
        i.set_key(Key::W, true);
        i.set_key(Key::Left, true);
        assert!(i.action_down("jump") && i.action_down("left") && !i.action_down("right"));
        assert_eq!(c.bind_inputs(&mut i, "gmae").unwrap_err().fix, "did you mean `game`?");

        let bad = |text: &str| Content::new().load_str("k.inputmap", &format!("prism inputmap 1\n{text}")).unwrap_err();
        let e = bad("action jump spcae\n");
        assert_eq!((e.line, e.column), (2, 13));
        assert!(e.fix.starts_with("did you mean 'space'? use a letter or digit"), "{e}");
        let e = bad("action jump\n");
        assert!(e.message.contains("action 'jump' has no keys"), "{e}");
        let e = bad("action a x\naction a y\n");
        assert_eq!(e.line, 3);
        let e = bad("bind a x\n");
        assert!(e.message.contains("'bind' is not allowed") && e.fix == "start each line with `action`", "{e}");
        let e = bad("action a x\n  extra\n");
        assert!(e.message.contains("takes no indented lines"), "{e}");
        assert!(bad("action\n").message.contains("needs a name"));
    }

    #[test]
    fn input_maps_take_gamepad_buttons_sticks_and_triggers() {
        use crate::gamepad::{PadAxis, PadButton};
        let mut c = Content::new();
        let text = "prism inputmap 1\naction jump space pad:south pad:A\naction left a pad:leftx- pad:dpadleft\n\
                    action right d pad:leftx+ pad:DPadRight\naction fire pad:rt pad:rb\n";
        c.load_str("game.inputmap", text).unwrap();
        let mut i = Input::default();
        c.bind_inputs(&mut i, "game").unwrap();
        i.set_pad_button(0, PadButton::South, true);
        assert!(i.action_down("jump") && i.action_pressed("jump"));
        i.set_pad_axis(0, PadAxis::LeftX, -1.0);
        assert!(i.action_down("left") && !i.action_down("right"));
        assert!((i.axis("left", "right") + 1.0).abs() < 1e-6);
        i.set_pad_axis(1, PadAxis::RightTrigger, 0.9);
        assert!(i.action_down("fire"));
        i.set_key(Key::D, true);
        assert!(i.action_down("right"), "keys and pad sources of one action work together");

        let bad = |word: &str| {
            Content::new().load_str("k.inputmap", &format!("prism inputmap 1\naction a {word}\n")).unwrap_err()
        };
        let e = bad("pad:sout");
        assert_eq!((e.line, e.column), (2, 10));
        assert!(e.message.contains("'pad:sout' is not a gamepad button or axis"), "{e}");
        assert!(e.fix.starts_with("did you mean 'south'?"), "{e}");
        let e = bad("pad:leftxx-");
        assert!(e.fix.contains("did you mean 'leftx'?"), "{e}");
        let e = bad("pad:leftx");
        assert!(
            e.message.contains("needs a direction") && e.fix.contains("pad:leftx-") && e.fix.contains("pad:leftx+"),
            "{e}"
        );
        let e = bad("pad:rt-");
        assert!(e.message.contains("trigger") && e.fix.contains("pad:rt"), "{e}");
        assert!(bad("pad:south+").message.contains("not a gamepad button or axis"), "a button has no direction");
        assert!(bad("pad:").message.contains("'pad:'"));
        // a plain word that is a pad name but not a key is still a key error
        assert!(bad("south").message.contains("is not a key name"));
        assert!(Content::new().load_str("k.inputmap", "prism inputmap 1\naction a pad:rt+ pad:lt\n").is_ok());
    }

    #[test]
    fn materials_set_friction_and_bounce_by_name() {
        let mut c = Content::new();
        c.load_str(
            "m.materials",
            "prism materials 1\nmaterial ice friction=0.02\nmaterial rubber friction=0.9 restitution=0.8 damping=1\n",
        )
        .unwrap();
        assert_eq!(c.material("ice"), Some(&Material { friction: Some(0.02), restitution: None, damping: None }));
        let spawn = |c: &mut Content, line: &str| {
            let mut w = World::new();
            c.load_str("s.scene", &format!("prism scene 1\nentity e\n  RigidBody {line}\n"))
                .unwrap_or_else(|e| panic!("{e}"));
            let e = c.spawn_scene(&mut w, "s").unwrap()[0];
            *w.get::<RigidBody>(e).unwrap()
        };
        let b = spawn(&mut c, "material=rubber");
        assert_eq!((b.friction, b.restitution, b.linear_damping), (0.9, 0.8, 1.0));
        let b = spawn(&mut c, "material=ice restitution=0.5");
        assert_eq!((b.friction, b.restitution), (0.02, 0.5), "a setting on the line wins over the material");
        let b = spawn(&mut c, "type=static material=ice");
        assert_eq!((b.body_type, b.friction, b.mass), (BodyType::Static, 0.02, 0.0));
        let b = spawn(&mut c, "");
        assert_eq!((b.friction, b.restitution), (0.4, 0.0), "no material: the body's own values");

        let e = c.load_str("s.scene", "prism scene 1\nentity e\n  RigidBody material=ise\n").unwrap_err();
        assert_eq!((e.line, e.column), (3, 22));
        let e = Content::new().load_str("s.scene", "prism scene 1\nentity e\n  RigidBody friction=-1\n").unwrap_err();
        assert!(e.message.contains("friction must be between 0 and 10, found '-1'"), "{e}");
        let bad =
            |text: &str| Content::new().load_str("m.materials", &format!("prism materials 1\n{text}")).unwrap_err();
        assert!(bad("material x restitution=2\n").message.contains("restitution must be between 0 and 1"));
        assert_eq!(bad("material x frction=1\n").fix, "did you mean `friction`?");
        assert!(bad("material\n").message.contains("needs a name"));
        assert!(bad("material a\nmaterial a\n").message.contains("defined twice"));
    }

    // ───────── loose files and hot reload ─────────

    use crate::assets::{DirSource, MemorySource, Stamp};
    use crate::audio::Sound;
    use crate::engine::EngineConfig;
    use crate::image::Image;
    use crate::renderer::Backend;
    use std::{cell::RefCell, rc::Rc};

    /// A set of in-memory files the test can keep editing after `Content` has taken a handle.
    #[derive(Clone, Default)]
    struct Files(Rc<RefCell<MemorySource>>);

    impl Files {
        fn put(&self, name: &str, bytes: impl Into<Vec<u8>>) {
            self.0.borrow_mut().insert(name, bytes);
        }
    }

    impl AssetSource for Files {
        fn read(&self, name: &str) -> Result<Vec<u8>, ParseError> {
            self.0.borrow().read(name)
        }
        fn stamp(&self, name: &str) -> Option<Stamp> {
            self.0.borrow().stamp(name)
        }
    }

    fn soft_engine() -> Engine {
        let clear_color = Color::new(0.0, 0.0, 0.0, 1.0);
        let cfg = EngineConfig {
            backend: Backend::Software,
            width: 64,
            height: 36,
            vsync: false,
            clear_color,
            ..EngineConfig::default()
        };
        Engine::new(cfg).unwrap()
    }

    const HERO: &str = "prism prefab 1
prefab hero
  Transform position=0,0
  Sprite size=10,10 color=#FF0000
  Lifetime seconds=50
";
    const LEVEL: &str = "prism scene 1
spawn hero name=a at=10,20
spawn hero name=b at=30,40 Sprite.color=#0000FF
";

    #[test]
    fn an_edited_prefab_updates_live_instances_but_not_their_state() {
        let files = Files::default();
        files.put("hero.prefab", HERO);
        files.put("level.scene", LEVEL);
        let (mut e, mut c) = (soft_engine(), Content::new());
        c.set_source(files.clone());
        c.load_file("hero.prefab").unwrap();
        c.load_file("level.scene").unwrap();
        let made = c.spawn_scene(&mut e.world, "level").unwrap();
        let (a, b) = (made[0], made[1]);
        e.world.get_mut::<Transform>(a).unwrap().position = vec2(99.0, 98.0); // the game moved it
        e.world.get_mut::<Lifetime>(a).unwrap().remaining = 7.0; // ... and ticked it down

        files.put("hero.prefab", HERO.replace("#FF0000", "#00FF00").replace("size=10,10", "size=12,12"));
        let r = c.reload_now(&mut e);
        assert_eq!(
            (r.reloaded.as_slice(), r.errors.len(), r.other.len()),
            (["hero.prefab".to_owned()].as_slice(), 0, 0)
        );
        let sprite =
            |e: &Engine, ent| (e.world.get::<Sprite>(ent).unwrap().color, e.world.get::<Sprite>(ent).unwrap().size);
        assert_eq!(sprite(&e, a), (Color::from_hex(0x00FF00), vec2(12.0, 12.0)), "the changed line is applied");
        assert_eq!(e.world.get::<Transform>(a).unwrap().position, vec2(99.0, 98.0), "where it is stays");
        assert_eq!(e.world.get::<Lifetime>(a).unwrap().remaining, 7.0, "a line that did not change is not re-applied");
        assert_eq!(
            sprite(&e, b),
            (Color::from_hex(0x0000FF), vec2(12.0, 12.0)),
            "a spawn line's own change still wins"
        );
        assert!(c.reload_now(&mut e).reloaded.is_empty(), "nothing changed since");

        // New spawns use the new prefab too.
        let c2 = c.spawn_prefab(&mut e.world, "hero", &[]).unwrap();
        assert_eq!(sprite(&e, c2).1, vec2(12.0, 12.0));
    }

    #[test]
    fn a_bad_edit_is_reported_and_changes_nothing() {
        let files = Files::default();
        files.put("hero.prefab", HERO);
        files.put("level.scene", LEVEL);
        let (mut e, mut c) = (soft_engine(), Content::new());
        c.set_source(files.clone());
        ["hero.prefab", "level.scene"].iter().for_each(|f| c.load_file(f).unwrap());
        let a = c.spawn_scene(&mut e.world, "level").unwrap()[0];

        files.put("hero.prefab", HERO.replace("color=#FF0000", "colour=#00FF00"));
        let r = c.reload_now(&mut e);
        assert!(r.reloaded.is_empty() && r.errors.len() == 1, "{r:?}");
        assert!(r.errors[0].to_string().starts_with("hero.prefab:4:"), "{}", r.errors[0]);
        assert_eq!(e.world.get::<Sprite>(a).unwrap().color, Color::from_hex(0xFF0000), "the old look stays");
        let again = c.spawn_prefab(&mut e.world, "hero", &[]).unwrap();
        assert_eq!(e.world.get::<Sprite>(again).unwrap().color, Color::from_hex(0xFF0000), "so does the old prefab");

        files.put("hero.prefab", HERO.replace("#FF0000", "#00FF00"));
        assert_eq!(c.reload_now(&mut e).reloaded, ["hero.prefab"], "the fix is picked up");
        assert_eq!(e.world.get::<Sprite>(a).unwrap().color, Color::from_hex(0x00FF00));

        files.put("hero.prefab", "no header here\n");
        files.put("other.map", "x");
        c.watch("other.map");
        files.put("other.map", "y");
        let r = c.reload_now(&mut e);
        assert_eq!((r.errors.len(), r.other.as_slice()), (1, ["other.map".to_owned()].as_slice()), "{r:?}");
    }

    #[test]
    fn an_edited_picture_changes_the_pixels_of_the_same_texture() {
        let png = |rgba| Image::new(8, 8, rgba).encode_png().unwrap();
        let files = Files::default();
        files.put("art/hero.png", png(0xFF00_00FF));
        files.put("level.scene", "prism scene 1\nentity hero\n  Transform\n  Sprite texture=hero size=20,20\n");
        let (mut e, mut c) = (soft_engine(), Content::new());
        c.set_source(files.clone());
        let id = c.load_texture(&mut e, "hero", "art/hero.png").unwrap();
        c.load_file("level.scene").unwrap();
        c.spawn_scene(&mut e.world, "level").unwrap();
        let centre = |e: &mut Engine| {
            e.step(0.0);
            e.capture_frame().unwrap().get_pixel(32, 18)
        };
        assert_eq!(centre(&mut e), 0xFF00_00FF);

        files.put("art/hero.png", png(0x00FF_00FF));
        let r = c.reload_now(&mut e);
        assert_eq!(r.reloaded, ["art/hero.png"]);
        assert_eq!(centre(&mut e), 0x00FF_00FF, "the sprite that uses it changed with no other step");
        assert_ne!(c.load_texture(&mut e, "hero", "art/hero.png").unwrap(), id, "a second load is a second texture");

        files.put("art/hero.png", "not a picture");
        let r = c.reload_now(&mut e);
        assert!(r.errors[0].message.contains("not a readable PNG"), "{r:?}");
        assert_eq!(centre(&mut e), 0x00FF_00FF, "a broken file leaves the last good picture");
        let e = c.load_texture(&mut soft_engine(), "x", "missing.png").unwrap_err();
        assert!(e.message.contains("not in this set"), "{e}");
    }

    /// `include_bytes!` is how a picture gets into the program: a `MemorySource` of it loads like a loose file.
    #[test]
    fn a_picture_inside_the_program_loads_like_a_loose_one() {
        let mut inside = MemorySource::new();
        inside.insert("art/shot.png", include_bytes!("../../../docs/img/platformer.png"));
        let (mut e, mut c) = (soft_engine(), Content::new());
        c.set_source(inside);
        assert_ne!(c.load_texture(&mut e, "shot", "art/shot.png").unwrap(), 0);
        assert!(c.reload_now(&mut e).reloaded.is_empty(), "bytes inside the program never change");
        assert!(c.load_texture(&mut e, "x", "art/shoot.png").unwrap_err().fix.contains("art/shot.png"));
    }

    #[test]
    fn an_edited_sound_replaces_the_old_one_under_the_same_id_and_a_bad_file_keeps_it() {
        let tone = |level: i16| Sound::from_pcm16(24_000, 1, vec![level; 240]).unwrap().to_wav();
        let files = Files::default();
        files.put("sfx/ding.wav", tone(1000));
        let (mut e, mut c) = (soft_engine(), Content::new());
        c.set_source(files.clone());
        let id = c.load_sound(&mut e, "ding", "sfx/ding.wav").unwrap();
        assert_eq!(e.audio.id("ding"), Some(id));
        assert_eq!(e.audio.sound(id).unwrap().samples()[0], 1000);

        files.put("sfx/ding.wav", tone(2000));
        assert_eq!(c.reload_now(&mut e).reloaded, ["sfx/ding.wav"]);
        assert_eq!(e.audio.sound(id).unwrap().samples()[0], 2000, "the edit is what plays next");
        assert_eq!(c.load_sound(&mut e, "ding", "sfx/ding.wav").unwrap(), id, "loading a name twice reuses its id");

        files.put("sfx/ding.wav", "not a sound");
        let r = c.reload_now(&mut e);
        assert!(r.errors[0].message.contains("not a WAV"), "{r:?}");
        assert_eq!(e.audio.sound(id).unwrap().samples()[0], 2000, "a broken file leaves the last good sound");
        let missing = c.load_sound(&mut e, "x", "sfx/dong.wav").unwrap_err();
        assert!(missing.message.contains("not in this set") && missing.fix.contains("sfx/ding.wav"), "{missing}");
    }

    #[test]
    fn an_edited_input_map_rebinds_the_actions() {
        let files = Files::default();
        files.put("pad.inputmap", "prism inputmap 1\naction jump space\n");
        let (mut e, mut c) = (soft_engine(), Content::new());
        c.set_source(files.clone());
        c.load_file("pad.inputmap").unwrap();
        c.bind_inputs(&mut e.input, "pad").unwrap();
        e.input.set_key(Key::Space, true);
        assert!(e.input.action_down("jump"));

        files.put("pad.inputmap", "prism inputmap 1\naction jump up w\n");
        assert_eq!(c.reload_now(&mut e).reloaded, ["pad.inputmap"]);
        assert!(!e.input.action_down("jump"), "space no longer jumps");
        e.input.set_key(Key::W, true);
        assert!(e.input.action_down("jump"));
    }

    #[test]
    fn polling_obeys_the_switch_and_the_throttle() {
        let files = Files::default();
        files.put("hero.prefab", HERO);
        let (mut e, mut c) = (soft_engine(), Content::new());
        assert!(c.poll(&mut e).reloaded.is_empty() && c.reload_now(&mut e).reloaded.is_empty(), "no source yet");
        assert!(c.load_file("hero.prefab").unwrap_err().message.contains("no source"), "load_file needs a source");
        c.set_source(files.clone());
        c.load_file("hero.prefab").unwrap();
        files.put("hero.prefab", HERO.replace("size=10,10", "size=3,3"));
        c.hot_reload = false;
        assert!(c.poll(&mut e).reloaded.is_empty(), "release builds do not poll");
        c.hot_reload = true;
        assert_eq!(c.poll(&mut e).reloaded, ["hero.prefab"], "the first poll looks");
        files.put("hero.prefab", HERO.replace("size=10,10", "size=4,4"));
        assert!(c.poll(&mut e).reloaded.is_empty(), "the next one, a moment later, does not");
        assert_eq!(c.reload_now(&mut e).reloaded, ["hero.prefab"], "but reload_now always does");
    }

    /// What failed on Windows: the file-system clock ticks about every 15 ms, so an edit made right after the file was
    /// loaded can carry the same modified time, and `#FF0000` to `#123456` has the same size. Time and size alone
    /// cannot see that edit; the contents can.
    #[test]
    fn an_edit_with_the_same_size_in_the_same_clock_tick_is_still_applied() {
        let dir = std::env::temp_dir().join(format!("prism-racy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hero.prefab");
        std::fs::write(&path, HERO).unwrap();
        std::fs::write(dir.join("level.scene"), LEVEL).unwrap();
        let (mut e, mut c) = (soft_engine(), Content::new());
        c.set_source(DirSource::new(&dir));
        ["hero.prefab", "level.scene"].iter().for_each(|f| c.load_file(f).unwrap());
        let a = c.spawn_scene(&mut e.world, "level").unwrap()[0];
        assert!(c.reload_now(&mut e).reloaded.is_empty());

        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        let edited = HERO.replace("#FF0000", "#123456");
        assert_eq!(edited.len(), HERO.len());
        std::fs::write(&path, edited).unwrap();
        std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(modified).unwrap();

        assert_eq!(c.reload_now(&mut e).reloaded, ["hero.prefab"]);
        assert_eq!(e.world.get::<Sprite>(a).unwrap().color, Color::from_hex(0x123456));
        assert!(c.reload_now(&mut e).reloaded.is_empty(), "applied once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The M5 gate in miniature: a real file on a real disk, edited, shows up in under a second.
    #[test]
    fn an_edit_on_disk_shows_up_in_under_a_second() {
        let dir = std::env::temp_dir().join(format!("prism-hot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hero.prefab"), HERO).unwrap();
        std::fs::write(dir.join("level.scene"), LEVEL).unwrap();
        let (mut e, mut c) = (soft_engine(), Content::new());
        c.set_source(DirSource::new(&dir));
        c.hot_reload = true;
        ["hero.prefab", "level.scene"].iter().for_each(|f| c.load_file(f).unwrap());
        let a = c.spawn_scene(&mut e.world, "level").unwrap()[0];
        assert!(c.poll(&mut e).reloaded.is_empty());

        let t0 = Instant::now();
        std::fs::write(dir.join("hero.prefab"), HERO.replace("#FF0000", "#123456")).unwrap();
        let mut frames = 0;
        while c.poll(&mut e).reloaded.is_empty() {
            frames += 1;
            // The design is a 250 ms poll (measured: about 260 ms). The limit here is looser so a busy CI machine
            // does not fail a test that is there to catch an edit that is never noticed.
            assert!(t0.elapsed().as_secs_f32() < 2.0, "not reloaded after {frames} polls");
            std::thread::sleep(std::time::Duration::from_millis(16)); // a 60 Hz game loop
        }
        let took = t0.elapsed();
        assert_eq!(e.world.get::<Sprite>(a).unwrap().color, Color::from_hex(0x123456));
        eprintln!("edit shown after {took:?} ({frames} frames)");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
