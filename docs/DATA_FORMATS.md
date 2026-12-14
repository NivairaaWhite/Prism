# Prism data formats

Game content is plain text, in the style of the ASCII maps: one thing per line, written by hand, read by a small
parser with no dependencies. Every code block marked `prism` below is loaded by `cargo test` (the test
`documented_formats_load` in `crates/prism/src/content.rs`), so this page cannot drift from the parser.

## Rules every format shares

* The first line is the header `prism <kind> <version>`: the kinds are `scene`, `prefab`, `clips`, `inputmap` and
  `materials`, all version 1. A file written for a newer version than the engine reads is refused with a message saying so.
* Blank lines are ignored. `#` followed by a space (or ending a line) starts a comment. `#FFB703` is a colour.
* A *block* starts at the left margin; the lines indented under it belong to it.
* Settings are `key=value`, with no spaces around `=` and no quotes (names are single words). Values: numbers
  (`1.5`), whole numbers (`3`), `true`/`false`, `x,y` (`32,16`), colours `#RRGGBB` or `#RRGGBBAA`, and words.
* A mistake is reported as `file:line:column: what is wrong` and a `fix:` line: a typo suggestion, or the list of what
  is allowed. Every error in a file is found when the file is loaded, not when it is first used. A file that has an
  error changes nothing.
* The reader works on text, never on the disk, so a loose file, an `include_str!` and a `.pak` entry are read the same.

## Scene and prefab files

```prism
prism scene 1
prefab coin                                   # a reusable entity
  Collider shape=circle radius=6 trigger=true
  Sprite size=12,12 color=#FFD166 z=3

entity ground                                 # an entity written out in full
  Transform position=0,200
  Collider size=2000,80
  RigidBody type=static friction=0.6
  Sprite size=2000,80 color=#3A5A40

spawn coin at=120,150                         # an instance of a prefab ...
spawn coin at=160,150 name=bonus Sprite.color=#FF0000    # ... with changes
```

* `prefab NAME` defines an entity; `entity [NAME]` makes one now; `spawn PREFAB [name=N] [at=x,y]
  [Component.setting=value ...]` makes a copy of a prefab with changes. `at=` is the Transform position (the
  Transform is added if the prefab has none).
* A file `levels/arena.scene` is the scene `arena`. A prefab must be defined before the line that spawns it, in the same
  file or in a file loaded earlier. A `prism prefab 1` file holds only `prefab` blocks and is for sharing them.
* Entities are created in file order, and a component line keeps the order of its entity, so the same file always gives
  the same world and the same state hash as the equivalent Rust.

```prism
prism prefab 1
prefab crate
  Collider size=32,32 layer=wall
  RigidBody mass=2 friction=0.8
  Sprite size=32,32 color=#8D6E63 z=2
```

## Components and their settings

| Component | Settings (default) |
|---|---|
| `Transform` | `position` (0,0), `rotation` radians (0), `scale` (1,1) |
| `Velocity` | `linear` (0,0), `angular` (0) |
| `Collider` | `shape` box/circle (box), `size` w,h (32,32), `radius` (16), `offset` (0,0), `trigger` (false), `one_way` (false), `layer` (1), `mask` (all) |
| `RigidBody` | `type` dynamic/static/kinematic (dynamic), `material` (none), `mass`, `gravity_scale`, `friction`, `restitution`, `damping` (the defaults of that type) |
| `Sprite` | `color` (white), `size` (32,32), `z` (0), `texture` (none), `src` x,y,w,h (whole texture), `flip_x`, `flip_y`, `visible` (true), `blend` alpha/additive/multiply |
| `Animator` | `def` (required: an animator from a `clips` file), `play` (a clip name; none by default) |
| `Lifetime` | `seconds` (1) |
| `CameraTarget` | `offset` (0,0) |
| `PlayerTag` | none |

`layer` and `mask` take numbers or layer names joined with `|` (`layer=player mask=wall|enemy`, also `all` and `none`);
the game declares its names in `Content::layers`. `texture` takes a name the game registered in `Content::textures`.

## Sprite animation: `clips`

