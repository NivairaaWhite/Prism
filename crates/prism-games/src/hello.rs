//! The smallest useful Prism program: a controllable box on the ground. What it looks like is `data/hello.prefab`,
//! where it starts is `data/hello.scene` and its keys are `data/hello.inputmap`; this file only adds what the box
//! does with them. The `prism_hello` binary runs it; it lives in the library so tests (the allocation counter) can
//! run the same scene.

use prism::assets::{AssetSource, DirSource, MemorySource};
use prism::diag::ParseError;
use prism::harness::{CommonOptions, Game, GameCli};
use prism::pak::PakSource;
use prism::prelude::*;

/// The game's files, in the order they must load (the scene uses the prefabs). They are inside the program, so it
/// runs from anywhere; `--data DIR` reads loose copies instead, which can be edited while it runs.
const FILES: [(&str, &str); 3] = [
    ("hello.prefab", include_str!("../data/hello.prefab")),
    ("hello.inputmap", include_str!("../data/hello.inputmap")),
    ("hello.scene", include_str!("../data/hello.scene")),
];

/// `prism_hello` as a [`Game`], so it has the same command line as the other games (`--headless`, `--frames`,
/// `--shot`, `--report`, `--dump-state`, ...). Headless it runs two seconds (120 frames) unless told otherwise.
pub struct HelloGame;

#[derive(Default)]
pub struct HelloOptions {
    data: Option<String>,
}

impl Game for HelloGame {
    type Options = HelloOptions;
    const BINARY: &'static str = "prism_hello";
    const TITLE: &'static str = "Hello Prism";
    const TAG: &'static str = "hello";
    const DEFAULT_FRAMES: i32 = 120;

    fn add_options(cli: &mut GameCli<HelloOptions>) {
        cli.text(
            "--data",
            "DIR",
            "read the game's files from DIR (and reload them when they change) or from a .pak file",
            |o, dir| {
                o.data = Some(dir);
            },
        );
    }

    fn make_scene(_: &CommonOptions, opts: &HelloOptions) -> Result<Box<dyn Scene>, String> {
        let hello = match &opts.data {
            Some(pak) if pak.ends_with(".pak") => PakSource::open(pak).and_then(|p| Hello::from_source(p, false)),
            Some(dir) => Hello::from_source(DirSource::new(dir), true),
            None => Hello::from_source(embedded(), false),
        };
        hello.map(|h| Box::new(h) as Box<dyn Scene>).map_err(|e| e.to_string())
    }
}

fn embedded() -> MemorySource {
    let mut files = MemorySource::new();
    for (name, text) in FILES {
        files.insert(name, text);
    }
    files
}

pub struct Hello {
    pub player: Entity,
    content: Content,
}

impl Hello {
    /// With the files inside the program.
    pub fn new() -> Self {
        Self::from_source(embedded(), false).expect("the files in data/ are checked by the tests")
    }

    /// With files from `source`. `hot`: watch them and apply edits while the game runs.
    pub fn from_source(source: impl AssetSource + 'static, hot: bool) -> Result<Self, ParseError> {
        let mut content = Content::new();
        content.set_source(source);
        content.hot_reload = hot;
        FILES.iter().try_for_each(|(name, _)| content.load_file(name))?;
        Ok(Hello { player: NULL_ENTITY, content })
    }
}

impl Default for Hello {
    fn default() -> Self {
        Self::new()
    }
}

impl Scene for Hello {
    fn on_enter(&mut self, e: &mut Engine) {
        let checked = "the files were loaded when the scene was made";
        self.content.spawn_scene(&mut e.world, "hello").expect(checked);
        self.content.bind_inputs(&mut e.input, "hello").expect(checked);
        self.player = e.world.find_by_name("player").unwrap_or(NULL_ENTITY);
    }

