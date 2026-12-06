# Transcript: Prism documentation trial

## NOTE: sections below are chronological; the consolidated lists are at the end (FINAL SUMMARY).

## Chronological log (commands, files, doc notes interleaved)
- AGENTS.md read in full first. Observations before touching anything:
  - Task says `prism_hello` example. AGENTS.md "Where things are" says `crates/prism-games/src/hello.rs` is an example game, but never names a `prism_hello` binary; the only binary named in the loop is `prism_demo`. I will guess the binary is `prism_hello` and verify.
- cmd: `ls` repo root, `ls crates/*`, `cat crates/prism-games/Cargo.toml` -> prism_hello bin exists (guess confirmed).
- cmd: `cat crates/prism-games/src/hello.rs src/bin/prism_hello.rs` -> read the scene.
- cmd: cat golden/runs.txt, scripts/*, .cargo/*, Cargo.toml (all via Bash; these are repo files I opened beyond AGENTS.md - see files list) -> hello is not in golden table.
- cmd: head of tests/golden.rs.
- cmd: `grep -rn -i hello crates --include=*.rs` -> found tests touching hello: tests/alloc_free.rs (0 allocs/frame budget for Hello scene) and tests/agent_tools.rs:430 (asserts `"entity_count": 2` in the hello dump -> will need updating when I add an entity). AGENTS.md does not mention either test; it only says goldens.
- cmd: read alloc_free.rs and agent_tools.rs hello test.
- cmd: sed engine.rs 770-850 + cat components.rs + grep track in engine.rs -> spawn_dynamic_rect exists; built-in Transform/Velocity/Collider/RigidBody are already hashed via track in engine.rs:346+, so a plain spawn_dynamic_rect is hashed automatically (AGENTS.md rule 4 only tells about *your own* components - it never says built-ins are already tracked; I had to read engine.rs to know).
- cmd: `cargo --version` etc -> cargo/rustc 1.97 present (AGENTS.md says 1.88+; fine).
- cmd: `cargo build -p prism-games --bins` -> OK, 1m37s (compiled deps; no system libs needed, as AGENTS.md says).
- cmd: cargo run -q -p prism-games --bin prism_hello -- --headless --autopilot --size 640x360 --frames 120 --report ... --shot 119 ... --dump-state ... (baseline, before edit) -> exit 0, "[hello] 120 frames, frame hash f178c4c020644d12, state hash b573623de6899db3", report status pass. Note: AGENTS.md's loop is written for prism_demo; I swapped the bin name to prism_hello and it just worked. --autopilot is silently accepted although hello has no bot (report says "autopilot": true) - small oddity, AGENTS.md says "(if the game has one)" so it is documented-ish but the report is misleading.
- Opened baseline world dump + screenshot (png via Read tool): entity_count 2, player rests at y=140.2 on ground (ground top y=160). Dump format was easy to read; screenshot useful.
- Decision (my guess, AGENTS.md gives no guidance on what "a real box" means): use spawn_dynamic_rect (Transform+Velocity+Collider+RigidBody+Sprite) so it is physical and hashed; place it to the right of the player and slightly above ground so it falls and rests.
- Edited crates/prism-games/src/hello.rs: added `block: Entity` field + spawn_dynamic_rect(160,100, 40x40, red 0xE63946, mass 1.0) in on_enter.
- Opened docs/PHYSICS.md (AGENTS.md points to it as "the contracts") hoping to learn how dynamic-vs-dynamic pushing behaves -> it says nothing about it (sleeping/threads/alloc only). Not useful for my question; had to test empirically.
- cmd: cargo run -q ... prism_hello --headless --size 640x360 --frames 150 --input push.txt (hold right 30..120) --report --shot 29/149 --dump-state -> exit 0, status pass. Dump: entity_count 3; player x=436.5, block x=558.5 still sliding at vx=52 px/s at frame 149 (it was shoved ahead of the player). Screenshot shows both boxes. Checking whether it comes to rest.
- cmd: idle 120 frames -> block rests at (160, 140.2), vel 0, on_ground true, entity_count 3 (good). Push script to frame 400 and 1200 -> block slides to x=561.5 and stops (vel 0): friction works, nothing runs away. Jump script (walk right + space tap at 14) with --verify-determinism -> "deterministic: two identical runs..." and player ends standing on the block (ground_entity = block, y=100.4), block stays put: it is a real solid body, pushable and standable.
- NOTE: golden table has no hello line, so adding an entity to hello cannot change a golden; AGENTS.md rule 5 / "Before you finish" never says which games are in the golden table. I only know because I read runs.txt.
- cmd: cargo fmt --all -> exit 0, no diff beyond my edit.
- cmd: cargo clippy --workspace --all-targets -- -D warnings -> exit 0, "Finished" (19s), no warnings.
- cmd: cargo test --workspace -> exit 101 after 2m20s. prism crate tests all pass; prism-games `agent_tools` FAILED: hello_has_the_same_command_line_as_the_games (agent_tools.rs:446: expects "entity_count": 2; now 3). Predicted from my earlier grep.
  - ERROR MESSAGE QUALITY: the panic prints the entire world JSON (assert message is `{world}`) and does NOT say which condition failed (CameraTarget vs entity_count); no "fix:" line. I had to open tests/agent_tools.rs:446 to see. A hint like "entity_count changed? update the test" would be needed.
  - IMPORTANT: `cargo test --workspace` stops at the first failing test binary (no --no-fail-fast), so alloc_free and golden never ran in this pass. AGENTS.md says "cargo test --workspace # includes every golden run" but does not warn that a failure early hides later ones. Must fix and rerun (and I will use --no-fail-fast to be sure).
- Opened crates/prism/src/lib.rs (prelude list; also notes AGENTS.md is compiled as a doctest by `cargo test` - AGENTS.md says so itself, "checked by cargo test"), crates/prism-games/src/demo/mod.rs tests section (unit-test conventions), engine.rs ScriptedKey definition. Plan: fix agent_tools.rs entity_count 2 -> 3 and add two unit tests in hello.rs (block settles at rest; player can push it).
- cmd: grep -rn -i "hello" README.md llms.txt CHANGELOG.md docs STATUS_REPORT.md .github -> looked for docs that describe the hello scene. DISCLOSURE: the grep output surfaced one line (STATUS_REPORT.md:108) that appears to describe this very trial. I did NOT open STATUS_REPORT.md and did not act on that line; flagging it so you can judge contamination. (A repo-wide grep is how I found README/CHANGELOG, so this is a hazard of the trial setup rather than of AGENTS.md.)
- Edited tests/agent_tools.rs: "entity_count": 2 -> 3 (intended scene change; not the golden table). Appended 2 unit tests to hello.rs.
- Edited doc comments (hello.rs header, bin/prism_hello.rs, lib.rs) and CHANGELOG.md [Unreleased]/Added line. cargo fmt does not reflow comments; I re-wrapped one over-long comment line by hand (rustfmt.toml: max_width per file; checked with awk).
- cmd: cargo fmt --all -- --check -> exit 0. cargo clippy --workspace --all-targets -- -D warnings -> exit 0. cargo test --workspace --no-fail-fast -> exit 0: prism 191 ok; prism-games lib 22 ok (20 + my 2 new); agent_tools 14 ok; alloc_free 1 ok (hello still 0 allocs/frame with 2 boxes); golden 18 ok; doc-tests (incl. AGENTS.md snippet) ok. Golden table untouched.
- cmd (final): cargo run -q -p prism-games --bin prism_hello -- --headless --size 640x360 --frames 150 --input jump.txt --verify-determinism --report ... --shot 149 ... --dump-state ... -> exit 0; "[hello] 150 frames, ... state hash 62cd1b66a1cb2055"; "deterministic: two identical runs produced the same final frame and state"; report status pass, problems [].
- cmd: git status --short -> only CHANGELOG.md, bin/prism_hello.rs, hello.rs, lib.rs, tests/agent_tools.rs modified. Cargo.lock/Cargo.toml/golden/runs.txt untouched; no `unsafe` in diff.

## FINAL SUMMARY

### Files opened besides AGENTS.md (and why)
- Cargo.toml, crates/prism-games/Cargo.toml: find the prism_hello bin / workspace profile
- crates/prism-games/src/hello.rs, src/bin/prism_hello.rs, src/lib.rs: the code to change
- crates/prism-games/tests/golden/runs.txt, tests/golden.rs (first 150 lines): is hello in the golden table? (no)
- crates/prism-games/tests/alloc_free.rs, tests/agent_tools.rs (hello test): grep for "hello" showed tests that constrain the hello scene
- crates/prism/src/engine.rs (spawn_*_rect, track registrations, ScriptedKey), crates/prism/src/components.rs, crates/prism/src/lib.rs (prelude): what the spawn helper adds, what is hashed
- crates/prism-games/src/demo/mod.rs (tests module): unit-test conventions
- docs/PHYSICS.md: hoped for push/dynamic-body semantics (nothing relevant)
- CHANGELOG.md (top 30 lines), rustfmt.toml: changelog format, line width
- scripts/*, .cargo/*: printed in bulk with `cat`, in hindsight only scripts/update_goldens.sh was relevant
- grep only (not opened): README.md, llms.txt, docs/*, STATUS_REPORT.md, .github -- one STATUS_REPORT.md line describing this trial leaked into the grep output; I did not open the file.

### Where AGENTS.md / an error message was unclear, missing or wrong (with fix)
1. Names only prism_demo in the loop; never says prism_hello is a binary, that it has no autopilot (--autopilot is silently accepted and the report says "autopilot": true). Fix: list the three binaries in "The loop" and say which have --autopilot.
2. "Where things are" omits the tests directory. Tests other than goldens pin scene facts: agent_tools.rs asserts "entity_count": 2 for hello; alloc_free.rs requires 0 allocations/frame for Hello. Fix: add rows for tests/{golden,agent_tools,alloc_free}.rs and a sentence "adding entities to an example game changes its dump (agent_tools.rs) and must stay allocation-free (alloc_free.rs)".
3. Rule 5 / "Before you finish" never say which runs are in the golden table (only prism_demo and prism_arena; hello is not). Fix: say so; then an agent knows up front that a hello change cannot move a golden.
4. Rule 4 does not say that Transform/Velocity/Collider/RigidBody/Lifetime/Tilemap are already hashed (engine.rs:346+). Fix: one sentence.
5. `cargo test --workspace` stops at the first failing test binary, so alloc_free and golden did not run in my first pass; AGENTS.md says it "includes every golden run". Fix: write `cargo test --workspace --no-fail-fast`.
6. AGENTS.md says errors carry "fix:" lines; the failing test (agent_tools.rs:446) printed the whole world JSON and did not say which of its two conditions failed or what to do. Fix: separate asserts with messages ("hello now has 3 entities: update this number") and limit the "fix:" promise in AGENTS.md to CLI/script/map errors.
7. No guidance on adding a physical object: the spawn_dynamic_rect helper appears in the example but AGENTS.md does not say what it creates (Transform, Velocity, Collider, RigidBody, Sprite z=5), what mass means, or how dynamic bodies push each other; docs/PHYSICS.md is silent too. Fix: a short "Common tasks" snippet (spawn a box, make it pushable/static/trigger).
8. How to unit-test a scene without the harness (Engine::new with Backend::Software, set_scene, step(0.0), set_input_script with ScriptedKey) is not in AGENTS.md; I copied it from alloc_free.rs / engine.rs tests. Fix: a 6-line example.
9. rustfmt does not reflow comments and max_width is 120 (rustfmt.toml); `cargo fmt --check` passed even with my 140-column comment, so nothing enforces it. Minor; mention in Before you finish if wanted.
10. Not said when editing a non-golden test's expected value is legitimate (I updated entity_count 2->3 because the scene intentionally changed).
11. Cold build ~1.5 min and cold test ~2.5 min; no hint, so an agent may think it hung. Minor.

### Guesses I had to make
- That "prism_hello" is the bin in hello.rs (confirmed by Cargo.toml).
- What "behave sensibly" means: I chose dynamic body, starts above ground, falls and rests, pushable by the player, standable, deterministic, still 0 allocs/frame, inside the initial camera view.
- Colour, size, mass and position (red 0xE63946, 40x40, mass 1.0, (160,100)) are arbitrary.

### Did I need anything AGENTS.md did not tell me?
Yes: (a) the existence and content of tests/agent_tools.rs and tests/alloc_free.rs; (b) that goldens do not include hello; (c) that built-in components are already hashed; (d) the Engine/ScriptedKey test pattern; (e) the name of the hello binary / its lack of autopilot. All of it was found by grepping the repo, not from AGENTS.md.
