//! Opt-in sleeping bodies (`PhysicsConfig::sleeping`).
//!
//! With the option off nothing changes (the physics reference test and the game goldens prove that). With it on, the
//! behaviour is pinned here: islands that rest long enough fall asleep and stay exactly where they are, keep reporting
//! their contacts without new begin events, and wake when touched, moved, changed, left without support, or asked
//! to. The final hashes at the bottom are this feature's own goldens (recorded from this implementation: they guard
//! against accidental change, they are not a cross-check with another engine) and must be equal at every thread count.

use prism::prelude::*;

const DT: f32 = 1.0 / 60.0;

fn engine(sleeping: bool) -> Engine {
    let mut e =
        Engine::new(EngineConfig { backend: Backend::Software, width: 160, height: 90, ..EngineConfig::default() })
            .unwrap();
    e.physics.config.sleeping = sleeping;
    e
}

fn run(e: &mut Engine, steps: usize) -> Vec<PhysicsEvent> {
    let mut all = Vec::new();
    for _ in 0..steps {
        all.extend(e.physics.step(&mut e.world, DT));
    }
    all
}

fn pos(e: &Engine, ent: Entity) -> Vec2 {
    e.world.get::<Transform>(ent).unwrap().position
}

/// A floor and a stack of `n` boxes standing on it (bottom first).
fn stack(e: &mut Engine, n: usize) -> (Entity, Vec<Entity>) {
    let floor = e.spawn_static_rect(vec2(400.0, 500.0), vec2(800.0, 40.0), Color::WHITE, 0);
    let boxes = (0..n)
        .map(|i| e.spawn_dynamic_rect(vec2(400.0, 470.0 - i as f32 * 20.0), vec2(20.0, 20.0), Color::WHITE, 1.0))
        .collect();
    (floor, boxes)
}

#[test]
fn off_by_default_and_never_asleep() {
    assert!(!PhysicsConfig::default().sleeping);
    let mut e = engine(false);
    let (_, boxes) = stack(&mut e, 4);
    run(&mut e, 600);
    assert_eq!(e.physics.sleeping_count(), 0);
    assert!(boxes.iter().all(|&b| !e.physics.is_asleep(b)));
}

#[test]
fn a_settled_stack_falls_asleep_and_stays_exactly_still() {
    let mut e = engine(true);
    let (_, boxes) = stack(&mut e, 5);
    run(&mut e, 240);
    assert_eq!(e.physics.sleeping_count(), 5, "the whole stack sleeps");
    assert!(boxes.iter().all(|&b| e.physics.is_asleep(b)));

    let before: Vec<Vec2> = boxes.iter().map(|&b| pos(&e, b)).collect();
    let events = run(&mut e, 240);
    let after: Vec<Vec2> = boxes.iter().map(|&b| pos(&e, b)).collect();
    assert_eq!(before, after, "a sleeping body is held still, bit for bit");
    assert!(events.is_empty(), "sleeping bodies produce no new contact events: {events:?}");
    // the contact flags survive sleep
    let bottom = e.world.get::<RigidBody>(boxes[0]).unwrap();
    assert!(bottom.on_ground);
    assert_eq!(e.world.get::<Velocity>(boxes[0]).unwrap().linear, Vec2::ZERO);
}

#[test]
fn sleeping_stays_close_to_the_awake_simulation() {
    let settle = |sleeping| {
        let mut e = engine(sleeping);
        let (_, boxes) = stack(&mut e, 5);
        run(&mut e, 300);
        boxes.iter().map(|&b| pos(&e, b)).collect::<Vec<_>>()
    };
    let (awake, asleep) = (settle(false), settle(true));
    for (a, s) in awake.iter().zip(&asleep) {
        assert!((*a - *s).length() < 1.0, "awake {a:?} vs sleeping {s:?}");
    }
}

