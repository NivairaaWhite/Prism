//! The game: what the box does with the keys, and what a coin does when it is touched. What things look like and
//! where they start is in `data/`, which is compiled into the program; `--data data` reads the folder instead (edits
//! show while the game runs) and `--data game.pak` a pack made with `prism_pack`.

use prism::assets::{AssetSource, DirSource, MemorySource};
use prism::diag::ParseError;
use prism::harness::{CommonOptions, Game, GameCli};
use prism::pak::PakSource;
use prism::prelude::*;

/// A coin. A line that says just `Coin` in a prefab makes an entity one.
#[derive(Clone, Copy, Default)]
struct Coin;
impl_load!(Coin {});

const WALK_SPEED: f32 = 300.0;
const JUMP_SPEED: f32 = 620.0;

/// All of `data/`, inside the program.
const FILES: [(&str, &[u8]); 4] = [
    ("game.prefab", include_bytes!("../data/game.prefab")),
    ("game.inputmap", include_bytes!("../data/game.inputmap")),
    ("game.scene", include_bytes!("../data/game.scene")),
    ("art/player.png", include_bytes!("../data/art/player.png")),
];

fn inside_the_program() -> MemorySource {
    let mut files = MemorySource::new();
    for (name, bytes) in FILES {
        files.insert(name, bytes);
    }
    files
}

pub struct MyGame;

#[derive(Default)]
pub struct Options {
    data: Option<String>,
}

impl Game for MyGame {
    type Options = Options;
    const BINARY: &'static str = "my_game";
    const TITLE: &'static str = "My Game";
    const TAG: &'static str = "my_game";
    const DEFAULT_FRAMES: i32 = 300;

    fn add_options(cli: &mut GameCli<Options>) {
        let help = "read the game's files from a folder (edits show while it runs) or a .pak";
        cli.text("--data", "DIR|FILE.pak", help, |o, data| o.data = Some(data));
    }

    fn make_scene(_: &CommonOptions, opts: &Options) -> Result<Box<dyn Scene>, String> {
        let source: Box<dyn AssetSource> = match opts.data.as_deref() {
            Some(pak) if pak.ends_with(".pak") => Box::new(PakSource::open(pak).map_err(|e| e.to_string())?),
            Some(dir) => Box::new(DirSource::new(dir)),
            None => Box::new(inside_the_program()),
        };
        Ok(Box::new(Playing::new(source)))
    }

    fn summary(e: &Engine, _: &Options) -> String {
        e.scene::<Playing>().map_or_else(String::new, |p| format!("{} coins", p.coins))
    }

    /// A mistake in `data/` stops the game with exit status 2 (and its message), so a script notices.
    fn check(e: &Engine, _: &Options) -> i32 {
        if e.scene::<Playing>().is_some_and(|p| p.failed) { 2 } else { 0 }
    }
}

struct Playing {
    content: Content,
    player: Entity,
    coins: u32,
    failed: bool,
}

impl Playing {
    fn new(source: impl AssetSource + 'static) -> Self {
        let mut content = Content::new();
        content.set_source(source);
        Playing { content, player: NULL_ENTITY, coins: 0, failed: false }
    }

    /// Loads everything and builds the first screen. The picture goes first, because the prefab names it.
    fn start(&mut self, e: &mut Engine) -> Result<(), ParseError> {
        let c = &mut self.content;
        c.component::<Coin>("Coin");
        c.load_texture(e, "player", "art/player.png")?;
        for file in ["game.prefab", "game.inputmap", "game.scene"] {
            c.load_file(file)?; // prefabs before the scene that uses them
        }
        c.spawn_scene(&mut e.world, "game")?;
        c.bind_inputs(&mut e.input, "game")?;
        self.player = e.world.find_by_name("player").unwrap_or(NULL_ENTITY);
        Ok(())
    }
}

impl Scene for Playing {
    fn on_enter(&mut self, e: &mut Engine) {
        if let Err(err) = self.start(e) {
            eprintln!("{err}");
            self.failed = true;
            e.quit();
        }
    }

    fn on_update(&mut self, e: &mut Engine, _dt: f32) {
        self.content.poll(e); // applies edits to the files in `--data DIR`
        let walk = e.input.axis("left", "right");
        let jump = e.input.action_pressed("jump");
        let on_ground = e.world.get::<RigidBody>(self.player).is_some_and(|b| b.on_ground);
        if let Some(v) = e.world.get_mut::<Velocity>(self.player) {
            v.linear.x = WALK_SPEED * walk;
            if on_ground && jump {
                v.linear.y = -JUMP_SPEED;
            }
        }
    }

    fn on_physics_event(&mut self, e: &mut Engine, event: &PhysicsEvent) {
        let PhysicsEvent::Trigger(t) = event else { return };
        if t.entered && t.other == self.player && e.world.has::<Coin>(t.trigger) {
            e.world.destroy(t.trigger);
            self.coins += 1;
        }
    }

    fn on_render(&mut self, e: &mut Engine) {
        e.renderer.draw_text(&format!("COINS {}", self.coins), vec2(16.0, 16.0), Color::WHITE, 3.0);
    }

    /// The score is part of the simulation, so it is part of the state hash.
    fn on_hash(&self, _: &Engine, h: &mut StateHasher) {
        h.add_u32(self.coins);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A headless engine running the game from the files inside the program, one fixed step per `step(0.0)`.
    fn start() -> Engine {
        let cfg =
            EngineConfig { backend: Backend::Software, width: 320, height: 180, vsync: false, ..Default::default() };
        let mut e = Engine::new(cfg).unwrap();
        e.set_scene(Box::new(Playing::new(inside_the_program())));
        e.step(0.0);
        e
    }

    fn coins_left(e: &Engine) -> Vec<Vec2> {
        let mut at = Vec::new();
        e.world.each_ref::<(&Coin, &Transform)>(|_, (_, t)| at.push(t.position));
        at
    }

    /// `cargo test` checks the files in `data/`: a mistake in one fails here with its file, line and fix.
    #[test]
    fn the_files_in_data_make_a_game() {
        let mut e = start();
        for _ in 0..90 {
            e.step(0.0);
        }
        let game = e.scene::<Playing>().unwrap();
        assert!(!game.failed, "see the message above");
        let y = e.world.get::<Transform>(game.player).unwrap().position.y;
        assert!((130.0..160.0).contains(&y), "the box has landed on the ground: y = {y}");
        assert!(!coins_left(&e).is_empty(), "the level has coins");
    }

    #[test]
    fn touching_a_coin_collects_it() {
        let mut e = start();
        let (coin, before) = (coins_left(&e)[0], coins_left(&e).len());
        let player = e.scene::<Playing>().unwrap().player;
        e.world.get_mut::<Transform>(player).unwrap().position = coin;
        for _ in 0..5 {
            e.step(0.0);
        }
        assert_eq!(e.scene::<Playing>().unwrap().coins, 1);
        assert_eq!(coins_left(&e).len(), before - 1);
    }
}
