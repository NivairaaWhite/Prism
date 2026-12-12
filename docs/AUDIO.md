# Audio

Prism mixes sound itself, with no dependency and no `unsafe`, and hands the result to a *sink*. Two sinks ship:
`NullSink` (throws the audio away, the default) and `WavSink` (writes a `.wav` file, `--audio-dump FILE`).

**There is no sound-card sink yet.** Playing through speakers needs either an operating-system audio library or `unsafe`
FFI, and this repository allows neither without asking (`AGENTS.md`, rule 6). Until that is decided, a windowed game is
silent, and what a game *would* play is checked headless: the mixer's output is hashed into `--report`, and
`--audio-dump out.wav` writes it to a file you can listen to. See "A sink for a real device" at the end.

## Why it is built this way

The mixer is plain arithmetic in a fixed order: no clock, no threads, no `f32::sin` (panning uses `prism::fm`). So the
same inputs produce the same samples, bit for bit, on every machine, like the simulation. That makes sound testable:
`--verify-determinism` runs the game twice and compares the audio hash as well as the frame and state hashes.

Audio is **presentation**, like drawing. It is never part of the state hash and the simulation never reads it. A game
starts sounds from `Scene::on_update` and `Scene::on_physics_event`; nothing the mixer does can change the world.
(Starting a sound from `on_fixed_update` is fine too, as the arena does: it only *writes* to `engine.audio`.)

## Playing a sound

```rust
// once, in on_enter (or Content::load_sound, below):
let ding = e.audio.add_wav("ding", "ding.wav", include_bytes!("ding.wav"))?;   // -> SoundId

// any time:
e.audio.play(ding, PlayParams::default());                           // full volume, centred, once
e.audio.play(ding, PlayParams::default().volume(0.5).pitch(1.2));    // quieter, a minor third higher and faster
e.play_sound_at(ding, enemy_pos, PlayParams::default());             // panned by where it is on screen
let music = e.audio.play(track, PlayParams::default().music());      // loops, on the music bus
e.audio.stop(music);
```

* `SoundId` is a small `Copy` handle. Keep it in your scene; `play_named("ding", ..)` looks one up by name and is
  slower. `SoundId::default()` is "no sound": playing it does nothing, so a struct of ids can exist before the files
  are loaded.
* `VoiceId` (what `play` returns) names one playing sound. After the sound ends, every call with it does nothing, even
  if the slot has been reused.
* `PlayParams`: `volume` 0 to 4 (1 = the file's level), `pan` -1 to 1, `pitch` 0.1 to 8 (also the speed), `looped`,
  `bus`. Nonsense (NaN, infinity) is replaced by the default; values are clamped.
* **32 voices.** Starting a 33rd cuts off the oldest voice that is not looping (a looping one only when nothing else is
  left). `--report` counts `voices_stolen`.
* Volume: voice volume x bus volume (`set_bus_volume(Bus::Sfx | Bus::Music, v)`) x master (`set_master_volume`). The sum
  is hard-clipped at full scale.
* `Engine::step` calls `audio.advance(real_dt)` once per frame, after `on_update`, with the frame's *unscaled* time. So
  menu sounds and music keep playing while `engine.paused` is set or time is slowed. A frame mixes exactly
  `frame_time x 48000` frames (a headless run: 800 per 1/60 s step; the fraction is carried to the next frame).
* A scene change that resets the world (the default) stops every playing sound and keeps the loaded ones.
  `reset_world()` alone does not.

## Files

WAV only: uncompressed PCM at 8, 16, 24 or 32 bits, or 32-bit float; mono or stereo; 8000 to 192000 Hz. Anything else
is refused with a located error and a fix:

```text
boom.wav: has 6 channels
fix: Prism plays mono or stereo: mix it down and export again
```

Pan only moves a **mono** sound (constant power); a stereo sound keeps its own image and `pan` becomes a balance. Use
mono for effects that sit in the world. Sounds of any rate are resampled to 48 kHz (linear interpolation, `pitch`
included). mp3 and ogg are not read.

`Content::load_sound(engine, "ding", "sfx/ding.wav")` reads from the game's source (inside the program, a folder or a
`.pak`, exactly like `load_texture`) and registers the sound. With `--data DIR`, saving the file replaces the sound
under the same `SoundId` while the game runs, and a broken file keeps the last good one and prints the error.

The example games keep theirs in `crates/prism-games/data/<game>/sfx/`, listed in `FILES` of each game so they are also
compiled in. They were made by `scripts/make_sfx.py` (stdlib Python, seeded, original; `--check` tells you whether the
files on disk are still what it makes). Editing a WAV by hand is fine: the files are the source of truth.

## Command line

| flag | what it does |
|---|---|
| `--audio-dump PATH` | headless: write everything the game plays to PATH as a 48 kHz stereo 16-bit WAV |

`--report` always has an `audio` object:

```json
"audio": { "frames": 1440000, "hash": "3c07d475a0108afa", "peak": 0.6098,
           "voices_started": 150, "voices_stolen": 0, "dump": null }
```

`hash` is FNV-1a over every output sample as a little-endian 16-bit integer. Two runs of one game with one seed give one
hash; a changed sound file, volume or trigger changes it. It is not a golden in `runs.txt` (those are state hashes).

## A sink for a real device

```rust
pub trait AudioSink {
    fn write(&mut self, frames: &[f32]);                    // interleaved L R, 48 kHz, up to 1024 frames
    fn finish(&mut self) -> std::io::Result<()> { Ok(()) } // flush and close
}
```

`engine.audio.set_sink(Box::new(MySink::new()))` replaces the default. A device sink usually pushes into a ring buffer
that the operating system's audio callback drains, and its job is to convert 48 kHz to whatever the device wants. It
runs on the game thread and must not block for long. This is the one piece that needs a dependency (an audio library
such as `cpal`) or `unsafe`, and it is waiting on a decision: see `docs/HANDOFF_M6.md`.