#[test]
fn something_landing_on_a_sleeping_stack_wakes_all_of_it_and_it_sleeps_again() {
    let mut e = engine(true);
    let (_, boxes) = stack(&mut e, 4);
    run(&mut e, 240);
    assert_eq!(e.physics.sleeping_count(), 4);
    let dropped = e.spawn_dynamic_rect(vec2(402.0, 300.0), vec2(20.0, 20.0), Color::WHITE, 1.0);
    let mut woke_at = None;
    for step in 0..120 {
        run(&mut e, 1);
        if woke_at.is_none() && e.physics.sleeping_count() < 4 {
            woke_at = Some(step);
            assert_eq!(e.physics.sleeping_count(), 0, "the island wakes as a whole");
        }
    }
    assert!(woke_at.is_some(), "the landing box must wake the stack");
    run(&mut e, 300);
    assert_eq!(e.physics.sleeping_count(), 5, "five boxes sleep again");
    assert!(e.physics.is_asleep(dropped) && boxes.iter().all(|&b| e.physics.is_asleep(b)));
}

#[test]
fn changing_a_sleeper_from_outside_wakes_it() {
    let mut e = engine(true);
    let (_, boxes) = stack(&mut e, 1);
    let b = boxes[0];
    run(&mut e, 240);
    assert!(e.physics.is_asleep(b));

    // a velocity set by the game
    e.world.get_mut::<Velocity>(b).unwrap().linear = vec2(0.0, -300.0);
    run(&mut e, 5);
    assert!(!e.physics.is_asleep(b));
    assert!(pos(&e, b).y < 470.0 - 5.0, "it flew up: {:?}", pos(&e, b));
    run(&mut e, 300);
    assert!(e.physics.is_asleep(b), "and sleeps again once it has landed");

    // a teleport
    e.world.get_mut::<Transform>(b).unwrap().position = vec2(600.0, 300.0);
    run(&mut e, 5);
    assert!(!e.physics.is_asleep(b));
    assert!(pos(&e, b).y > 300.0, "it fell from the new place");

    // a collider change
    run(&mut e, 300);
    assert!(e.physics.is_asleep(b));
    e.world.get_mut::<Collider>(b).unwrap().half_extents = vec2(4.0, 4.0);
    run(&mut e, 2);
    assert!(!e.physics.is_asleep(b));
}

#[test]
fn losing_the_support_wakes_the_body() {
    let mut e = engine(true);
    let (floor, boxes) = stack(&mut e, 1);
    run(&mut e, 240);
    assert!(e.physics.is_asleep(boxes[0]));
    let y0 = pos(&e, boxes[0]).y;
    e.world.destroy(floor);
    run(&mut e, 60);
    assert!(!e.physics.is_asleep(boxes[0]));
    assert!(pos(&e, boxes[0]).y > y0 + 20.0, "it fell: {} -> {}", y0, pos(&e, boxes[0]).y);
}

#[test]
fn destroying_a_sleeper_wakes_what_it_shared_an_island_with() {
    let mut e = engine(true);
    let (_, boxes) = stack(&mut e, 3);
    run(&mut e, 240);
    assert_eq!(e.physics.sleeping_count(), 3);
    e.world.destroy(boxes[1]); // the middle one
    run(&mut e, 2);
    assert!(!e.physics.is_asleep(boxes[2]), "the box above the hole must be free to fall");
    run(&mut e, 120);
    assert!(pos(&e, boxes[2]).y > 470.0 - 20.0 - 1.0, "it dropped down to the floor");
}

#[test]
fn wake_and_wake_all() {
    let mut e = engine(true);
    let (_, boxes) = stack(&mut e, 2);
    run(&mut e, 240);
    assert_eq!(e.physics.sleeping_count(), 2);
    e.physics.wake(boxes[1]);
    run(&mut e, 1);
    assert_eq!(e.physics.sleeping_count(), 0, "waking one wakes its island");
    run(&mut e, 240);
    assert_eq!(e.physics.sleeping_count(), 2);
    e.physics.wake_all();
    run(&mut e, 1);
    assert_eq!(e.physics.sleeping_count(), 0);
}