```prism
prism clips 1
animator hero columns=8 frame=16,24          # the sheet: frames per row, size of one frame (origin=x,y if packed in an atlas)
  clip idle 0..3 fps=6                       # frames count along the rows of the sheet, from 0
  clip run  8..13 fps=12 loop=true
  clip jump 16 fps=1 loop=false              # one frame
```

`fps` is 0.1 to 240 (default 10), `loop` defaults to true. A component line `Animator def=hero play=idle` makes an
animator from it (clips are shared between all animators made from the same definition). Define animators before the
files that use them.

## Keys and gamepads: `inputmap`

```prism
prism inputmap 1
action left  a left pad:leftx- pad:dpadleft  # action NAME SOURCE SOURCE ...: any of them triggers it
action right d right pad:leftx+ pad:dpadright
action jump  space w up pad:south
action fire  pad:rt pad:rb                   # a trigger, a bumper
```

A source is a key name or a gamepad source starting with `pad:`:

| source | what it is |
|---|---|
| `a`, `space`, `left`, `f5` ... | a key: letters, digits, `left right up down`, `space enter escape tab backspace`, `shift ctrl` (and `lshift rshift lctrl rctrl`), `f1` to `f12` |
| `pad:south` `pad:east` `pad:west` `pad:north` | the four face buttons by position (`pad:a`, `pad:b`, `pad:x`, `pad:y` are the Xbox names for the same four) |
| `pad:lb` `pad:rb` `pad:back` `pad:start` `pad:l3` `pad:r3` | shoulders, back (`select`) and start, stick clicks |
| `pad:dpadup` `pad:dpaddown` `pad:dpadleft` `pad:dpadright` | the d-pad |
| `pad:leftx-` `pad:leftx+` `pad:lefty-` `pad:lefty+` (and `right...`) | one direction of a stick: `-` is left or up, `+` is right or down (+Y is down) |
| `pad:lt` `pad:rt` | a trigger |

Any connected pad drives an action. An action bound to a stick or trigger counts as down from half way (0.5), has
the usual pressed and released edges, and also has an analog value: `input.action_value("fire")` is 0 to 1,
`input.axis("left", "right")` is -1 to 1 (exactly -1, 0 or 1 when only keys are held), and
`input.move_vector("left", "right", "up", "down")` is a vector of length 0 to 1 (a stick keeps its own length; keys
give the unit diagonal). Sticks have a radial dead zone of 0.2 (`input.set_pad_deadzone`). `content.bind_inputs(&mut
engine.input, "game")` binds the actions of `game.inputmap`; binding again replaces.

A wrong word names the line and column: `pad:sout` gives `did you mean 'south'?`, a stick without a direction
(`pad:leftx`) and a trigger with a minus (`pad:rt-`) say what to write instead.

**Scripts.** `--input` files take gamepad lines too (a pad is `pad`, or `pad0`, up to `pad3`):

```text
20  pad south tap          # FRAME pad[N] BUTTON down|up|tap
30  pad leftx 0.75         # FRAME pad[N] AXIS VALUE: sticks -1 to 1 (+Y down), triggers 0 to 1; it stays until changed
70  pad1 rt 1
90  pad disconnect         # FRAME pad[N] connect|disconnect: unplugging releases what the pad held
```

Real controllers are read by the `gamepad` feature (`gilrs-core`; `prism::gamepad_device`): a windowed game takes up to four
pads, in the order they are plugged in, and `--no-gamepad` turns that off. Scripts and code
(`engine.input.set_pad_button(0, PadButton::South, true)`) drive the same state a controller would, which is how the tests
and headless runs play.

**Touch in scripts.** A finger is named by a whole number you choose; positions are screen pixels of the game's own
resolution (`--size`), `0 0` is the top left:

```text
40  touch 1 down 100 200    # FRAME touch ID down X Y
45  touch 1 move 140 200    # a finger moves
50  touch 1 up              # lifts where it was; `up X Y` lifts somewhere else; `cancel` is a finger the system took
60  touch 2 tap 320 180     # down, and up 3 frames later at the same place (what `tap` means for keys)
```

