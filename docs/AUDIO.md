# Audio

Prism mixes sound itself, with no `unsafe`, and hands the result to a *sink*. Three sinks ship: `NullSink` (throws the
audio away, the default), `WavSink` (writes a `.wav` file, `--audio-dump FILE`) and `DeviceSink` (plays through the
sound card; the `sound` feature, which brings in `cpal`).

A **windowed** game opens the sound card on start-up (`--no-sound` skips it); a **headless** one never does, so what a
game *would* play is still checked the same way: the mixer's output is hashed into `--report`, and `--audio-dump out.wav`
writes it to a file you can listen to. If no device can be opened the game starts silent and says why on stderr.
See "The sound card" at the end.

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

## The sound card

`prism::audio_device::DeviceSink` (feature `sound`, on by default) plays what the mixer produces through the default
output device. A windowed run installs it for you; to use it yourself:

```text
let sink = prism::audio_device::DeviceSink::open()?;      // Err(message) if there is no usable device
engine.audio.set_sink(Box::new(sink));
```

How it works, because the numbers matter when something crackles:

* The game thread mixes exactly as before and pushes frames into a lock-free ring (16,384 frames, no `unsafe`: it is
  built from atomics). The device's own thread pulls from it, so neither side ever waits for the other.
* Nothing plays until **40 ms** of audio is queued, and again after the device ran dry. That is the cushion against a
  slow frame; it is also the delay between a game event and the sound. A device that asks for big buffers makes the
  cushion two of its buffers, up to 170 ms.
* The queue is capped, so the sound cannot drift ever later behind the picture if the device clock runs slightly slow;
  the newest audio that does not fit is dropped.
* **After a stall the old audio is skipped, not played late.** The engine mixes by the clock on the wall, so a frame
  that was late (a window opening, a title bar being dragged, a click held on the close button) mixes everything it
  owes at once, up to 0.1 s, while the device had gone silent. When the pump starts again it keeps only the newest
  cushion plus one game frame (about 60 ms in all) and skips the rest. Without that, one 100 ms stall left the queue
  about 87 ms deep instead of 40 ms for the rest of the run, so every sound came that much later (measured on a virtual
  clock with the real ring and pump: 4,164 frames queued 3.5 s after the stall, against 2,300 after the fix and 2,244
  after a cold start).
* The device's own rate is used (44.1 kHz, 48 kHz, ...): the 48 kHz stream is resampled linearly when they differ.
  Stereo goes to the first two channels, mono gets the average, other speakers stay silent. Sample formats `f32`, `i16`,
  `i32` and `u16` are supported.
* Unplugging the device (or a headset switching) stops the stream. The sink then looks for a device again after 2 s,
  4 s, 8 s, ... up to every 30 s.
* At the end of the run, a line on stderr says what went wrong with the sound, if anything, and **when**:
  `[Prism] sound: the device ran dry 1 time(s) (at 31.4 s)`. Match the time against what you were doing; `--frame-report`
  prints the slowest frame of the run. Three things are deliberately *not* reported:
  * a dry spell in the first 2 s or the last 0.5 s of the stream. The first frames of a window are slow, and a click held
    on the close button stops the game's loop (Windows runs the button's own loop meanwhile); neither is the sound's
    fault. The first Windows run printed "ran dry 2 time(s)" for every game, which is consistent with a stall at start
    and one at close. That is a reading, not a measurement: the old line carried no times, which is why they are there
    now, so that the next run can confirm or refute it;
  * audio that did not fit while the device was **not playing** (it had not started yet, or was refilling): nobody was
    listening, and the pump starts from the newest cushion anyway. A device that is slow to make its first callback
    (the first Windows run dropped 200 and 261 frames in two of the three games; in simulation a first callback
    150 ms late drops 512, 130 ms late nothing: the same order, though not the same numbers) leaves this behind. It is
    reported only when it reaches half a second of sound, which means the device did not start;
  * nothing else: dropped frames *while the device is playing* (the game outran it), and any dry spell in between, are
    always reported.

The device is only ever opened by windowed runs, never by headless ones, and the mixer cannot tell the difference: the
audio hash and `--audio-dump` are identical with and without a sound card. **Heard on a real device:** Windows (WASAPI,
a Realtek sound card, 48 kHz stereo `f32`), clean; macOS and Linux are not. To hear it:
`cargo test -p prism --lib a_beep -- --ignored --nocapture` plays a 600 ms 440 Hz tone, and any game does the rest.

A sink for something else (a network stream, a test double) is still one small trait:

```rust
pub trait AudioSink {
    fn write(&mut self, frames: &[f32]);                    // interleaved L R, 48 kHz, up to 1024 frames
    fn finish(&mut self) -> std::io::Result<()> { Ok(()) } // flush and close
}
```

`write` runs on the game thread and must not block for long.