    fn on_update(&mut self, e: &mut Engine, _dt: f32) {
        self.content.poll(e);
        let walk = 300.0 * e.input.axis("left", "right");
        let jump = e.input.action_pressed("jump");
        let on_ground = e.world.get::<RigidBody>(self.player).is_some_and(|b| b.on_ground);
        if let Some(vel) = e.world.get_mut::<Velocity>(self.player) {
            vel.linear.x = walk;
            if on_ground && jump {
                vel.linear.y = -620.0;
            }
        }
    }

    fn on_render(&mut self, e: &mut Engine) {
        e.renderer.draw_text("HELLO PRISM", vec2(16.0, 16.0), Color::WHITE, 3.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism::pak::pack;

    fn engine() -> Engine {
        let cfg =
            EngineConfig { backend: Backend::Software, width: 320, height: 180, vsync: false, ..Default::default() };
        Engine::new(cfg).unwrap()
    }

    /// `n` fixed steps, however fast the machine is.
    fn frames(e: &mut Engine, n: u32) {
        for _ in 0..n {
            e.step(0.0);
        }
    }

    /// The files in `data/` are the game: they load, and the scene they describe is the one the tests and goldens run.
    #[test]
    fn the_embedded_files_make_the_scene() {
        let mut e = engine();
        e.set_scene(Box::new(Hello::new()));
        frames(&mut e, 1);
        let player = e.scene::<Hello>().unwrap().player;
        assert_ne!(player, NULL_ENTITY);
        assert_eq!(e.world.len(), 2, "the ground and the box");
        e.input.set_key(Key::Space, true);
        assert!(e.input.action_down("jump"), "the input map is bound");
    }

    /// The same game from loose files, from inside the program, and from one `.pak`: one simulation.
    #[test]
    fn a_pak_runs_the_same_game_as_the_embedded_files() {
        let run = |hello: Hello| {
            let mut e = engine();
            e.set_scene(Box::new(hello));
            frames(&mut e, 120);
            e.state_hash()
        };
        let files = FILES.iter().map(|(n, t)| ((*n).to_owned(), t.as_bytes().to_vec())).collect();
        let pak = PakSource::from_bytes("hello.pak", pack("hello.pak", files).unwrap()).unwrap();
        assert_eq!(run(Hello::from_source(pak, false).unwrap()), run(Hello::new()));
    }

    /// The point of M5.2 end to end: a loose file edited while the game runs changes the running game, and the game
    /// keeps its state (the box stays where physics put it).
    #[test]
    fn editing_a_file_changes_the_game_that_is_running() {
        let dir = std::env::temp_dir().join(format!("prism-hello-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        FILES.iter().for_each(|(name, text)| std::fs::write(dir.join(name), text).unwrap());

        let mut e = engine();
        e.set_scene(Box::new(Hello::from_source(DirSource::new(&dir), true).unwrap()));
        frames(&mut e, 120);
        let player = e.scene::<Hello>().unwrap().player;
        let rest = e.world.get::<Transform>(player).unwrap().position;
        assert!(rest.y > 100.0, "the box has fallen onto the ground: {rest:?}");
        assert_eq!(e.world.get::<Sprite>(player).unwrap().color, Color::from_hex(0xFFB703));

        let prefab = std::fs::read_to_string(dir.join("hello.prefab")).unwrap();
        std::fs::write(
            dir.join("hello.prefab"),
            prefab.replace("#FFB703", "#102030").replace("size=40,40", "size=30,30"),
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        frames(&mut e, 3);
        let sprite = e.world.get::<Sprite>(player).unwrap();
        assert_eq!((sprite.color, sprite.size), (Color::from_hex(0x102030), vec2(30.0, 30.0)), "the edit shows");
        assert_eq!(
            e.world.get::<Transform>(player).unwrap().position.x,
            rest.x,
            "the box was not put back at its start"
        );

        std::fs::write(dir.join("hello.prefab"), "this is not a prefab file\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        frames(&mut e, 3);
        assert_eq!(
            e.world.get::<Sprite>(player).unwrap().color,
            Color::from_hex(0x102030),
            "a broken edit changes nothing"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