A script may not put a finger down twice, move or lift one that is not down, or hold more than 10 fingers at once;
the error names the line. The first finger also plays the left mouse button (so a tap clicks `Ui::button`) unless a
game turns that off with `input.set_touch_mouse(false)`. In code: `input.touches()`, `input.touch(id)` and
`input.touch_count()`; `prism::touch::{TouchZone, TouchStick}` turn fingers into buttons and a virtual stick (the arena
shows both). The window backend reports real touch screens through winit; that path has not been tried on hardware.

## Friction and bounce by name: `materials`

```prism
prism materials 1
material ice    friction=0.02                # friction 0 to 10, restitution 0 to 1, damping 0 to 100
material rubber friction=0.9 restitution=0.8 damping=0.5
```

`RigidBody type=dynamic material=ice` takes the material's values; a setting on the `RigidBody` line itself wins over the
material, and a value the material leaves out keeps the body's own.

```prism
prism prefab 1
prefab slider
  Collider size=24,24
  RigidBody material=ice restitution=0.3
  Sprite size=24,24 color=#8ECAE6
  Animator def=hero play=run
```

## Loose files and hot reload

`load_str` takes text you already have. `load_file` reads a named file from a *source* and then watches it:

```rust
let mut content = Content::new();
content.set_source(DirSource::new("data"));      // loose files; MemorySource holds files inside the program
content.load_file("hero.prefab")?;               // load prefabs before the scenes that spawn them
content.load_file("level1.scene")?;
let tex = content.load_texture(engine, "hero", "art/hero.png")?;   // then `Sprite texture=hero`
```

Names are relative paths with `/`; `..`, a leading `/`, `\` and drive letters are refused, so a name cannot leave the
folder. In `on_update` (not in a fixed update: the simulation never reads files) call `content.poll(engine)`. About
four times a second it checks the modified time and size of the watched files and applies the ones that changed, so an
edit shows in the running game within about a quarter of a second. `content.hot_reload` is on in debug builds and off in
release builds; `content.reload_now(engine)` applies edits at once whatever it says (a "reload" key, tests).
`poll` returns a `Reload { reloaded, errors, other }`.

What a reload does:

* **A file with a mistake changes nothing.** The error is printed (`hello.prefab:4:3: unknown setting ...` plus its
  `fix:` line) and is in `Reload::errors`; the game carries on with the last good version, and the next save is tried again.
* **Prefab edited:** every live entity made from it (a `spawn` line, or `spawn_prefab`) gets the component lines that
  changed, with its own `spawn` changes still applied on top. `Transform` and `Velocity` lines are never re-applied: they
  are where the entity *is*, which the game owns. A line that did not change is not touched, so a game's own changes to
  that component survive. A changed line replaces that whole component, so a field the game set on it (`flip_x` on a
  `Sprite`, say) is set again by the game when it next needs it.
* **Picture edited** (a `load_texture` file): the pixels of the same texture are replaced, so every sprite using it
  changes at once. A file that is not a readable PNG keeps the last good picture.
* **Input map edited:** an input map already bound with `bind_inputs` is bound again.
* **Scene edited:** the new scene is loaded for the next `spawn_scene`; entities already in the world are not respawned.
* **Anything else you `watch("name")`** (an ASCII map, say) is listed in `Reload::other` for the game to handle.

Limits: a line *removed* from a prefab stays on existing instances (it applies to new spawns only); a changed `Animator`
or clip affects new spawns; the time-stamp is modified time plus size, so a save that changes neither is not noticed.
Spawning from data allocates, so things that appear every frame (bullets, particles) stay in code.

`prism_hello --data crates/prism-games/data` runs the hello game from loose files: edit `hello.prefab` while it runs.
The platformer is made entirely this way: `prism_demo --data crates/prism-games/data/platformer` and edit `platformer.prefab`
(looks and parts), `platformer.clips` (animation), `platformer.inputmap` (keys) or `level.txt` (the map: saving it builds the
level again) while it runs. The same run read from the folder, from a `.pak` or from inside the program ends in the same
state hash.
The arena reads its pictures, sheet layouts and clips (`arena.clips`), keys (`arena.inputmap`), default map
(`default.map`) and numbers (`arena.balance`, below) the same way (`prism_arena --data crates/prism-games/data/arena`); what spawns during play (enemies,
bullets, pickups) is still built by the game's code, because spawning from a prefab allocates and the arena must not
allocate in a steady frame.

## Shipping the files: `include_bytes!` and `.pak`

The same files can reach the game three ways. All three are an `AssetSource`, so `content.load_file(...)` and
`content.load_texture(...)` work the same and nothing else in the game changes.

| where the files are | how | edits show while running | use it for |
|---|---|---|---|
| loose in a folder | `DirSource::new("data")` | yes (debug builds) | making the game |
| inside the program | `MemorySource` filled with `include_str!` / `include_bytes!` | no | one small `.exe` with nothing beside it |
| in one `.pak` file | `PakSource::open("game.pak")` | no | shipping a folder of many files as one |

Inside the program (`prism_hello` does this for its three files; `include_str!`/`include_bytes!` paths are relative to
the Rust file that names them, and cargo rebuilds when the file changes):

```rust
let mut files = MemorySource::new();
files.insert("level1.scene", include_str!("../data/level1.scene"));
files.insert("art/hero.png", include_bytes!("../data/art/hero.png"));
content.set_source(files);
```

A `.pak` is made by the pack tool and can itself be put inside the program:

```text
cargo run -p prism --bin prism_pack -- pack crates/prism-games/data hello.pak
cargo run -p prism --bin prism_pack -- check hello.pak
cargo run -p prism-games --bin prism_hello -- --data hello.pak
```

```rust
let pak = PakSource::open("game.pak")?;                                          // beside the program, or
let pak = PakSource::from_bytes("game.pak", include_bytes!("../game.pak"))?;     // inside it
content.set_source(pak);
```

`pack` writes every file under the folder (names starting with `.` and symbolic links are left out), sorted by name and
with no dates, so the same folder always gives the same bytes. `check` lists the files with their checksums. Opening a
pak verifies every checksum once, and a pak that is cut short, damaged, of a newer version or hand-edited in the index
is refused with a message and a `fix:` line, so the game never starts on half a file. The checksum finds accidents; it
is not a signature, and a pak is not protected against someone who edits it on purpose. The format is a table in the
module docs of `crates/prism/src/pak.rs` (small enough to write a packer in another language), and a test builds a pak
by hand from that table. A pak is read into memory whole, and the `.pak` source never changes, so there is nothing to
reload.

## Making your own component loadable

One line next to the struct, which needs a `Default`:

```rust
#[derive(Clone, Copy, Default)]
struct Pickup { value: i32, spin: f32 }
impl_load!(Pickup { value, spin => "spin_speed" });   // settings `value` and `spin_speed`

