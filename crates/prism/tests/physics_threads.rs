//! The physics result must not depend on the thread count: the broadphase search is cut into fixed runs of bodies and
//! the runs' pairs are merged in order, so 1, 2 and 8 threads must give the same state hash after every step, the same
//! event stream and the same bodies. The scene is big enough (several thousand movers) to leave the "small scene,
//! search inline" path and to span many runs, and it mixes boxes, circles, triggers, a huge collider and static walls.

use prism::prelude::*;

fn scene(threads: usize) -> Engine {
    let mut e =
        Engine::new(EngineConfig { backend: Backend::Software, width: 320, height: 180, ..EngineConfig::default() })
            .unwrap();
    e.set_thread_count(threads);
    e.physics.config.gravity = vec2(0.0, 980.0);
    let w = 2400.0;
    e.spawn_static_rect(vec2(w / 2.0, 1200.0), vec2(w, 40.0), Color::WHITE, 0);
    e.spawn_static_rect(vec2(-20.0, 600.0), vec2(40.0, 1400.0), Color::WHITE, 0);
    e.spawn_static_rect(vec2(w + 20.0, 600.0), vec2(40.0, 1400.0), Color::WHITE, 0);
    // a collider far larger than the grid cap: it is tested against every body
    e.spawn_static_rect(vec2(w / 2.0, 100.0), vec2(40000.0, 30.0), Color::WHITE, 0);
    let mut rng = Rng::new(17);
    for i in 0..3000 {
        let x = rng.range(40.0, w - 40.0);
        let y = 1100.0 - (i / 40) as f32 * 18.0;
        let ent = if i % 5 == 0 {
            e.spawn_dynamic_rect(vec2(x, y), vec2(10.0 + (i % 7) as f32, 12.0), Color::WHITE, 1.0 + (i % 3) as f32)
        } else {
            e.spawn_dynamic_rect(vec2(x, y), vec2(14.0, 14.0), Color::WHITE, 1.0)
        };
        if i % 11 == 0 {
            // some bodies are circles
            if let Some(c) = e.world.get_mut::<Collider>(ent) {
                *c = Collider::circle(8.0);
            }
        }
    }
    for k in 0..6 {
        let t = e.world.create();
        e.world.insert(t, Transform::new(vec2(200.0 + k as f32 * 350.0, 1050.0)));
        e.world.insert(t, Collider { is_trigger: true, ..Collider::boxed(vec2(60.0, 60.0)) });
    }
    e
}

/// State hash after every 10th step plus a rolling hash of the event stream.
fn run(threads: usize, steps: usize) -> (Vec<u64>, u64) {
    let mut e = scene(threads);
    let mut hashes = Vec::new();
    let mut events = StateHasher::new();
    for s in 0..steps {
        let ev = e.physics.step(&mut e.world, 1.0 / 60.0);
        events.add_u64(ev.len() as u64);
        for x in &ev {
            match x {
                PhysicsEvent::Collision(c) => {
                    events.add_u64(c.a.pack());
                    events.add_u64(c.b.pack());
                    events.add_u32(c.depth.to_bits());
                }
                PhysicsEvent::Trigger(t) => {
                    events.add_u64(t.trigger.pack());
                    events.add_u64(t.other.pack());
                    events.add_u64(u64::from(t.entered));
                }
                PhysicsEvent::Fault(f) => events.add_u64(f.entity.pack()),
            }
        }
        if s % 10 == 9 {
            hashes.push(e.state_hash());
        }
    }
    (hashes, events.value())
}

/// What the original single-loop broadphase of the v0.5.0-baseline tag produced for this scene (recorded by running
/// this very scene on that tag): the chunked search must reproduce it exactly, at any thread count.
const BASELINE_HASHES: [u64; 12] = [
    13878619618429059483,
    10421130253333547353,
    6707558865233127160,
    12372888658064032072,
    6312817134391886243,
    5996657872344775821,
    8619363261524545556,
    12012695471212263769,
    8661196307578539527,
    15771910419471215585,
    6722494677326864568,
    4771103773645310750,
];
const BASELINE_EVENTS: u64 = 13105269107433016339;

#[test]
fn state_hash_and_events_are_equal_at_1_2_and_8_threads() {
    let reference = run(1, 120);
    assert_eq!((reference.0.as_slice(), reference.1), (&BASELINE_HASHES[..], BASELINE_EVENTS), "differs from baseline");
    for threads in [2, 8] {
        assert_eq!(run(threads, 120), reference, "{threads} threads differ from 1 thread");
    }
}

#[test]
fn the_scene_really_uses_the_parallel_path() {
    let mut e = scene(8);
    e.physics.step(&mut e.world, 1.0 / 60.0);
    assert!(e.physics.body_count() >= 3000, "bodies: {}", e.physics.body_count());
    #[cfg(feature = "parallel")]
    assert!(e.physics.thread_count() > 1);
}