#[test]
fn a_moving_platform_wakes_what_rests_on_it_and_blocks_sleep() {
    let mut e = engine(true);
    let platform = e.world.create();
    e.world.insert(platform, Transform::new(vec2(400.0, 500.0)));
    e.world.insert(platform, Collider::boxed(vec2(100.0, 10.0)));
    e.world.insert(platform, RigidBody::kinematic());
    e.world.insert(platform, Velocity::default());
    let b = e.spawn_dynamic_rect(vec2(400.0, 480.0), vec2(20.0, 20.0), Color::WHITE, 1.0);
    run(&mut e, 240);
    assert!(e.physics.is_asleep(b), "resting on an idle kinematic platform it sleeps");
    e.world.get_mut::<Velocity>(platform).unwrap().linear = vec2(40.0, 0.0);
    run(&mut e, 10);
    assert!(!e.physics.is_asleep(b), "the platform starts moving: it wakes");
    run(&mut e, 120);
    assert!(!e.physics.is_asleep(b), "and cannot sleep while carried");
    assert!(pos(&e, b).x > 410.0, "it rides along: {:?}", pos(&e, b));
}

#[test]
fn gravity_changes_and_switching_the_option_off_wake_everything() {
    let mut e = engine(true);
    let (_, boxes) = stack(&mut e, 2);
    run(&mut e, 240);
    assert_eq!(e.physics.sleeping_count(), 2);
    e.physics.config.gravity = vec2(0.0, -980.0);
    run(&mut e, 2);
    assert_eq!(e.physics.sleeping_count(), 0);

    let mut e = engine(true);
    let (_, boxes2) = stack(&mut e, 2);
    run(&mut e, 240);
    assert_eq!(e.physics.sleeping_count(), 2);
    e.physics.config.sleeping = false;
    run(&mut e, 1);
    assert_eq!(e.physics.sleeping_count(), 0);
    assert!(boxes2.iter().chain(&boxes).all(|&b| !e.physics.is_asleep(b)));
}

// ───────────────────────────── goldens ─────────────────────────────

fn pile(threads: usize, sleeping: bool) -> Engine {
    let mut e = engine(sleeping);
    e.set_thread_count(threads);
    let w = 5000.0;
    e.spawn_static_rect(vec2(w / 2.0, 1200.0), vec2(w, 40.0), Color::WHITE, 0);
    e.spawn_static_rect(vec2(-20.0, 600.0), vec2(40.0, 1400.0), Color::WHITE, 0);
    e.spawn_static_rect(vec2(w + 20.0, 600.0), vec2(40.0, 1400.0), Color::WHITE, 0);
    let mut rng = Rng::new(5);
    for i in 0..1200 {
        let x = rng.range(40.0, w - 40.0);
        e.spawn_dynamic_rect(vec2(x, 1100.0 - (i / 40) as f32 * 18.0), vec2(14.0, 14.0), Color::WHITE, 1.0);
    }
    e
}

/// Hashes of the 1200-box pile (over 1024 bodies, so the threaded broadphase runs when threads > 1) after 3 s, 6 s and 10 s with sleeping on, and how many bodies sleep at each point.
fn pile_record(threads: usize) -> ([u64; 3], [usize; 3]) {
    let mut e = pile(threads, true);
    let mut hashes = [0; 3];
    let mut asleep = [0; 3];
    for (k, steps) in [180usize, 180, 240].into_iter().enumerate() {
        run(&mut e, steps);
        hashes[k] = e.state_hash();
        asleep[k] = e.physics.sleeping_count();
    }
    (hashes, asleep)
}

#[test]
fn the_pile_goes_to_sleep_and_is_identical_at_1_2_and_8_threads() {
    let reference = pile_record(1);
    assert!(reference.1[2] > 1000, "most of the pile should sleep after 10 s: {:?}", reference.1);
    for threads in [2, 8] {
        assert_eq!(pile_record(threads), reference, "{threads} threads");
    }
    assert_eq!(reference, PILE_GOLDEN, "sleeping goldens changed: record {reference:?} only if the change is intended");
}

/// Recorded from this implementation (see the file header).
const PILE_GOLDEN: ([u64; 3], [usize; 3]) =
    ([1506643282873333137, 13971387935283460829, 15692213497672275337], [1148, 1148, 1148]);

#[test]
fn a_settled_pile_is_mostly_asleep() {
    let mut on = pile(1, true);
    run(&mut on, 600);
    let asleep = on.physics.sleeping_count();
    assert!(
        asleep as f32 > 0.8 * on.physics.body_count() as f32 - 10.0,
        "{asleep} of {} sleep",
        on.physics.body_count()
    );
}