let mut content = Content::new();
content.component::<Pickup>("Pickup");
```

A component with enums, names looked up elsewhere or computed fields implements `Load` by hand (see `Collider` in
`content.rs`). From code, `content.spawn_scene(&mut world, "arena")` builds a scene and
`content.spawn_prefab(&mut world, "coin", &[("at", "120,150")])` builds one prefab.

## A game's own file kind: `arena.balance`

A game can define a file kind of its own with the same reader (`prism::textfmt`: header, comments, located errors with
a fix). The arena's numbers are one: `prism balance 1`, then blocks. A block's settings can follow its name and continue
on indented lines under it.

```text
prism balance 1
tuning
  player_hp=100 player_speed=230 fire_interval=0.14 ...      # every setting is required and above 0

enemy drone                                                   # the order is the kind number: art/enemy0.png
  behavior=chase radius=10 hp=2 speed=150 accel=900 mass=0.6
  contact_damage=8 score=10 drop_chance=0.06 color=#FF4D5E
  cost=1 min_wave=1 weight=10

enemy splitter
  behavior=chase radius=15 hp=7 speed=90 accel=600 mass=2 ...
  split_into=3 split_type=drone                               # an enemy is named by its name, not its number

pickup rapid color=#FFE14D duration=10 weight=4               # health, rapid, spread and nova: the four the code knows
```

Mistakes are reported like any other data file (`arena.balance:24:31: enemy brute: hp must be more than 0` and a
`fix:`), a missing tuning number is an error rather than a zero, and `drone2` where `drone` was meant is caught with a
suggestion. While the game runs from a folder, a saved edit prints one line and applies from the next run (a changed
number of enemies needs a restart because every kind has its own picture).
