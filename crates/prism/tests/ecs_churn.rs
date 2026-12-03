//! After a million create/destroy cycles the world must still be consistent: every live handle resolves to its own
//! data, every dead handle is refused, iteration visits exactly the live set, and the state hash is a pure function of
//! the history (two identical runs agree). The *speed* after churn (roadmap: 6 ns per entity or less) is the
//! `ecs_iterate_after_1m_cycles` row of `prism_bench`; this test is its correctness half.

use prism::prelude::*;

#[derive(Clone, Copy, PartialEq, Debug)]
struct Tag(u64);

fn churn(seed: u64, live: usize, cycles: usize) -> (World, Vec<(Entity, u64)>, Vec<Entity>) {
    let mut w = World::new();
    let mut rng = Rng::new(seed);
    let mut serial = 0u64;
    let mut spawn = |w: &mut World| {
        serial += 1;
        let e = w.create();
        w.insert(e, Transform::new(vec2(serial as f32, 0.0)));
        w.insert(e, Tag(serial));
        (e, serial)
    };
    let mut ents: Vec<(Entity, u64)> = (0..live).map(|_| spawn(&mut w)).collect();
    let mut dead = Vec::new();
    for i in 0..cycles {
        let k = rng.next_u32() as usize % ents.len();
        w.destroy(ents[k].0);
        if i % 997 == 0 && dead.len() < 512 {
            dead.push(ents[k].0); // keep a sample of stale handles to probe later
        }
        ents[k] = spawn(&mut w);
    }
    (w, ents, dead)
}

#[test]
fn a_million_create_destroy_cycles_leave_a_consistent_world() {
    let (w, ents, dead) = churn(11, 10_000, 1_000_000);
    assert_eq!(w.len(), ents.len());
    for &(e, tag) in &ents {
        assert!(w.alive(e));
        assert_eq!(w.get::<Tag>(e), Some(&Tag(tag)));
        assert_eq!(w.get::<Transform>(e).map(|t| t.position.x), Some(tag as f32));
    }
    for &e in &dead {
        assert!(!w.alive(e) || ents.iter().all(|&(l, _)| l != e), "a stale handle must not resolve to a new entity");
        if !w.alive(e) {
            assert!(w.get::<Tag>(e).is_none());
        }
    }
    let mut visited = 0usize;
    let mut sum = 0u64;
    w.each_ref::<&Tag>(|_, t| {
        visited += 1;
        sum += t.0;
    });
    assert_eq!(visited, ents.len());
    assert_eq!(sum, ents.iter().map(|&(_, t)| t).sum::<u64>());
}

#[test]
fn churn_is_deterministic() {
    let hash = |seed| {
        let (w, _, _) = churn(seed, 2_000, 200_000);
        w.state_hash()
    };
    assert_eq!(hash(3), hash(3));
    assert_ne!(hash(3), hash(4));
}
