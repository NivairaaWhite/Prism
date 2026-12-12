# Physics notes

What is in `prism::physics` beyond the C++ port's behaviour, and the rules that keep it deterministic.

## Allocation-free steps

A steady-state step touches the allocator zero times: the broadphase grid is a flat, reusable table (`CellGrid`: an
open-addressing index over a dense cell list, bodies grouped by cell), the contact/trigger sets keep their capacity,
and `Physics::step_into(world, dt, &mut events)` writes events into a buffer the caller keeps (`step` still returns a
fresh `Vec`). The engine uses `step_into` with its own buffer. A new high-water mark (more bodies or contacts than
ever before) may grow a buffer once. `crates/prism-games/tests/alloc_free.rs` enforces this for the sample games.

## Threads

`Physics::set_thread_count(n)` / `Engine::set_thread_count(n)` (default 1). The candidate search of the broadphase is
cut into fixed runs of 256 bodies; every run writes its own pair list and the lists are concatenated in run order, so
the pairs, the solver order and every hash are the same at any thread count (`tests/physics_threads.rs` pins the
baseline tag's hashes for a 3000-body scene at 1, 2 and 8 threads). Scenes under 1024 bodies are searched inline. The
solver itself is still serial.

## Sleeping bodies (opt-in)

`PhysicsConfig::sleeping` (default `false`; with it off the simulation is bit-identical to a build without the
feature, which the reference test and all goldens prove). When on:

* A dynamic body counts as at rest when it *moved* less than `sleep_linear` pixels/s (net, over the step) and rotated
  less than `sleep_angular` rad/s. Net motion rather than velocity, because the solver leaves a residual velocity on
  bodies it holds in place in a deep stack.
* Bodies linked by overlapping pairs form an island. After every member has rested for `sleep_delay` seconds (and no
  member touches a moving kinematic body) the island falls asleep: velocities become exactly zero, the bodies are not
  integrated or moved by the solver, but their contacts are still observed once per step, so `on_ground` and the like
  stay true and no contact begin/end events appear.
* An island wakes (as a whole) when something awake and able to move overlaps it, when the game changes a sleeper's
  position, rotation, velocity or collider, when gravity changes, when a body in it is destroyed or loses a contact
  (its support was removed or moved), on `Physics::wake(e)` / `wake_all()`, and when the option is turned off.
* `is_asleep(e)` and `sleeping_count()` report the state. The sleep state is part of the physics hash only while the
  option is on.
* Limits: one huge, dense island (for example 1,500 boxes in one heap) never sleeps while any single member keeps
  creeping; the broadphase still looks at sleeping bodies every step (a settled 1,200-box pile is about 30 % cheaper
  than awake, not free).

The sleeping goldens (`tests/physics_sleeping.rs`) were recorded from this implementation; they guard against
accidental change and are not a cross-check against another engine.
