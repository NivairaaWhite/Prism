# Hand-off: M6 (audio, gamepad, touch), Windows fixes, git identity (12 Dec 2026)

Everything below was built and run in a Linux x86-64 sandbox (2 vCPU, no GPU, no speakers, no controller, no touch screen).
Nothing from this round has run on Windows, macOS, ARM or GitHub Actions. One commit per task, each message carries
DONE / EVIDENCE / MISMATCHES / REMOVALS / NEXT.

## What was done

**1. The two Windows CI failures (`7df3562`)**
| test | cause | fix |
|---|---|---|
| `content::tests::documented_formats_load` | a Windows checkout turns LF into CRLF; the test split `DATA_FORMATS.md` on a marker ending in `\n`, which a CRLF page never contains | the test reads lines the way the parser does; `.gitattributes` pins text files to LF and PNG, pak, wav and other binaries to binary; CI runs `cargo test --workspace --no-fail-fast` |
| `content::tests::an_edit_on_disk_shows_up_in_under_a_second` | a same-size edit inside one NTFS clock tick leaves (mtime, size) unchanged, so the poll saw nothing (the Windows file clock ticks about every 15 ms) | `HotReload` fingerprints the content while a file's mtime is younger than 2 s ("racy stamp", the same idea git uses); tests simulate a coarse clock on Linux |

I could not run Windows. The fix is reasoned and tested against a simulated coarse clock; **the next CI run is the proof.**

**2. Git contributors**
All 39 commits now have Author and Committer `NivairaaWhite <NivairaaWhite@users.noreply.github.com>`; no `Co-authored-by:`
trailer remains; the workspace git config uses only that identity, so later commits do too. `v0.5.0-baseline` was re-tagged on
the rewritten history. The rewrite changed every commit hash, so pushing needs a force:

```sh
git push --force-with-lease origin main
git push --force origin --tags
```

I used the GitHub noreply address because the placeholder `<your-github-email>` was never filled in. GitHub credits commits to
a profile by email: if your commits should count under a different address (for example the one in your GitHub account
settings), tell me which and I will redo the rewrite. 31 old commit messages still carry a `Claude-Session:` line (you asked
only about `Co-authored-by`); it does not affect the contributors list. I can strip those too.

**3. R1: the two art generators are gone (`d57cab2`)** (702 lines). The PNG files are the source of truth; short geometry tests
replace the old "generator equals file" tests. **M5.6 Tiled importer: skipped**, as you said.

**4. M6.1 audio (`acf45e5`, `0206e63`)**: `prism::audio`, documented in `docs/AUDIO.md`.
- Software mixer, no dependency, no clock, no threads: 48 kHz stereo, 32 voices (a 33rd cuts off the oldest one that is not looping), buses
  (`Sfx`, `Music`), volume, pitch, looping, pan through `fm::sin/cos`. The same calls give the same samples on every machine.
- `decode_wav` reads PCM 8/16/24/32, float32 and WAVE_FORMAT_EXTENSIBLE, mono or stereo, odd chunks and streamed sizes; every
  mistake is a located `ParseError` with a `fix:` line. `Content::load_sound` loads from a folder, the program or a `.pak`,
  and a changed `.wav` hot-reloads.
- `Engine::audio` advances once per frame by real time (music survives pause); a clean-slate scene change stops all voices;
  `Engine::play_sound_at` pans by screen position.
- `AudioSink` trait with `NullSink` and `WavSink`. `--audio-dump PATH` writes what a headless run played; `--report` always has
  an `audio` block (frames, FNV hash of the output, peak, voices started and stolen); `--verify-determinism` compares it.
- Both games make sound: 12 generated WAVs (`scripts/make_sfx.py`, stdlib Python, seeded, `--check` detects drift): jump, coin
  and land in the platformer; shoot, hit, kill, pickup, dash, hurt, death, wave and a looping music track in the arena.
- Audio is presentation: **not in the state hash**, goldens unchanged.

**5. M6.2 gamepad (`59a1988`, `3b0528d`, `22961e5`)**
- `prism::gamepad` and `Input`: 4 pads, 14 buttons named by position with Xbox aliases, 6 axes, radial dead zone, analog
  actions (`action_value`, `axis`, `move_vector`), edges for stick- and trigger-bound actions. Key-only behaviour is bit-identical.
- `--input` lines `FRAME pad[N] BUTTON down|up|tap`, `FRAME pad[N] AXIS VALUE`, `FRAME pad[N] connect|disconnect`, validated
  like keys (a held button must be released; unplugging releases).
- `.inputmap` takes `pad:south`, `pad:leftx-`, `pad:rt` and so on. Platformer and arena are playable on a pad (left stick or
  D-pad moves, right stick aims, triggers fire, Start pauses).

**6. M6.3 touch (`3d1083d`)**
- `Input` tracks 10 fingers; the first finger also plays the left mouse button (menus and `Ui::button` work by tap;
  `set_touch_mouse(false)` for games with their own controls; a cancelled finger lifts without a click).
- `--input` lines `FRAME touch ID down|move X Y`, `up|cancel [X Y]`, `tap X Y`, validated in frame order (down once, move and
  lift only while down, at most 10 at once).
