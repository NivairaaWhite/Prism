# Your first game in 15 minutes

You will copy a small game, run it, change how it looks while it is running, change the level and the keys, add a bit
of code, and end with one file you can send to a friend. You need Rust 1.88 or newer (`rustc --version`; `rustup update`
if it is older) and a checkout of Prism. Nothing else is installed.

| step | what | time |
|---|---|---|
| 1 | copy the template and run it | 4 min (most of it is the first build) |
| 2 | change how it looks while it runs | 2 min |
| 3 | change the level | 2 min |
| 4 | change the keys and the feel | 1 min |
| 5 | add a line of code: coins left | 3 min |
| 6 | ship it | 2 min |

## 1. Copy the template and run it

The template is a small platformer: a box that walks, jumps, and picks up three coins. From the Prism checkout:

```text
mkdir games
cp -r templates/game games/my_game          # PowerShell: Copy-Item -Recurse templates\game games\my_game
cd games/my_game
cargo run
```

The first build compiles Prism and the libraries it uses, which takes a minute or two; later builds take seconds. A
window opens. **A/D or the arrow keys** walk, **Space, W or Up** jumps; the counter in the corner goes up for each
coin. Close the window to quit.

(`games/` can sit anywhere, but `Cargo.toml` says where Prism is: `prism = { path = "../../crates/prism" }` is right for
`games/my_game` inside the checkout. Put the game somewhere else and change that path, or use
`prism = { git = "https://github.com/NivairaaWhite/Prism" }`.)

No window, for example over ssh? The game also runs without one and takes a picture:
`cargo run -- --headless --frames 200 --shot 199 first.png`.

## 2. Change how it looks while it runs

The things in the game are described in text files in `data/`. Run the game reading them from the folder:

```text
cargo run -- --data data
```

Open `data/game.prefab` in any editor. A *prefab* is a recipe for one kind of thing; the coin is

```text
prefab coin
  Coin
  Collider shape=circle radius=10 trigger=true
  Sprite size=20,20 color=#FFD166 z=3
```

Change `color=#FFD166` to `color=#FF595E`, save, and look at the window: **the coins change colour within a second**,
without a restart. Try `size=` on the `player` line too.

Now break it on purpose: change `color=` to `colour=` and save. The game keeps running with what it had, and the
console says where and how to fix it:

```text
game.prefab:25:21: unknown setting 'colour' for Sprite
  fix: did you mean `color`?
```

Put it back and the next save is picked up. (A plain `cargo run` uses the files compiled into the program, so it needs a
rebuild to see an edit; `--data data` is for making the game.)

## 3. Change the level

`data/game.scene` says where things start. Each `spawn` line makes one thing from a prefab, at a position in pixels
(x goes right, **y goes down**, `0,0` is the middle of the first screen). Add a coin and a new kind of box. First the
recipe, at the end of `data/game.prefab`:

```text
prefab crate
  Velocity
  Collider size=40,40
  RigidBody mass=3 friction=0.8
  Sprite size=40,40 color=#B5651D z=2
```

(`Velocity` is what lets a thing move: without it the crate would hang in the air.)

then two lines at the end of `data/game.scene`:

```text
spawn coin at=-300,140
spawn crate at=100,100
```

The scene is read when the game starts, so stop it (Ctrl+C in the console, or close the window) and run
`cargo run -- --data data` again. The crate falls and you can push it.

## 4. Change the keys and the feel

`data/game.inputmap` lists the keys for each action: put `e` after `space w up` on the `jump` line to jump with E as well.
How fast the box walks and how high it jumps are two numbers at the top of `src/game.rs`:

```rust
const WALK_SPEED: f32 = 300.0;
const JUMP_SPEED: f32 = 620.0;
```

Change `JUMP_SPEED` to `800.0`, run `cargo run -- --data data`, and the box jumps higher. Code needs a rebuild (seconds);
the files in `data/` do not.

## 5. Add a line of code: coins left

The counter says `COINS 2`. Make it say `COINS 2/4` by counting the coins when the game starts. In `src/game.rs`:

1. Add a field to `struct Playing`: `total: u32,`, and `total: 0,` in `Playing::new`.
2. In `Playing::start`, just before the last line, `Ok(())`, add
   `e.world.each_ref::<&Coin>(|_, _| self.total += 1);`
3. In `on_render`, change the text to `format!("COINS {}/{}", self.coins, self.total)`.

Run it. `Coin` is the one component this game defines (the first lines of the file), and a prefab line that says just
`Coin` is how the data files attach it. `cargo test` also checks your data: a typo in `data/` fails the test with its
file, line and fix, so you hear about it before the game starts.

## 6. Ship it

```text
cargo build --release
```

`target/release/my_game` (`my_game.exe` on Windows) is one file: the pictures and the data files are inside it, so it
runs from anywhere, and on Windows it opens a window and no console. Send it to a friend.

To keep the data outside the program, pack it into one checksummed file from the Prism checkout, and run the game on it:

```text
cargo run -p prism --bin prism_pack -- pack games/my_game/data games/my_game/game.pak
cd games/my_game
cargo run -- --data game.pak
```

A pak that is cut short or damaged is refused with a message instead of starting a broken game.

## Where things are

| file | what it is |
|---|---|
| `data/game.prefab` | what each kind of thing looks like and is made of |
| `data/game.scene` | where things start |
| `data/game.inputmap` | which keys do what |
| `data/art/player.png` | the picture on the box (replace it with yours; keep the name or change it in `src/game.rs`) |
| `src/game.rs` | the game: walking, jumping, coins, the counter, and the tests |
| `src/main.rs` | five lines that start it, and the Windows setting that hides the console |

Every setting a data file can use is in [DATA_FORMATS.md](DATA_FORMATS.md), including how to make your own component
loadable like `Coin`. Every command-line option (`--seed`, `--size 640x360`, `--report run.json`, `--input keys.txt`,
`--verify-determinism`) is listed by `cargo run -- --help`, and the same game run twice with the same inputs always
ends in the same state hash. [AGENTS.md](../AGENTS.md) is the map of the whole engine.
