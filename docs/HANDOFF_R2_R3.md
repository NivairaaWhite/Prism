# Hand-off: Clippy 1.100 fix, R2 (sound card), R3 (real controllers) (13 Dec 2026)

Everything below was built and run in a Linux x86-64 sandbox (2 vCPU, Rust 1.97, no GPU, no speakers, no controller, no
touch screen). Nothing from this round has run on Windows, macOS, ARM or GitHub Actions. **Nothing is committed**: the
changes are in the working tree on top of your history, which I did not touch (no rewrite, no trailers, no new commits).

## 1. The CI failure: `clippy::chunks_exact_to_as_chunks` (Rust 1.100)

`crates/prism/src/audio.rs`, the stereo mix loop: `for frame in out.chunks_exact_mut(2)` became
`for frame in out.as_chunks_mut::<2>().0`. `as_chunks_mut` is stable since Rust 1.88 (the declared minimum) and the repo
already used it elsewhere, so no `#[allow]` is needed. Same samples out (the audio goldens and hashes are unchanged).

I could not reproduce the lint (the sandbox has Clippy 1.97, which does not have it), and the CI stopped at `prism`, so
`prism-games` has **never been linted by 1.100**. If the next CI run shows another 1.100-only lint there, it is the same
kind of mechanical fix.

## 2. R2: sound from the sound card (`cpal` 0.18)

`crates/prism/src/audio_device.rs`, feature `sound` (default), documented in `docs/AUDIO.md` ("The sound card").
The mixer is untouched and still deterministic; the device is just an `AudioSink`. A **windowed** run opens the default
output device; **headless** runs never do, so `--audio-dump` and the `audio` hash in `--report` are exactly as before.

* A lock-free ring of 16,384 frames (atomics, no `unsafe`) between the game thread and the device thread.
* 40 ms of audio is queued before playback starts, again after the device ran dry; a device that asks for big buffers
  gets two of its buffers (up to 170 ms). Queue length is capped so sound cannot drift behind the picture.
* Resamples 48 kHz to the device's rate (linear), maps stereo onto its channels (mono gets the average), formats `f32`,
  `i16`, `i32`, `u16`.
* A device that disappears (headset switch, unplug) is looked for again after 2 s, then 4, 8 ... up to 30 s.
* No device: the game starts silent and prints `[arena] no sound: ... (--no-sound stops this message)`.
* At exit it prints one line if the device ran dry or frames were dropped.

## 3. R3: real controllers (`gilrs-core` 0.6, not `gilrs`)

`crates/prism/src/gamepad_device.rs`, feature `gamepad` (default). `PadSource` (new trait in `gamepad.rs`) is polled once
per frame, right after the window's events, and feeds the same `Input::apply` events a script does. Four slots, in
plug-in order; a pad that is unplugged gives its slot back; its held buttons are released. Standard layout: face buttons
by position (`south` = A / cross), sticks `-1..1` with **+Y down**, triggers `0..1`, d-pad as four buttons.

**Why `gilrs-core` and not `gilrs`:** the full `gilrs` crate embeds a database of controller layouts (about 200 KB of
text on Linux, 230 KB on Windows) in every executable, and that alone broke the footprint you asked for. I tried turning
it off (`add_included_mappings(false)`); the linker still kept it. So Prism reads `gilrs-core`, the layer underneath, and
maps the standard layout itself. What that covers:

| platform | works | does not |
|---|---|---|
| Windows | Xbox 360 / One / Series pads and anything Windows treats as an Xbox controller (also DualShock/DualSense through Steam Input or DS4Windows); pads with a DualShock 4 layout | other generic or Switch-style pads that Windows shows as a plain game controller may have buttons on the wrong places |
| Linux | any pad whose kernel driver follows the standard layout (xpad, hid-playstation, hid-nintendo and most others); digital triggers (ZL/ZR) count as fully in or out | exotic pads with a non-standard layout |
| macOS | best effort | never run |

A misread pad is not dangerous: wrong buttons, and the keyboard still works. If you want PlayStation and generic pads on
Windows without a layout guess, the fix is the full `gilrs` crate with its database as an opt-in feature: about +230 KB on
Windows. Say so and I will add it; I did not, because of the 2 MB cap.

## 4. Size, and the Windows risk

Linux x86-64 release, stripped (`cargo build --release`), arena:

| build | arena | hello / demo (same delta) |
|---|---|---|
| M6 zip (no devices) | 4,154,040 | 3,704,384 / 3,823,984 |
| `window,parallel` only (this round's hooks) | 4,155,336 | |
| + `sound` (cpal) | 4,241,528 (+86 KB) | |
| + `gamepad` (gilrs-core) | 4,265,208 (+110 KB) | |
| **default (both)** | **4,349,888 (+196 KB)** | 3,900,248 / 4,019,784 |
| both, with full `gilrs` (what I first built) | 4,651,832 (+498 KB) | |

`prism_bench` does not use the devices and is +1 KB. The earlier estimate for the Windows arena was about 1.8 MB (not
measured: your pre-M5 Windows numbers plus the Linux deltas). Adding 196 KB gives **about 2.0 MB, right at the cap, and the
Windows backends (WASAPI, Windows Gaming Input, the `windows` crate) are probably bigger than Linux's, so I cannot say which
side of 2 MB it falls on.** The CI job `executable size` is the answer.

**If that job fails, switch off in this order** (each is one line in a game's `prism` dependency, or
`--no-default-features --features window,parallel[,sound]` on the command line):
1. `gamepad` (about 110 KB on Linux): the keyboard and touch keep working.
2. `sound` (about 86 KB): a silent game, `--audio-dump` still works.
3. The music loop (77 KB, `docs/ROADMAP_STATUS.md`): tell me before I touch it.

The `[profile.release.package.*] opt-level = "s"` entries in the root `Cargo.toml` build the device crates for size
(about 30 KB on Linux; the Windows effect is unmeasured). They are not mirrored in `templates/game/Cargo.toml`.

## 5. Evidence (Linux x86-64, Rust 1.97, `RUSTFLAGS=-D warnings`)

* `cargo fmt --all --check`; `cargo clippy --workspace --all-targets`; clippy of `prism` with `--no-default-features`,
  `window,parallel`, `sound`, `gamepad`: all clean.
* `cargo test --workspace --no-fail-fast`: 325 unit tests pass (1 ignored: the real-device beep), 19 golden-related tests,
  doc-tests; `cargo test -p prism --no-default-features`: 299 pass; template check, fmt, clippy and tests pass.
* `cargo build --release --locked` and `scripts/golden_release.sh`: 6 of 6 golden runs equal. Golden files unchanged.
* `xvfb-run cargo test -p prism --test window_smoke -- --ignored`: passes.
* The real `cpal` ALSA path against a fake file-backed ALSA device: the stream opens, all 28,800 frames of the 600 ms test
  tone arrive at the right level. A windowed `prism_arena` under Xvfb with it prints `[arena] sound: ...` and exits 0; with
  no device it prints `[arena] no sound: ...` and exits 0; `--no-sound --no-gamepad` prints nothing extra.
* Controller logic (button table, sticks, Y flip for both backends, triggers, d-pad axes, digital triggers, slots,
  events into `Input`) is tested without a pad: 11 tests.
* `Cargo.lock` and `templates/game/Cargo.lock`: 32 packages added (218 to 250), **none removed or changed**. No package
  declares a minimum Rust above 1.88. Of the 32 new ones, eight declare none at all (`alsa`, `alsa-sys`, `coreaudio-rs`,
  `dasp_sample`, `inotify-sys`, `libudev-sys`, `mach2`, `vec_map`), so only the CI `msrv` job can say they build on 1.88.
* CI: Linux jobs now install `libasound2-dev libudev-dev` (lint, test, msrv, template, benchmarks, bench-gate, window
  smoke). Windows and macOS need nothing.

## 6. Not verified

* Sound from a real speaker, a real controller, on **any** OS. The Windows backends (WASAPI via `cpal`, Windows Gaming
  Input via `gilrs-core`) and the macOS ones were not compiled here, only their Linux counterparts.
* The Windows executable size (section 4).
* Minimum Rust 1.88 (I only have 1.97) and the Rust 1.100 lints.
* The "ran dry N times" line at exit is meaningless under the fake ALSA device, which is not paced.

## 7. What to try on your PC

1. `cargo build --release` then `target\release\prism_arena.exe`. The first lines on stderr say `[arena] sound: <device>`
   and, if a pad is plugged in, `[arena] controllers: <name>`. Listen: music, shots. At exit, a line says how often the
   device ran dry; more than a few means the cushion is too small, tell me the number.
2. `cargo test -p prism --lib a_beep -- --ignored --nocapture`: a 600 ms 440 Hz tone from the real sound card.
3. A pad, plugged in before and after launch: sticks move the player, the d-pad and buttons work, unplugging it does not
   crash or leave the player running. If a button is wrong, tell me the pad model and which button.
4. Your own list from before: `arena.wav`, the touch screen, the 15-minute `docs/FIRST_GAME.md`.
5. Push and read the CI: `lint` (the Clippy fix) and `executable size` are the two that matter.

## 8. Addendum: the macOS CI failure (`prism --lib`, 13 Dec 2026)

Two unit tests failed on macOS only: `digital_triggers_count_only_on_pads_without_analog_ones` and
`z_axes_are_triggers_only_where_they_rest_at_the_minimum`. Cause: in `gilrs-core` on macOS, `AXIS_LEFTZ` and
`AXIS_RIGHTZ` (and `AXIS_LT`, `AXIS_RT`) are the same placeholder code (usage 0, marked "unconfirmed"), so the right
trigger was treated as the left. Fix in `gamepad_device.rs`: the `Z` axes only count as triggers where the two codes
differ (`z_axes_are_distinct`, true on Linux); macOS triggers come in as `AXIS_LT2` / `AXIS_RT2`, which were already
handled. The tests use the trigger codes of the platform they run on (`triggers()`), and
`the_two_z_axes_are_never_mistaken_for_each_other` pins the rule on both. Not run on macOS here (Linux only).
The CI test step now also prints a "Which test failed" summary when it fails.

## 9. Addendum: the first run on Windows, and the "ran dry" line (14 Dec 2026)

**What you ran** (13 Dec, Windows x86-64 MSVC, default features): the three games in a window with sound from the Realtek
card, `cargo test --workspace` (437 passed, 0 failed), `prism_bench --repeat 5` and the two headless autopilot runs. The
headless hashes are identical to Linux's. Details: README "Verified, and not verified", `docs/ROADMAP_STATUS.md` ("Windows").
Not covered by that run: a controller (none was plugged in: no `controllers:` line), the exe sizes, the three `--ignored`
window tests, the beep test.

**The exit line.** Every windowed run printed `the device ran dry 2 time(s)` and 0 (hello), 200 (demo) or 261 (arena)
frames dropped. I could not run WASAPI, so this is what the code and a simulation show, not a measurement on your PC:

1. *Ran dry = the game's loop stopped for longer than the cushion (40 ms).* The pump only counts a dry spell while it was
   playing, so something held the game back after sound had started. Two stalls of that size are exactly what a window does
   at the start (first frames) and at the end (on Windows a click held on the close button runs the button's own loop and the
   game's loop waits). The count of 2 in all three games fits that. It is a reading, not proof; the exit line now carries
   the time of each dry spell so the next run can say.
2. *Dropped = the ring was full while nothing was playing.* The engine mixes by the wall clock (`Audio::advance(real_dt)`,
   up to 0.1 s per frame), so a device whose first callback arrives late lets the ring reach its 122 ms latency limit, and
   what does not fit is dropped. In simulation a first callback 130 ms late drops nothing and one 150 ms late drops 512
   frames (the amount comes in steps of the game's frame size), the same order as your 200 and 261. Nobody was listening
   to that audio. I could not reproduce the exact numbers, only the mechanism.
3. *A real defect found on the way:* after any stall of 60 ms or more, the pump restarted by playing the audio the game
   mixed during the stall, late, and the queue never shrank again while the game kept pace. One 100 ms stall left 4,164
   frames (87 ms) queued 3.5 s later instead of about 2,300, so every sound came about 40 ms later for the rest of the run.
   It is audible only as a slightly later sound, which is why it sounded clean.

**What changed** (`crates/prism/src/audio_device.rs`; the mixer, hashes and `--audio-dump` are untouched):
* When the pump (re)starts it keeps only the newest cushion plus one game frame (`STALE_SLACK_FRAMES`, 1,024) and skips the
  rest. After a stall of 60 ms to 2 s the queue is 1,666 to 2,308 frames, a cold start is 1,603 to 2,244.
* Frames that do not fit while the device is not playing are counted apart (`idle_dropped`) and reported only from half a
  second of sound; frames dropped while it is playing are `dropped`, reported always.
* The pump keeps the stream's own clock; the first 8 dry spells are stored with their time. Spells in the first 2 s or the
  last 0.5 s are not reported (the window opening and closing); the others are, with their time:
  `[Prism] sound: the device ran dry 1 time(s) (at 31.4 s)`.
* 8 new tests: 5 on a virtual clock with the real ring and pump (`Sim`: steady game, stalls of 60 ms to 2 s, a stall while
  opening and one while closing, a device that starts late, a device that never starts) and 3 unit tests of the ring
  and the report. The stall test fails on the old pump (4,164 frames against an allowed 3,200).
* Four old broken rustdoc links fixed (`ecs.rs`, `gamepad.rs`); `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps` is clean.
* Size: +3,704 bytes on the Linux arena (4,349,920 to 4,353,624); Windows unmeasured.

**What to check on your PC:** run `prism_arena` for about 20 seconds and close it normally: the expected output is no exit
line. If a line appears, it now has a time; send it with what you were doing at that moment. Move the window by its title
bar mid-game: you should hear one gap and then no extra delay, and the line should show that time.