- winit `Touch` events reach `Input` through the letterbox; fingers are cancelled on focus loss.
- `prism::touch::{TouchZone, TouchStick}`; the arena has a floating stick (left half), aim-and-fire (right half), DASH and
  pause buttons, drawn only after the screen has been touched.

## Evidence

| check | result |
|---|---|
| `cargo fmt --all -- --check` | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` (also `-p prism --features window`, `-p prism --no-default-features`) | clean |
| `cargo test --workspace --no-fail-fast` | **417 passed, 0 failed, 7 ignored** (includes doc-tests, all goldens, `alloc_free` at 0 allocations per steady frame in hello, demo and arena) |
| `scripts/golden_release.sh` on the release binaries | 6 of 6 `ok` |
| `templates/game` builds against this engine | yes |
| `--verify-determinism` on demo and arena autopilot with sound | pass (audio hash included) |
| scripted pad run | platformer collects coins with the stick (0 of 24 without); arena aims by the right stick |
| scripted touch run | tap starts the arena; stick moves the player; held finger aims and fires; lifted finger keeps the aim; DASH and pause buttons work; run is reproducible |
| screenshots | looked at the touch controls and the title screen at 640x360 |

**Release binary sizes (Linux, stripped; not the Windows gate):** hello 3.70 MB, demo 3.82 MB, arena 4.15 MB (M5: 3.64, 3.72,
3.86). The delta is the mixer (about 60 KB everywhere) plus sound files (demo 26 KB, arena 205 KB).

## What is not done, and what I need from you

1. **R2: sound-card output.** Nothing plays through speakers; I have not heard a single generated sound (I can only check that
   they decode, are the right length and do not clip). Real output needs a dependency (for example `cpal`, optional behind a
   feature; Linux CI would need `libasound2-dev`) or `unsafe` FFI. Both break the rules in `AGENTS.md` unless you approve.
   The mixer is already shaped for a sink. **Please listen to `--audio-dump` output first** (`prism_arena --headless --autopilot
   --frames 1800 --audio-dump arena.wav`): if the sounds are bad, that matters more than the driver.
2. **R3: real controllers.** The pad state and everything that reads it are done, but nothing reads a physical controller.
   That needs an OS library (for example `gilrs`; Linux CI would need `libudev-dev`) or `unsafe`. Same question.
3. **Windows executable size.** The Windows gate is 2 MB per binary. CI passed it after M5; M6 added about 60 KB to every game and
   205 KB of sound to the arena. My estimate for the arena is about 1.8 MB (your pre-M5 Windows number plus the Linux deltas),
   not a measurement. **Check the `executable size` CI job.** If it fails, the 77 KB music loop is the first thing to shrink,
   and I will ask before touching it.
4. **CI for this round.** Push, then look at `test (windows-x64)`: it should now pass both fixed tests. The M6 tests are new and
   have never run on Windows.
5. **Touch on real hardware.** The winit path is mapped and unit-tested; no touch screen was available. Only the arena has
   touch controls (the platformer does not; proposal P8).
6. **The 15-minute `FIRST_GAME.md` gate** still needs a person with a clock.
7. **Git email** and the 31 `Claude-Session:` lines: see above.

## Mistakes found and fixed on the way
- Windows tests: not a Windows-only bug in the engine but two tests that assumed LF and an exact clock tick.
- `f32` rounding: an engine test expected exactly 96,960 audio frames from `step(0.02)`; 0.02 in `f32` yields 959.99998 per
  tick, so the mixer carries the fraction (by design) and the test allows one frame either way.
- The data copies in `agent_tools.rs` missed the new `sfx/` folders (a recursive copy fixes it).
- A touch bug found by looking at a screenshot: after tapping the title the emulated mouse sat at the tap position and the
  arena drew a crosshair there and aimed at it; the aim now ignores a mouse that has not moved on a touch screen.
- A test of mine put the aim finger in the left half (the stick's zone); the arena was right and the test was wrong.

## Decisions I made that you may want to change
- The first finger is a mouse by default; games with touch controls turn that off while playing (the arena does).
- A pad's right stick takes over the aim from the mouse and gives it back when the mouse moves.
- Dead zones: pad 0.2 (radial), touch stick 0.12 of its radius.
- Sound pitch variation in the arena comes from a counter, not the RNG, so sound never touches the simulation.

## How to check it yourself
```text
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --no-fail-fast
cargo build --release -p prism-games --bins && scripts/golden_release.sh
cargo run -q -p prism-games --bin prism_arena -- --headless --autopilot --frames 1800 --audio-dump arena.wav   # listen to it
python3 scripts/make_sfx.py --check                                                                            # sounds match their generator
cargo run -p prism-games --bin prism_arena                                                                     # window: keys, mouse, (pad and touch if you inject them)
```

Touch and pad scripts: `docs/DATA_FORMATS.md`, section "Keys and gamepads: `inputmap`". Sound: `docs/AUDIO.md`.

## Next
M7 snapshot, replay and physics maturity; `prism-mcp` (you deferred it until after M5 and M6, which is now); M8 reach and 1.0
(WebAssembly and Android, API review). Say which, or R2 / R3 first.
