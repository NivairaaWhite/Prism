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

## Keys: `inputmap`

```prism
prism inputmap 1
action left  a left                          # action NAME KEY KEY ...: any of the keys triggers it
action right d right
action jump  space w up
```

Key names are the ones `--input` scripts take: letters, digits, `left right up down`, `space enter escape tab
backspace`, `shift ctrl` (and `lshift rshift lctrl rctrl`), `f1` to `f12`. `content.bind_inputs(&mut engine.input,
"game")` binds the actions of `game.inputmap`; binding again replaces.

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
