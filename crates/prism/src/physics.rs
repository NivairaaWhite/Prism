//! Prism physics: 2D rigid bodies without rotation (boxes + circles), built for platformers and
//! top-down games.
//!
//! * Broadphase: uniform spatial hash. Static-vs-static pairs are never generated.
//! * Solver: sub-stepped sequential impulses (restitution, Coulomb friction) with positional
//!   correction. Kinematic bodies push dynamic ones.
//! * Triggers (sensors), layers/masks, one-way platforms, ground/wall/ceiling contact flags,
//!   raycasts and AABB queries.
//! * Events are *returned* by [`Physics::step`] after the step completes, so handlers may freely
//!   create and destroy entities.
//!
//! # Determinism
//!
//! The step is bit-for-bit reproducible and mirrors the original C++ engine operation by
//! operation: the same float expressions in the same order (Rust never fuses multiply-adds), the
//! same iteration orders (bodies in the dense order of the `Collider`/`Transform` query, candidate
//! lists sorted, pair keys sorted whenever a hash container is iterated). Use
//! [`minf`]/[`maxf`]/[`clampf`] rather than `f32::min/max/clamp` when touching this code.
//!
//! # How a step reads the world
//!
//! `step` copies the state it needs for every collider into a flat `Vec<Body>`, runs all
//! sub-steps on those copies (cache-friendly, no per-contact component lookups) and writes the
//! result back with a handful of linear passes. Entities that have a rigid body and a velocity
//! but no usable collider are integrated directly in the world, exactly like the others.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

use crate::components::{BodyType, Collider, RigidBody, Shape, Transform, Velocity};
use crate::ecs::{Entity, NULL_ENTITY, World};
use crate::hash::StateHasher;
use crate::jobs::JobSystem;
use crate::types::{Rect, Vec2, clampf, maxf, minf, vec2};

/// A new solid contact began this step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollisionEvent {
    pub a: Entity,
    pub b: Entity,
    /// Points from `a` toward `b`.
    pub normal: Vec2,
    pub depth: f32,
}

/// `other` entered/left the sensor volume of `trigger`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TriggerEvent {
    pub trigger: Entity,
    pub other: Entity,
    /// `false` = exited (only sent while both entities are still alive).
    pub entered: bool,
}

/// A body held NaN/infinity (usually a game-logic bug such as dividing by zero). Physics repaired it
/// so the simulation stays valid: a bad position is restored to the last good one, a bad velocity
/// is zeroed, and a collider with non-finite geometry sits the step out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicsFault {
    pub entity: Entity,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PhysicsEvent {
    Collision(CollisionEvent),
    Trigger(TriggerEvent),
    Fault(PhysicsFault),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicsConfig {
    /// Pixels/s^2, +Y down.
    pub gravity: Vec2,
    pub substeps: i32,
    /// Solver iterations per substep.
    pub iterations: i32,
    /// Broadphase cell size.
    pub cell_size: f32,
    /// Penetration tolerated before correction.
    pub slop: f32,
    /// Fraction of penetration corrected per iteration.
    pub correction: f32,
    /// Contact "skin": touching within this distance counts.
    pub contact_margin: f32,
    /// Velocity clamp (limits tunnelling).
    pub max_speed: f32,
    /// Impacts slower than this don't bounce.
    pub restitution_threshold: f32,
    /// Opt-in: islands of dynamic bodies that stay at rest for [`sleep_delay`](Self::sleep_delay) seconds fall asleep
    /// (they stop being integrated and solved, but keep their contacts and events) and wake when something touches
    /// them, when the game moves them or changes their collider, when their support disappears, or on
    /// [`Physics::wake`]. Off by default: with it off the simulation is bit-identical to a build without the feature.
    /// Turning it on changes results (a sleeping body is held still), so it has its own goldens.
    pub sleeping: bool,
    /// Seconds a body must stay below the speed limits before its island may sleep.
    pub sleep_delay: f32,
    /// Fastest net linear speed (pixels/s, the distance a body really moved over a step divided by the step) that
    /// still counts as at rest. Net motion rather than velocity, because the solver leaves a residual velocity on
    /// bodies it holds in place inside a deep stack.
    pub sleep_linear: f32,
    /// Fastest net angular speed (radians/s) that still counts as at rest.
    pub sleep_angular: f32,
}

impl Default for PhysicsConfig {
    fn default() -> Self {
        PhysicsConfig {
            gravity: vec2(0.0, 980.0),
            substeps: 2,
            iterations: 6,
            cell_size: 64.0,
            slop: 0.2,
            correction: 0.8,
            contact_margin: 0.5,
            max_speed: 2400.0,
            restitution_threshold: 60.0,
            sleeping: false,
            sleep_delay: 0.5,
            sleep_linear: 12.0,
            sleep_angular: 0.2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    pub entity: Entity,
    pub point: Vec2,
    pub normal: Vec2,
    pub distance: f32,
}

/// Which colliders a raycast may hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RayFilter {
    pub layer_mask: u32,
    pub ignore: Entity,
    pub include_triggers: bool,
}

impl Default for RayFilter {
    fn default() -> Self {
        RayFilter { layer_mask: 0xFFFF_FFFF, ignore: NULL_ENTITY, include_triggers: false }
    }
}

/// For debug drawing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactPoint {
    pub point: Vec2,
    pub normal: Vec2,
}

// ───────────────────────────── hashing helpers ─────────────────────────────

/// A small, fast hasher for the contact and trigger sets. Iteration order of these containers
/// never reaches the simulation (everything that is iterated is sorted first), so the hash only has
/// to be quick and well distributed; the splitmix64 finaliser keeps pair keys from clustering in
/// the low bits.
#[derive(Default)]
struct FastHasher(u64);

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }
    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0 ^ v).wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(23);
    }
    #[inline]
    fn write_i64(&mut self, v: i64) {
        self.write_u64(v as u64);
    }
}

type FastBuild = BuildHasherDefault<FastHasher>;

/// An unordered pair of entities (packed handles, smaller first).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct PairKey {
    a: u64,
    b: u64,
}

impl PairKey {
    #[inline]
    fn new(x: Entity, y: Entity) -> PairKey {
        let (p, q) = (x.pack(), y.pack());
        if p < q { PairKey { a: p, b: q } } else { PairKey { a: q, b: p } }
    }
}

#[derive(Clone, Copy, Debug)]
struct TriggerPair {
    trigger: Entity,
    other: Entity,
}

#[inline]
fn cell_key(x: i32, y: i32) -> i64 {
    (i64::from(x) << 32) ^ i64::from(y as u32)
}

// ───────────────────────────── narrow phase ─────────────────────────────

#[derive(Clone, Copy)]
struct Manifold {
    /// From A toward B.
    normal: Vec2,
    depth: f32,
}

#[inline]
fn sgn1(v: f32) -> f32 {
    if v < 0.0 { -1.0 } else { 1.0 }
}

#[inline]
fn half_height(c: &Collider) -> f32 {
    if c.shape == Shape::Box { c.half_extents.y } else { c.radius }
}

#[inline]
fn half_vec(c: &Collider) -> Vec2 {
    if c.shape == Shape::Box { c.half_extents } else { vec2(c.radius, c.radius) }
}

fn box_box(ca: Vec2, ha: Vec2, cb: Vec2, hb: Vec2, margin: f32) -> Option<Manifold> {
    let d = cb - ca;
    let ox = ha.x + hb.x - d.x.abs();
    let oy = ha.y + hb.y - d.y.abs();
    if ox <= -margin || oy <= -margin {
        return None;
    }
    Some(if ox < oy {
        Manifold { normal: vec2(sgn1(d.x), 0.0), depth: ox }
    } else {
        Manifold { normal: vec2(0.0, sgn1(d.y)), depth: oy }
    })
}

fn circle_circle(ca: Vec2, ra: f32, cb: Vec2, rb: f32, margin: f32) -> Option<Manifold> {
    let d = cb - ca;
    let r = ra + rb;
    let lim = r + margin;
    let d2 = d.length_sq();
    if d2 >= lim * lim {
        return None;
    }
    let dist = d2.sqrt();
    let normal = if dist > 1e-6 { d / dist } else { vec2(0.0, -1.0) };
    Some(Manifold { normal, depth: r - dist })
}

/// Box A, circle B. The normal points from the box toward the circle.
fn box_circle(cbox: Vec2, h: Vec2, cc: Vec2, r: f32, margin: f32) -> Option<Manifold> {
    let lo = cbox - h;
    let hi = cbox + h;
    let closest = vec2(clampf(cc.x, lo.x, hi.x), clampf(cc.y, lo.y, hi.y));
    let diff = cc - closest;
    let d2 = diff.length_sq();
    if d2 > 1e-12 {
        let lim = r + margin;
        if d2 >= lim * lim {
            return None;
        }
        let dist = d2.sqrt();
        return Some(Manifold { normal: diff / dist, depth: r - dist });
    }
    // The circle's centre is inside the box: push out along the shallowest axis.
    let dx = h.x - (cc.x - cbox.x).abs();
    let dy = h.y - (cc.y - cbox.y).abs();
    Some(if dx < dy {
        Manifold { normal: vec2(sgn1(cc.x - cbox.x), 0.0), depth: dx + r }
    } else {
        Manifold { normal: vec2(0.0, sgn1(cc.y - cbox.y)), depth: dy + r }
    })
}

fn collide(a: &Collider, ca: Vec2, b: &Collider, cb: Vec2, margin: f32) -> Option<Manifold> {
    match (a.shape, b.shape) {
        (Shape::Box, Shape::Box) => box_box(ca, a.half_extents, cb, b.half_extents, margin),
        (Shape::Circle, Shape::Circle) => circle_circle(ca, a.radius, cb, b.radius, margin),
        (Shape::Box, Shape::Circle) => box_circle(ca, a.half_extents, cb, b.radius, margin),
        (Shape::Circle, Shape::Box) => {
            let m = box_circle(cb, b.half_extents, ca, a.radius, margin)?;
            Some(Manifold { normal: -m.normal, depth: m.depth })
        }
    }
}

/// Ray vs. box; returns the entry distance and surface normal.
fn ray_box(o: Vec2, d: Vec2, lo: Vec2, hi: Vec2, max_t: f32) -> Option<(f32, Vec2)> {
    if o.x >= lo.x && o.x <= hi.x && o.y >= lo.y && o.y <= hi.y {
        return Some((0.0, -d));
    }
    let mut tmin = 0.0_f32;
    let mut tmax = max_t;
    let mut n = Vec2::ZERO;
    for axis in 0..2 {
        let (oa, da, la, ha) = if axis == 1 { (o.y, d.y, lo.y, hi.y) } else { (o.x, d.x, lo.x, hi.x) };
        if da.abs() < 1e-8 {
            if oa < la || oa > ha {
                return None;
            }
            continue;
        }
        let inv = 1.0 / da;
        let mut t1 = (la - oa) * inv;
        let mut t2 = (ha - oa) * inv;
        let mut sgn = -1.0_f32;
        if t1 > t2 {
            std::mem::swap(&mut t1, &mut t2);
            sgn = 1.0;
        }
        if t1 > tmin {
            tmin = t1;
            n = if axis == 1 { vec2(0.0, sgn) } else { vec2(sgn, 0.0) };
        }
        tmax = minf(tmax, t2);
        if tmin > tmax {
            return None;
        }
    }
    Some((tmin, n))
}

fn ray_circle(o: Vec2, d: Vec2, c: Vec2, r: f32, max_t: f32) -> Option<(f32, Vec2)> {
    let m = o - c;
    let b = m.dot(d);
    let cc = m.length_sq() - r * r;
    if cc <= 0.0 {
        return Some((0.0, -d));
    }
    if b > 0.0 {
        return None;
    }
    let disc = b * b - cc;
    if disc < 0.0 {
        return None;
    }
    let t = -b - disc.sqrt();
    if t < 0.0 || t > max_t {
        return None;
    }
    Some((t, ((o + d * t) - c) / r))
}

#[inline]
fn finite_collider(c: &Collider) -> bool {
    c.half_extents.is_finite() && c.offset.is_finite() && c.radius.is_finite()
}

// ───────────────────────────── the simulation ─────────────────────────────

/// Per-collider working copy of the state a step needs. Positions, velocities and contact flags
/// live here during the step and are written back to the world at the end.
#[derive(Clone, Copy, Debug)]
struct Body {
    e: Entity,
    col: Collider,
    pos: Vec2,
    rot: f32,
    rb: Option<RigidBody>,
    vel: Option<Velocity>,
    inv_mass: f32,
    /// Dynamic or kinematic (has a velocity that integrates).
    movable: bool,
    prev_center: Vec2,
    aabb: Rect,
    /// Position and rotation when the step began: a sleeper candidate is judged by how far it really moved.
    start_pos: Vec2,
    start_rot: f32,
    /// Sleeping (see `PhysicsConfig::sleeping`): not integrated, not moved by the solver.
    asleep: bool,
}

impl Body {
    #[inline]
    fn center(&self) -> Vec2 {
        self.pos + self.col.offset
    }
}

/// Bodies per broadphase work unit. A constant, never derived from the thread count, so the split (and with it the
/// result) is the same on every machine.
const BROADPHASE_CHUNK: usize = 256;

/// Below this many bodies the candidate search is not worth waking threads for (the result is identical either way).
const BROADPHASE_PARALLEL_MIN: usize = 1024;

/// One run's output (and scratch) of the broadphase candidate search.
#[derive(Debug, Default)]
struct PairChunk {
    cand: Vec<u32>,
    solid: Vec<Pair>,
    trigger: Vec<Pair>,
}

/// Read-only view of everything the candidate search needs.
struct Broadphase<'a> {
    bodies: &'a [Body],
    grid: &'a CellGrid,
    ranges: &'a [[i32; 4]],
    large: &'a [u32],
    is_large: &'a [u8],
}

impl Broadphase<'_> {
    /// Pairs for the movable bodies `range`: for body `i`, its overlapping partners in ascending index order.
    fn run(&self, range: std::ops::Range<usize>, out: &mut PairChunk) {
        let PairChunk { cand, solid, trigger } = out;
        solid.clear();
        trigger.clear();
        let n = self.bodies.len() as u32;
        for i in range {
            let bi = &self.bodies[i];
            if !bi.movable {
                continue; // static bodies never initiate pairs
            }
            let i = i as u32;
            cand.clear();
            let mut consider = |j: u32| {
                if j == i || (self.bodies[j as usize].movable && j < i) {
                    return; // itself, or a pair that is generated from j's side
                }
                cand.push(j);
            };
            if self.is_large[i as usize] != 0 {
                for j in 0..n {
                    consider(j);
                }
            } else {
                let [x0, x1, y0, y1] = self.ranges[i as usize];
                for y in y0..=y1 {
                    for x in x0..=x1 {
                        for &j in self.grid.cell(cell_key(x, y)) {
                            consider(j);
                        }
                    }
                }
                for &j in self.large {
                    consider(j);
                }
            }
            // A body that spans several of our cells was listed once per cell: sort (deterministic order) and drop repeats.
            cand.sort_unstable();
            cand.dedup();

            for &j in cand.iter() {
                let bj = &self.bodies[j as usize];
                if !bi.aabb.overlaps(&bj.aabb) {
                    continue;
                }
                if (bi.col.layer & bj.col.mask) == 0 || (bj.col.layer & bi.col.mask) == 0 {
                    continue;
                }
                let (ti, tj) = (bi.col.is_trigger, bj.col.is_trigger);
                if ti && tj {
                    continue;
                }
                if ti || tj {
                    trigger.push(Pair { a: i, b: j });
                    continue;
                }
                if bi.inv_mass == 0.0 && bj.inv_mass == 0.0 {
                    continue; // nothing can move
                }
                solid.push(Pair { a: i, b: j });
            }
        }
    }
}

/// The broadphase grid: a flat, reusable multimap from cell key to the bodies whose box touches that cell.
///
/// Built in three steps per call (`begin`, `add` for every body/cell, `finish`) into a handful of `Vec`s that keep
/// their capacity, so steady-state frames never touch the allocator (a hash map of `Vec`s allocated one vector for
/// every cell a moving body entered for the first time). Cells are numbered in first-use order and the bodies of a
/// cell are listed in the order they were added (ascending body index); lookups only ever return those slices, so the
/// result does not depend on the hash function or the table size.
#[derive(Debug, Default)]
struct CellGrid {
    /// Open-addressing table (linear probing, load <= 1/2) of cell ids; `CELL_NONE` marks an empty slot.
    index: Vec<u32>,
    cells: Vec<GridCell>,
    /// `(cell id, body)` in the order added; turned into `entries` by `finish`.
    pending: Vec<(u32, u32)>,
    /// Bodies grouped by cell.
    entries: Vec<u32>,
}

#[derive(Clone, Copy, Debug)]
struct GridCell {
    key: i64,
    /// Start of this cell's run in `entries` (after `finish`).
    first: u32,
    count: u32,
    /// Position of this cell in `index`.
    slot: u32,
}

const CELL_NONE: u32 = u32::MAX;

#[inline]
fn hash_cell(key: i64) -> usize {
    ((key as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize
}

impl CellGrid {
    fn begin(&mut self) {
        if self.index.len() > (1 << 16) && self.cells.len() * 16 < self.index.len() {
            self.index = Vec::new(); // a one-off spike no longer needs its table
        } else {
            for c in &self.cells {
                self.index[c.slot as usize] = CELL_NONE;
            }
        }
        self.cells.clear();
        self.pending.clear();
        self.entries.clear();
    }

    fn clear(&mut self) {
        self.begin();
        self.index = Vec::new();
        self.cells = Vec::new();
        self.pending = Vec::new();
        self.entries = Vec::new();
    }

    fn grow(&mut self) {
        let len = (self.index.len() * 2).max(64);
        self.index.clear();
        self.index.resize(len, CELL_NONE);
        let mask = len - 1;
        for (id, c) in self.cells.iter_mut().enumerate() {
            let mut s = hash_cell(c.key) & mask;
            while self.index[s] != CELL_NONE {
                s = (s + 1) & mask;
            }
            self.index[s] = id as u32;
            c.slot = s as u32;
        }
    }

    #[inline]
    fn add(&mut self, key: i64, body: u32) {
        if (self.cells.len() + 1) * 2 > self.index.len() {
            self.grow();
        }
        let mask = self.index.len() - 1;
        let mut s = hash_cell(key) & mask;
        let id = loop {
            let id = self.index[s];
            if id == CELL_NONE {
                let id = self.cells.len() as u32;
                self.index[s] = id;
                self.cells.push(GridCell { key, first: 0, count: 0, slot: s as u32 });
                break id;
            }
            if self.cells[id as usize].key == key {
                break id;
            }
            s = (s + 1) & mask;
        };
        self.cells[id as usize].count += 1;
        self.pending.push((id, body));
    }

    /// Lays the added bodies out cell by cell. Walking `pending` backwards while moving each cell's write
    /// position down from its end keeps every run in insertion order.
    fn finish(&mut self) {
        let mut end = 0u32;
        for c in &mut self.cells {
            end += c.count;
            c.first = end;
        }
        self.entries.clear();
        self.entries.resize(end as usize, 0);
        for &(id, body) in self.pending.iter().rev() {
            let c = &mut self.cells[id as usize];
            c.first -= 1;
            self.entries[c.first as usize] = body;
        }
    }

    /// Sizes of every buffer, so tests can check that steady-state builds reuse them.
    #[cfg(test)]
    fn footprint(&self) -> (usize, usize, usize, usize) {
        (self.index.len(), self.cells.capacity(), self.pending.capacity(), self.entries.capacity())
    }

    #[inline]
    fn cell(&self, key: i64) -> &[u32] {
        if self.cells.is_empty() {
            return &[];
        }
        let mask = self.index.len() - 1;
        let mut s = hash_cell(key) & mask;
        loop {
            let id = self.index[s];
            if id == CELL_NONE {
                return &[];
            }
            let c = &self.cells[id as usize];
            if c.key == key {
                return &self.entries[c.first as usize..(c.first + c.count) as usize];
            }
            s = (s + 1) & mask;
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Pair {
    a: u32,
    b: u32,
}

/// What the solver records about contacts while it runs.
#[derive(Debug, Default)]
struct ContactLog {
    /// Pairs in contact at any point of this step.
    now: HashSet<PairKey, FastBuild>,
    /// First observation of each pair this step (filtered against last step's `now` at the end).
    fresh: Vec<CollisionEvent>,
    debug: Vec<ContactPoint>,
}

/// Per-entity sleep bookkeeping; only used while `PhysicsConfig::sleeping` is on.
#[derive(Clone, Copy, Debug)]
struct Sleeper {
    entity: Entity,
    /// Seconds spent below the speed limits.
    rest: f32,
    asleep: bool,
    /// Bodies that fell asleep together share an island number and wake together.
    island: u32,
    /// State when it fell asleep: a difference means the game moved it.
    pos: Vec2,
    rot: f32,
    col: Collider,
}

#[derive(Debug, Default)]
pub struct Physics {
    pub config: PhysicsConfig,

    bodies: Vec<Body>,
    /// Entity index -> index into `bodies` (`NO_BODY` when the entity has no body this step).
    body_of: Vec<u32>,
    solid_pairs: Vec<Pair>,
    trigger_pairs: Vec<Pair>,

    grid: CellGrid,
    /// Grid cell range `[x0, x1, y0, y1]` of every body's box, computed once per build and used by both passes.
    ranges: Vec<[i32; 4]>,
    large: Vec<u32>,
    is_large: Vec<u8>,
    chunks: Vec<PairChunk>,
    jobs: JobSystem,

    // Sleeping (all empty unless `config.sleeping`).
    sleepers: Vec<Option<Sleeper>>,
    asleep_list: Vec<Entity>,
    wake_requests: Vec<Entity>,
    wake_all: bool,
    wake_islands: Vec<u32>,
    sleep_gravity: Vec2,
    island_counter: u32,
    sleep_uf: Vec<u32>,
    sleep_ok: Vec<u8>,
    sleep_island_of: Vec<u32>,
    sleep_block: Vec<u8>,

    contacts_prev: HashSet<PairKey, FastBuild>,
    log: ContactLog,
    triggers_prev: HashMap<PairKey, TriggerPair, FastBuild>,
    triggers_now: HashMap<PairKey, TriggerPair, FastBuild>,
    exits: Vec<(PairKey, TriggerPair)>,
    faults: u64,

    // Scratch lists for sanitising.
    faulted: Vec<Entity>,
    zero_vel: Vec<Entity>,
}

const NO_BODY: u32 = u32::MAX;

/// Two distinct elements of a slice, as `(bodies[i], bodies[j])`.
#[inline]
fn pair_mut(bodies: &mut [Body], i: usize, j: usize) -> (&mut Body, &mut Body) {
    debug_assert!(i != j);
    if i < j {
        let (lo, hi) = bodies.split_at_mut(j);
        (&mut lo[i], &mut hi[0])
    } else {
        let (lo, hi) = bodies.split_at_mut(i);
        (&mut hi[0], &mut lo[j])
    }
}

/// One integration substep for one body; shared by bodies and by rigid bodies without a collider.
#[inline]
fn integrate_one(
    cfg: &PhysicsConfig,
    max2: f32,
    h: f32,
    rb: &RigidBody,
    v: &mut Velocity,
    pos: &mut Vec2,
    rot: &mut f32,
) {
    match rb.body_type {
        BodyType::Static => return,
        BodyType::Dynamic => {
            v.linear += cfg.gravity * (rb.gravity_scale * h);
            if rb.linear_damping > 0.0 {
                v.linear *= 1.0 / (1.0 + rb.linear_damping * h);
            }
            let s2 = v.linear.length_sq();
            if s2 > max2 {
                v.linear *= cfg.max_speed / s2.sqrt();
            }
        }
        BodyType::Kinematic => {}
    }
    *pos += v.linear * h;
    *rot += v.angular * h;
}

/// Records which side of `me` is touched: `n_toward_self` points from `other` toward `me`.
fn note_contact(me: &mut Body, other: &Body, n_toward_self: Vec2) {
    let Some(rb) = me.rb.as_mut() else { return };
    if n_toward_self.y < -0.7 {
        rb.on_ground = true;
        rb.ground_entity = other.e;
        rb.ground_velocity = other.vel.map_or(Vec2::ZERO, |v| v.linear);
    } else if n_toward_self.y > 0.7 {
        rb.on_ceiling = true;
    } else if n_toward_self.x > 0.7 {
        rb.on_wall_left = true;
    } else if n_toward_self.x < -0.7 {
        rb.on_wall_right = true;
    }
}

fn solve_pair(cfg: &PhysicsConfig, a: &mut Body, b: &mut Body, record_debug: bool, log: &mut ContactLog) {
    let Some(m) = collide(&a.col, a.center(), &b.col, b.center(), cfg.contact_margin) else { return };

    // One-way platforms: solid only for a mover that was above the surface and is not rising.
    if a.col.one_way != b.col.one_way {
        let a_is_platform = a.col.one_way;
        let (plat, mover) = if a_is_platform { (&*a, &*b) } else { (&*b, &*a) };
        let n_to_mover = if a_is_platform { m.normal } else { -m.normal };
        if mover.rb.is_some_and(|rb| rb.ignore_one_way_timer > 0.0) {
            return;
        }
        let rel_vy = mover.vel.map_or(0.0, |v| v.linear.y) - plat.vel.map_or(0.0, |v| v.linear.y);
        let mover_prev_bottom = mover.prev_center.y + half_height(&mover.col);
        let plat_prev_top = plat.prev_center.y - half_height(&plat.col);
        if n_to_mover.y > -0.5 || rel_vy < -1.0 || mover_prev_bottom > plat_prev_top + 1.5 {
            return;
        }
    }

    let inv_sum = a.inv_mass + b.inv_mass;
    if inv_sum <= 0.0 {
        return;
    }
    let n = m.normal;

    // Contact state flags (what is touching each body, and from which side).
    note_contact(a, b, -n);
    note_contact(b, a, n);

    if log.now.insert(PairKey::new(a.e, b.e)) {
        log.fresh.push(CollisionEvent { a: a.e, b: b.e, normal: n, depth: m.depth });
    }

    if record_debug {
        let ext = if b.col.shape == Shape::Box {
            n.x.abs() * b.col.half_extents.x + n.y.abs() * b.col.half_extents.y
        } else {
            b.col.radius
        };
        log.debug.push(ContactPoint { point: b.center() - n * ext, normal: n });
    }

    if a.asleep || b.asleep {
        return; // contact is reported, but a sleeping body is held still
    }

    // Positional correction.
    if m.depth > cfg.slop {
        let corr = (m.depth - cfg.slop) * cfg.correction / inv_sum;
        if a.inv_mass > 0.0 {
            a.pos -= n * (corr * a.inv_mass);
        }
        if b.inv_mass > 0.0 {
            b.pos += n * (corr * b.inv_mass);
        }
    }

    // Velocity response: restitution + Coulomb friction.
    let mut va = a.vel.map_or(Vec2::ZERO, |v| v.linear);
    let mut vb = b.vel.map_or(Vec2::ZERO, |v| v.linear);
    let mut rv = vb - va;
    let vn = rv.dot(n);
    if vn >= 0.0 {
        return; // separating
    }

    let ea = a.rb.map_or(0.0, |rb| rb.restitution);
    let eb = b.rb.map_or(0.0, |rb| rb.restitution);
    let mut e = maxf(ea, eb);
    if -vn < cfg.restitution_threshold {
        e = 0.0;
    }
    let jn = -(1.0 + e) * vn / inv_sum;
    va -= n * (jn * a.inv_mass);
    vb += n * (jn * b.inv_mass);

    rv = vb - va;
    let mut tangent = rv - n * rv.dot(n);
    let tl = tangent.length();
    if tl > 1e-6 {
        tangent = tangent / tl;
        let fa = a.rb.map_or(0.6, |rb| rb.friction);
        let fb = b.rb.map_or(0.6, |rb| rb.friction);
        let mu = (fa * fb).sqrt();
        let jt = clampf(-rv.dot(tangent) / inv_sum, -mu * jn, mu * jn);
        va -= tangent * (jt * a.inv_mass);
        vb += tangent * (jt * b.inv_mass);
    }
    if a.inv_mass > 0.0
        && let Some(v) = a.vel.as_mut()
    {
        v.linear = va;
    }
    if b.inv_mass > 0.0
        && let Some(v) = b.vel.as_mut()
    {
        v.linear = vb;
    }
}

impl Physics {
    pub fn new(config: PhysicsConfig) -> Self {
        Physics { config, ..Default::default() }
    }

    /// Threads for the broadphase candidate search; `1` (the default) runs everything inline, `0` picks from the
    /// hardware. Only changes speed: the result is bit-identical at every thread count (the search is cut into fixed
    /// runs of bodies whose output is merged in order). Small scenes are always searched inline.
    pub fn set_thread_count(&mut self, threads: usize) {
        self.jobs.set_thread_count(threads);
    }

    /// The thread count in effect (at least 1).
    pub fn thread_count(&self) -> usize {
        self.jobs.thread_count()
    }

    /// Advances the simulation by `dt` seconds and returns the events of the step in delivery
    /// order: new contacts, then trigger enter/exit, then faults. Faults are reported for every
    /// repaired entity; the engine drops those that were destroyed by an earlier handler.
    ///
    /// A non-positive or non-finite `dt` does nothing.
    pub fn step(&mut self, world: &mut World, dt: f32) -> Vec<PhysicsEvent> {
        let mut events = Vec::new();
        self.step_into(world, dt, &mut events);
        events
    }

    /// Like [`step`](Self::step), but the events are written into `events` (cleared first), so a caller that
    /// keeps the vector between steps does not allocate for them once it has reached its high-water mark.
    pub fn step_into(&mut self, world: &mut World, dt: f32, events: &mut Vec<PhysicsEvent>) {
        events.clear();
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }

        self.sanitize(world);
        self.faults += self.faulted.len() as u64;

        world.each::<&mut RigidBody>(|_, rb| {
            rb.on_ground = false;
            rb.on_ceiling = false;
            rb.on_wall_left = false;
            rb.on_wall_right = false;
            rb.ground_entity = NULL_ENTITY;
            rb.ground_velocity = Vec2::ZERO;
            rb.ignore_one_way_timer = maxf(0.0, rb.ignore_one_way_timer - dt);
        });

        self.gather_bodies(world);
        self.log.now.clear();
        self.log.fresh.clear();
        self.log.debug.clear();
        if self.config.sleeping {
            self.sleep_begin();
        } else if !self.sleepers.is_empty() {
            self.clear_sleep_state(); // the option was switched off: everything wakes
        }

        let substeps = self.config.substeps.max(1);
        let iterations = self.config.iterations.max(1);
        let h = dt / substeps as f32;
        let max2 = self.config.max_speed * self.config.max_speed;
        let loose_movers = self.count_loose_movers(world);

        for s in 0..substeps {
            for b in &mut self.bodies {
                b.prev_center = b.center();
            }
            let cfg = self.config;
            for b in &mut self.bodies {
                if let (Some(rb), Some(v)) = (&b.rb, &mut b.vel)
                    && !b.asleep
                {
                    integrate_one(&cfg, max2, h, rb, v, &mut b.pos, &mut b.rot);
                }
            }
            if loose_movers > 0 {
                let (body_of, bodies) = (&self.body_of, &self.bodies);
                world.each::<(&RigidBody, &mut Velocity, &mut Transform)>(|e, (rb, v, t)| {
                    if lookup(body_of, bodies, e).is_none() {
                        integrate_one(&cfg, max2, h, rb, v, &mut t.position, &mut t.rotation);
                    }
                });
            }
            let margin = cfg.contact_margin;
            for b in &mut self.bodies {
                b.aabb = Rect::from_center(b.center(), half_vec(&b.col)).expanded(margin);
            }
            self.build_pairs();
            if !self.asleep_list.is_empty() {
                self.sleep_wake_touched();
            }

            let Physics { config, bodies, solid_pairs, log, .. } = &mut *self;
            for it in 0..iterations {
                let record_debug = s == substeps - 1 && it == 0;
                for p in solid_pairs.iter() {
                    let (a, b) = pair_mut(bodies, p.a as usize, p.b as usize);
                    if (a.asleep || b.asleep) && !record_debug {
                        continue; // resting pairs are only observed once per step
                    }
                    solve_pair(config, a, b, record_debug, log);
                }
            }
        }

        if self.config.sleeping {
            self.sleep_end(dt);
        }
        self.write_back(world);

        // New contacts: first seen this step and not already touching last step.
        for ev in &self.log.fresh {
            if !self.contacts_prev.contains(&PairKey::new(ev.a, ev.b)) {
                events.push(PhysicsEvent::Collision(*ev));
            }
        }
        std::mem::swap(&mut self.contacts_prev, &mut self.log.now);

        self.trigger_events(world, events);

        for &e in &self.faulted {
            events.push(PhysicsEvent::Fault(PhysicsFault { entity: e }));
        }
    }

    /// Nearest collider hit by a ray, if any. `direction` need not be normalised.
    pub fn raycast(
        &self,
        world: &World,
        origin: Vec2,
        direction: Vec2,
        max_distance: f32,
        filter: &RayFilter,
    ) -> Option<RayHit> {
        let d = direction.normalized();
        if d.length_sq() < 0.5 {
            return None;
        }
        let mut best: Option<RayHit> = None;
        world.each_ref::<(&Collider, &Transform)>(|e, (c, t)| {
            if e == filter.ignore || (c.layer & filter.layer_mask) == 0 || (c.is_trigger && !filter.include_triggers) {
                return;
            }
            let limit = best.map_or(max_distance, |b| b.distance);
            let ctr = t.position + c.offset;
            let hit = match c.shape {
                Shape::Box => ray_box(origin, d, ctr - c.half_extents, ctr + c.half_extents, limit),
                Shape::Circle => ray_circle(origin, d, ctr, c.radius, limit),
            };
            if let Some((tt, nn)) = hit
                && tt <= limit
            {
                best = Some(RayHit { entity: e, point: origin + d * tt, normal: nn, distance: tt });
            }
        });
        best
    }

    /// Entities whose collider overlaps `area`.
    pub fn query_rect(&self, world: &World, area: Rect, layer_mask: u32) -> Vec<Entity> {
        let mut out = Vec::new();
        world.each_ref::<(&Collider, &Transform)>(|e, (c, t)| {
            if (c.layer & layer_mask) == 0 {
                return;
            }
            if Rect::from_center(t.position + c.offset, half_vec(c)).overlaps(&area) {
                out.push(e);
            }
        });
        out
    }

    /// Forgets contact/trigger history (e.g. after the world was cleared). Config is untouched.
    pub fn reset(&mut self) {
        self.contacts_prev.clear();
        self.log.now.clear();
        self.log.fresh.clear();
        self.log.debug.clear();
        self.triggers_prev.clear();
        self.triggers_now.clear();
        self.release_bodies();
        self.grid.clear();
        self.clear_sleep_state();
    }

    /// Cumulative number of non-finite values repaired (see [`PhysicsFault`]). Normally 0.
    pub fn faults(&self) -> u64 {
        self.faults
    }

    /// Persistent state that influences future steps (contact/trigger history, repair counter),
    /// for state hashes and snapshots. Unordered containers are hashed in sorted order.
    pub fn hash_state(&self, h: &mut StateHasher) {
        h.add_u64(self.faults);
        let mut keys: Vec<PairKey> = self.contacts_prev.iter().copied().collect();
        keys.sort_unstable();
        h.add_u64(keys.len() as u64);
        for k in &keys {
            h.add_u64(k.a);
            h.add_u64(k.b);
        }
        let mut trig: Vec<(PairKey, TriggerPair)> = self.triggers_prev.iter().map(|(k, v)| (*k, *v)).collect();
        trig.sort_unstable_by_key(|(k, _)| *k);
        h.add_u64(trig.len() as u64);
        for (k, t) in &trig {
            h.add_u64(k.a);
            h.add_u64(k.b);
            h.add_u64(t.trigger.pack());
            h.add_u64(t.other.pack());
        }
        if self.config.sleeping {
            // Rest timers and sleep flags steer future steps, so they are part of the state (only when the option is
            // on: with it off the hash is exactly what it was before the feature existed).
            h.add_u64(u64::from(self.island_counter));
            for s in self.sleepers.iter().flatten() {
                if lookup(&self.body_of, &self.bodies, s.entity).is_some() && (s.asleep || s.rest > 0.0) {
                    h.add_u64(s.entity.pack());
                    h.add_u32(s.rest.to_bits());
                    h.add_u32(u32::from(s.asleep));
                    h.add_u32(s.island);
                }
            }
        }
    }

    /// Colliders simulated by the last step.
    pub fn body_count(&self) -> usize {
        self.bodies.len()
    }

    /// Whether `e` is asleep (always `false` while `PhysicsConfig::sleeping` is off).
    pub fn is_asleep(&self, e: Entity) -> bool {
        self.sleepers.get(e.index as usize).and_then(|s| s.as_ref()).is_some_and(|s| s.entity == e && s.asleep)
    }

    /// Number of sleeping bodies.
    pub fn sleeping_count(&self) -> usize {
        self.asleep_list.len()
    }

    /// Wakes the island `e` sleeps in (and restarts its rest timer if it is awake); takes effect at the next step.
    /// Does nothing for an entity that is not simulated.
    pub fn wake(&mut self, e: Entity) {
        if self.config.sleeping {
            self.wake_requests.push(e);
        }
    }

    /// Wakes every sleeping body; takes effect at the next step.
    pub fn wake_all(&mut self) {
        self.wake_all = true;
    }

    pub fn debug_contacts(&self) -> &[ContactPoint] {
        &self.log.debug
    }

    // ───────────────────────── step internals ─────────────────────────

    /// Repairs non-finite state before anything reads it: NaN would otherwise poison the
    /// broadphase and linger in the world forever. Leaves the entities it repaired in
    /// `self.faulted`: one entry each, in a deterministic order.
    fn sanitize(&mut self, world: &mut World) {
        let Physics { faulted, zero_vel, .. } = self;
        faulted.clear();
        zero_vel.clear();
        world.each::<&mut Transform>(|e, t| {
            let mut bad = false;
            if !t.prev_position.is_finite() {
                t.prev_position = if t.position.is_finite() { t.position } else { Vec2::ZERO };
                bad = true;
            }
            if !t.position.is_finite() {
                t.position = t.prev_position;
                zero_vel.push(e);
                bad = true;
            }
            if !t.rotation.is_finite() {
                t.rotation = 0.0;
                bad = true;
            }
            if bad {
                faulted.push(e);
            }
        });
        for &e in zero_vel.iter() {
            if let Some(v) = world.get_mut::<Velocity>(e) {
                v.linear = Vec2::ZERO;
            }
        }
        world.each::<&mut Velocity>(|e, v| {
            if !v.linear.is_finite() || !v.angular.is_finite() {
                v.linear = Vec2::ZERO;
                v.angular = 0.0;
                faulted.push(e);
            }
        });
        // A collider with non-finite geometry cannot be placed in the broadphase, so
        // `gather_bodies` leaves it out of the step; it is reported here (every step it stays broken).
        world.each_ref::<&Collider>(|e, c| {
            if !finite_collider(c) {
                faulted.push(e);
            }
        });
        faulted.sort_unstable_by_key(|e| e.pack());
        faulted.dedup();
    }

    fn release_bodies(&mut self) {
        for b in &self.bodies {
            if let Some(slot) = self.body_of.get_mut(b.e.index as usize) {
                *slot = NO_BODY;
            }
        }
        self.bodies.clear();
    }

    fn gather_bodies(&mut self, world: &World) {
        self.release_bodies();
        let Physics { bodies, body_of, .. } = self;
        let rbs = world.pool::<RigidBody>();
        let vels = world.pool::<Velocity>();
        world.each_ref::<(&Collider, &Transform)>(|e, (c, t)| {
            if !finite_collider(c) {
                return; // reported by sanitize(); sits this step out
            }
            let rb = rbs.and_then(|p| p.find(e.index)).copied();
            let vel = vels.and_then(|p| p.find(e.index)).copied();
            let dynamic = vel.is_some() && rb.is_some_and(|r| r.body_type == BodyType::Dynamic);
            let kinematic = vel.is_some() && rb.is_some_and(|r| r.body_type == BodyType::Kinematic);
            let inv_mass = match rb {
                Some(r) if dynamic => 1.0 / if r.mass > 0.0 { r.mass } else { 1.0 },
                _ => 0.0,
            };
            let idx = e.index as usize;
            if body_of.len() <= idx {
                body_of.resize(idx + 1, NO_BODY);
            }
            body_of[idx] = bodies.len() as u32;
            bodies.push(Body {
                e,
                col: *c,
                pos: t.position,
                rot: t.rotation,
                start_pos: t.position,
                start_rot: t.rotation,
                rb,
                vel,
                inv_mass,
                movable: dynamic || kinematic,
                prev_center: Vec2::ZERO,
                aabb: Rect::default(),
                asleep: false,
            });
        });
    }

    /// Rigid bodies with a velocity that are not simulated as `Body`s (no collider, or one with
    /// non-finite geometry) still move; the step integrates them in the world.
    fn count_loose_movers(&self, world: &World) -> usize {
        let mut n = 0;
        world.each_ref::<(&RigidBody, &Velocity, &Transform)>(|e, (rb, _, _)| {
            if rb.body_type != BodyType::Static && lookup(&self.body_of, &self.bodies, e).is_none() {
                n += 1;
            }
        });
        n
    }

    /// Copies the final positions, velocities and contact flags back into the components.
    fn write_back(&self, world: &mut World) {
        let (body_of, bodies) = (&self.body_of, &self.bodies);
        world.each::<(&Collider, &mut Transform)>(|e, (_, t)| {
            if let Some(b) = lookup(body_of, bodies, e) {
                t.position = b.pos;
                t.rotation = b.rot;
            }
        });
        world.each::<&mut Velocity>(|e, v| {
            if let Some(bv) = lookup(body_of, bodies, e).and_then(|b| b.vel) {
                *v = bv;
            }
        });
        world.each::<&mut RigidBody>(|e, rb| {
            if let Some(brb) = lookup(body_of, bodies, e).and_then(|b| b.rb) {
                rb.on_ground = brb.on_ground;
                rb.on_ceiling = brb.on_ceiling;
                rb.on_wall_left = brb.on_wall_left;
                rb.on_wall_right = brb.on_wall_right;
                rb.ground_entity = brb.ground_entity;
                rb.ground_velocity = brb.ground_velocity;
            }
        });
    }

    // ───────────────────────── sleeping ─────────────────────────

    fn clear_sleep_state(&mut self) {
        self.sleepers.clear();
        self.asleep_list.clear();
        self.wake_requests.clear();
        self.wake_all = false;
        self.wake_islands.clear();
        self.island_counter = 0;
    }

    fn sleeper_mut(sleepers: &mut [Option<Sleeper>], e: Entity) -> Option<&mut Sleeper> {
        sleepers.get_mut(e.index as usize)?.as_mut().filter(|s| s.entity == e)
    }

    /// Start of a step: wakes islands whose body was moved, changed or removed from outside, or on request, and
    /// flags the bodies that stay asleep.
    fn sleep_begin(&mut self) {
        let Physics {
            config,
            bodies,
            body_of,
            sleepers,
            asleep_list,
            wake_requests,
            wake_all,
            wake_islands,
            sleep_gravity,
            ..
        } = self;
        wake_islands.clear();
        let gravity_changed = *sleep_gravity != config.gravity;
        *sleep_gravity = config.gravity;
        for &e in asleep_list.iter() {
            let Some(s) = Self::sleeper_mut(sleepers, e) else { continue };
            let unchanged = !gravity_changed
                && !*wake_all
                && lookup(body_of, bodies, e).is_some_and(|b| {
                    b.inv_mass > 0.0
                        && b.pos == s.pos
                        && b.rot == s.rot
                        && b.col == s.col
                        && b.vel.is_some_and(|v| v.linear == Vec2::ZERO && v.angular == 0.0)
                });
            if !unchanged {
                wake_islands.push(s.island);
            }
        }
        for &e in wake_requests.iter() {
            if let Some(s) = Self::sleeper_mut(sleepers, e) {
                if s.asleep {
                    wake_islands.push(s.island);
                } else {
                    s.rest = 0.0;
                }
            }
        }
        wake_requests.clear();
        *wake_all = false;
        self.wake_marked();
        let Physics { bodies, body_of, asleep_list, .. } = self;
        for &e in asleep_list.iter() {
            if let Some(&i) = body_of.get(e.index as usize)
                && i != NO_BODY
                && bodies[i as usize].e == e
            {
                bodies[i as usize].asleep = true;
            }
        }
    }

    /// Wakes every sleeper whose island is listed in `wake_islands`.
    fn wake_marked(&mut self) {
        if self.wake_islands.is_empty() {
            return;
        }
        self.wake_islands.sort_unstable();
        self.wake_islands.dedup();
        let Physics { bodies, body_of, sleepers, asleep_list, wake_islands, .. } = self;
        asleep_list.retain(|&e| {
            let Some(s) = Self::sleeper_mut(sleepers, e) else { return false };
            if wake_islands.binary_search(&s.island).is_err() {
                return true;
            }
            s.asleep = false;
            s.rest = 0.0;
            if let Some(&i) = body_of.get(e.index as usize)
                && i != NO_BODY
                && bodies[i as usize].e == e
            {
                bodies[i as usize].asleep = false;
            }
            false
        });
        wake_islands.clear();
    }

    /// After the pairs of a substep are known: a sleeper that something awake and able to move overlaps wakes up,
    /// together with the rest of its island.
    fn sleep_wake_touched(&mut self) {
        let Physics { bodies, solid_pairs, sleepers, wake_islands, .. } = self;
        wake_islands.clear();
        for p in solid_pairs.iter() {
            let (a, b) = (&bodies[p.a as usize], &bodies[p.b as usize]);
            if a.asleep == b.asleep {
                continue;
            }
            let (sleeper, other) = if a.asleep { (a, b) } else { (b, a) };
            let moving = other.inv_mass > 0.0 || other.vel.is_some_and(|v| v.linear != Vec2::ZERO || v.angular != 0.0);
            if other.movable
                && moving
                && let Some(s) = Self::sleeper_mut(sleepers, sleeper.e)
            {
                wake_islands.push(s.island);
            }
        }
        self.wake_marked();
    }

    /// End of a step, before the results are written back: advances rest timers, wakes sleepers that lost a
    /// contact, and puts islands whose members have all rested long enough to sleep (their velocity becomes zero).
    fn sleep_end(&mut self, dt: f32) {
        let Physics { config, bodies, sleepers, asleep_list, wake_islands, log, contacts_prev, .. } = self;
        let delay = maxf(0.0, config.sleep_delay);
        let (lin2, ang) = (config.sleep_linear * config.sleep_linear, config.sleep_angular);
        let mut any_ready = false;

        for b in bodies.iter() {
            if b.asleep || !b.movable || b.inv_mass <= 0.0 {
                continue;
            }
            let idx = b.e.index as usize;
            if sleepers.len() <= idx {
                sleepers.resize(idx + 1, None);
            }
            let slot = &mut sleepers[idx];
            if slot.as_ref().is_none_or(|s| s.entity != b.e) {
                *slot = Some(Sleeper {
                    entity: b.e,
                    rest: 0.0,
                    asleep: false,
                    island: 0,
                    pos: b.pos,
                    rot: b.rot,
                    col: b.col,
                });
            }
            let Some(s) = slot.as_mut() else { continue };
            // Judged by net motion over the step, not by the velocity left in the body: in a deep stack the solver
            // leaves a residual velocity on bodies that it holds in place, and those are at rest.
            let at_rest =
                (b.pos - b.start_pos).length_sq() <= lin2 * dt * dt && (b.rot - b.start_rot).abs() <= ang * dt;
            if at_rest {
                s.rest += dt;
                any_ready |= s.rest >= delay;
            } else {
                s.rest = 0.0;
            }
        }

        // A contact a sleeper had last step that is gone now (its support was removed or moved) wakes its island.
        if !asleep_list.is_empty() {
            wake_islands.clear();
            for k in contacts_prev.iter() {
                if log.now.contains(k) {
                    continue;
                }
                for packed in [k.a, k.b] {
                    let e = Entity { index: packed as u32, generation: (packed >> 32) as u32 };
                    if let Some(s) = Self::sleeper_mut(sleepers, e)
                        && s.asleep
                    {
                        wake_islands.push(s.island);
                    }
                }
            }
            self.wake_marked();
        }
        if !any_ready {
            return;
        }

        // Islands: dynamic bodies linked by overlapping pairs. An island may sleep when every member has rested long
        // enough and nothing in it touches a moving kinematic body.
        let Physics {
            bodies,
            solid_pairs,
            sleepers,
            asleep_list,
            island_counter,
            sleep_uf,
            sleep_ok,
            sleep_island_of,
            sleep_block,
            ..
        } = self;
        let n = bodies.len();
        sleep_uf.clear();
        sleep_uf.extend(0..n as u32);
        sleep_block.clear();
        sleep_block.resize(n, 0);
        let dynamic = |b: &Body| b.movable && b.inv_mass > 0.0;
        let moving = |b: &Body| b.vel.is_some_and(|v| v.linear != Vec2::ZERO || v.angular != 0.0);
        for p in solid_pairs.iter() {
            let (a, b) = (&bodies[p.a as usize], &bodies[p.b as usize]);
            match (dynamic(a), dynamic(b)) {
                (true, true) => {
                    let (ra, rb) = (uf_find(sleep_uf, p.a), uf_find(sleep_uf, p.b));
                    if ra != rb {
                        sleep_uf[ra.max(rb) as usize] = ra.min(rb);
                    }
                }
                (true, false) if b.movable && moving(b) => sleep_block[p.a as usize] = 1,
                (false, true) if a.movable && moving(a) => sleep_block[p.b as usize] = 1,
                _ => {}
            }
        }
        sleep_ok.clear();
        sleep_ok.resize(n, 1);
        for (i, b) in bodies.iter().enumerate() {
            if b.asleep || !dynamic(b) {
                continue;
            }
            let rested = sleepers
                .get(b.e.index as usize)
                .and_then(|s| s.as_ref())
                .is_some_and(|s| s.entity == b.e && s.rest >= delay);
            if !rested || sleep_block[i] != 0 {
                let r = uf_find(sleep_uf, i as u32);
                sleep_ok[r as usize] = 0;
            }
        }
        sleep_island_of.clear();
        sleep_island_of.resize(n, 0);
        for (i, b) in bodies.iter_mut().enumerate() {
            if b.asleep || !dynamic(b) {
                continue;
            }
            let r = uf_find(sleep_uf, i as u32) as usize;
            if sleep_ok[r] == 0 {
                continue;
            }
            if sleep_island_of[r] == 0 {
                *island_counter += 1;
                sleep_island_of[r] = *island_counter;
            }
            if let Some(s) = Self::sleeper_mut(sleepers, b.e) {
                s.asleep = true;
                s.island = sleep_island_of[r];
                s.pos = b.pos;
                s.rot = b.rot;
                s.col = b.col;
                asleep_list.push(b.e);
            }
            if let Some(v) = b.vel.as_mut() {
                *v = Velocity::default();
            }
            b.asleep = true;
        }
    }

    fn build_pairs(&mut self) {
        let Physics { config, bodies, grid, ranges, large, is_large, solid_pairs, trigger_pairs, jobs, chunks, .. } =
            self;
        solid_pairs.clear();
        trigger_pairs.clear();
        let n = bodies.len();
        if n == 0 {
            return;
        }

        grid.begin();
        ranges.clear();
        large.clear();
        is_large.clear();
        is_large.resize(n, 0);

        let inv_cs = 1.0 / config.cell_size;
        let to_cell = |v: f32| (clampf(v, -1e8, 1e8) * inv_cs).floor() as i32;

        for (i, b) in bodies.iter().enumerate() {
            let r = &b.aabb;
            let (x0, x1, y0, y1) = (to_cell(r.min.x), to_cell(r.max.x), to_cell(r.min.y), to_cell(r.max.y));
            ranges.push([x0, x1, y0, y1]);
            if (i64::from(x1) - i64::from(x0) + 1) * (i64::from(y1) - i64::from(y0) + 1) > 256 {
                large.push(i as u32); // huge collider: test against everything
                is_large[i] = 1;
                continue;
            }
            for y in y0..=y1 {
                for x in x0..=x1 {
                    grid.add(cell_key(x, y), i as u32);
                }
            }
        }
        grid.finish();

        // The candidate search is split into fixed runs of bodies. Each run writes its pairs to its own slot and the
        // slots are concatenated in run order, which is exactly the order a single loop would have produced: the
        // result does not depend on how many threads ran the runs.
        let nchunks = n.div_ceil(BROADPHASE_CHUNK);
        if chunks.len() < nchunks {
            chunks.resize_with(nchunks, PairChunk::default);
        }
        let search = Broadphase { bodies, grid, ranges, large, is_large };
        let work = |c: usize, piece: &mut [PairChunk]| {
            search.run(c * BROADPHASE_CHUNK..((c + 1) * BROADPHASE_CHUNK).min(n), &mut piece[0]);
        };
        if n >= BROADPHASE_PARALLEL_MIN {
            jobs.for_each_chunk_mut(&mut chunks[..nchunks], 1, work);
        } else {
            for (c, piece) in chunks[..nchunks].chunks_mut(1).enumerate() {
                work(c, piece);
            }
        }
        for out in &chunks[..nchunks] {
            solid_pairs.extend_from_slice(&out.solid);
            trigger_pairs.extend_from_slice(&out.trigger);
        }
    }

    /// Trigger overlaps are evaluated once, at the final positions of the step: enters in pair
    /// order, then exits (pairs that were overlapping last step) sorted by key.
    fn trigger_events(&mut self, world: &World, events: &mut Vec<PhysicsEvent>) {
        self.triggers_now.clear();
        for p in &self.trigger_pairs {
            let a = &self.bodies[p.a as usize];
            let b = &self.bodies[p.b as usize];
            match collide(&a.col, a.center(), &b.col, b.center(), 0.0) {
                Some(m) if m.depth > 0.0 => {}
                _ => continue,
            }
            let (trig, other) = if a.col.is_trigger { (a, b) } else { (b, a) };
            let k = PairKey::new(trig.e, other.e);
            if let std::collections::hash_map::Entry::Vacant(slot) = self.triggers_now.entry(k) {
                slot.insert(TriggerPair { trigger: trig.e, other: other.e });
                if !self.triggers_prev.contains_key(&k) {
                    events.push(PhysicsEvent::Trigger(TriggerEvent { trigger: trig.e, other: other.e, entered: true }));
                }
            }
        }
        self.exits.clear();
        for (k, v) in &self.triggers_prev {
            if !self.triggers_now.contains_key(k) {
                self.exits.push((*k, *v));
            }
        }
        self.exits.sort_unstable_by_key(|(k, _)| *k);
        for (_, v) in &self.exits {
            if world.alive(v.trigger) && world.alive(v.other) {
                events.push(PhysicsEvent::Trigger(TriggerEvent { trigger: v.trigger, other: v.other, entered: false }));
            }
        }
        std::mem::swap(&mut self.triggers_prev, &mut self.triggers_now);
    }
}

/// The body simulated for entity `e` this step, if any.
#[inline]
/// Union-find root with path halving.
fn uf_find(uf: &mut [u32], mut x: u32) -> u32 {
    while uf[x as usize] != x {
        let up = uf[uf[x as usize] as usize];
        uf[x as usize] = up;
        x = up;
    }
    x
}

fn lookup<'a>(body_of: &[u32], bodies: &'a [Body], e: Entity) -> Option<&'a Body> {
    let i = *body_of.get(e.index as usize)?;
    if i == NO_BODY {
        return None;
    }
    bodies.get(i as usize).filter(|b| b.e == e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::Transform;
    use crate::types::Rng;

    /// A world plus physics stepped at 60 Hz, collecting every event it emits.
    struct Sim {
        w: World,
        p: Physics,
        events: Vec<PhysicsEvent>,
    }

    impl Sim {
        fn new() -> Sim {
            Sim { w: World::new(), p: Physics::default(), events: Vec::new() }
        }

        fn step(&mut self, n: usize) {
            for _ in 0..n {
                self.w.each::<&mut Transform>(|_, t| t.prev_position = t.position);
                let ev = self.p.step(&mut self.w, 1.0 / 60.0);
                self.events.extend(ev);
            }
        }

        fn add_body(&mut self, pos: Vec2, c: Collider, rb: RigidBody, vel: Vec2) -> Entity {
            let e = self.w.create();
            self.w.insert(e, Transform::new(pos));
            self.w.insert(e, c);
            self.w.insert(e, rb);
            if rb.body_type != BodyType::Static {
                self.w.insert(e, Velocity { linear: vel, angular: 0.0 });
            }
            e
        }

        /// Static floor whose top surface is at `top`.
        fn floor(&mut self, top: f32) -> Entity {
            self.add_body(vec2(0.0, top + 20.0), Collider::boxed(vec2(3000.0, 20.0)), RigidBody::fixed(0.6), Vec2::ZERO)
        }

        fn boxed(&mut self, pos: Vec2, half: Vec2, friction: f32, restitution: f32) -> Entity {
            let rb = RigidBody { friction, restitution, ..RigidBody::dynamic(1.0) };
            self.add_body(pos, Collider::boxed(half), rb, Vec2::ZERO)
        }

        fn ball(&mut self, pos: Vec2, r: f32, friction: f32, restitution: f32) -> Entity {
            let rb = RigidBody { friction, restitution, ..RigidBody::dynamic(1.0) };
            self.add_body(pos, Collider::circle(r), rb, Vec2::ZERO)
        }

        fn tf(&self, e: Entity) -> Transform {
            *self.w.get::<Transform>(e).expect("transform")
        }
        fn vel(&mut self, e: Entity) -> &mut Velocity {
            self.w.get_mut::<Velocity>(e).expect("velocity")
        }
        fn rb(&mut self, e: Entity) -> &mut RigidBody {
            self.w.get_mut::<RigidBody>(e).expect("rigid body")
        }

        fn collisions_of(&self, e: Entity) -> usize {
            self.events.iter().filter(|ev| matches!(ev, PhysicsEvent::Collision(c) if c.a == e || c.b == e)).count()
        }
        fn triggers(&self, entered: bool) -> Vec<TriggerEvent> {
            self.events
                .iter()
                .filter_map(|ev| match ev {
                    PhysicsEvent::Trigger(t) if t.entered == entered => Some(*t),
                    _ => None,
                })
                .collect()
        }
    }

    fn near(a: f32, b: f32, eps: f32) {
        assert!((a - b).abs() <= eps, "{a} is not within {eps} of {b}");
    }

    #[test]
    fn box_comes_to_rest_on_floor() {
        let mut s = Sim::new();
        s.floor(380.0);
        let b = s.boxed(vec2(0.0, 100.0), vec2(16.0, 16.0), 0.4, 0.0);
        s.step(180);
        near(s.tf(b).position.y, 364.0, 0.6); // floor top (380) minus half height (16)
        assert!(s.vel(b).linear.y.abs() < 8.0);
        assert!(s.rb(b).on_ground);
        assert!(!s.rb(b).on_ceiling);
    }

    #[test]
    fn stack_is_stable() {
        let mut s = Sim::new();
        s.floor(380.0);
        let a = s.boxed(vec2(0.0, 364.0), vec2(16.0, 16.0), 0.6, 0.0);
        let b = s.boxed(vec2(0.0, 328.0), vec2(16.0, 16.0), 0.6, 0.0);
        let c = s.boxed(vec2(0.0, 292.0), vec2(16.0, 16.0), 0.6, 0.0);
        s.step(300);
        near(s.tf(a).position.y, 364.0, 1.5);
        near(s.tf(b).position.y, 332.0, 1.5); // 364 - 32
        near(s.tf(c).position.y, 300.0, 1.5);
        assert!([a, b, c].iter().all(|&e| s.tf(e).position.x.abs() < 1.0));
        assert!(s.vel(c).linear.length() < 10.0);
        assert!(s.rb(c).on_ground); // standing on the box below
        assert_eq!(s.rb(c).ground_entity, b);
    }

    #[test]
    fn restitution_matches_coefficient() {
        let mut s = Sim::new();
        s.floor(380.0);
        let b = s.ball(vec2(0.0, 100.0), 10.0, 0.0, 0.8);
        let (mut prev_vy, mut ratio) = (0.0_f32, -1.0_f32);
        for _ in 0..240 {
            s.step(1);
            let vy = s.vel(b).linear.y;
            if vy < 0.0 && prev_vy > 100.0 {
                ratio = -vy / prev_vy;
                break;
            }
            prev_vy = vy;
        }
        assert!(ratio > 0.0);
        near(ratio, 0.8, 0.07);

        let mut s2 = Sim::new(); // restitution 0: lands and stays down
        s2.floor(380.0);
        let c = s2.ball(vec2(0.0, 100.0), 10.0, 0.0, 0.0);
        let mut min_vy = 0.0_f32;
        for _ in 0..240 {
            s2.step(1);
            min_vy = min_vy.min(s2.vel(c).linear.y);
        }
        assert!(min_vy > -20.0);
    }

    #[test]
    fn friction_matches_coulomb() {
        let mut s = Sim::new();
        let floor = s.floor(380.0);
        s.rb(floor).friction = 0.5;
        let b = s.boxed(vec2(0.0, 364.0), vec2(16.0, 16.0), 0.5, 0.0); // mu = sqrt(0.5 * 0.5)
        s.step(30);
        s.vel(b).linear.x = 300.0;
        let x0 = s.tf(b).position.x;
        let mut n = 0;
        while s.vel(b).linear.x.abs() > 1.0 && n < 240 {
            s.step(1);
            n += 1;
        }
        let dist = s.tf(b).position.x - x0;
        near(dist, 300.0 * 300.0 / (2.0 * 0.5 * 980.0), 8.0); // v^2 / (2 mu g) = 91.8
        near(s.tf(b).position.y, 364.0, 0.6);
    }

    #[test]
    fn triggers_fire_once_and_do_not_block() {
        let mut s = Sim::new();
        s.p.config.gravity = Vec2::ZERO;
        let zone = s.add_body(Vec2::ZERO, Collider::sensor_box(vec2(50.0, 50.0)), RigidBody::fixed(0.6), Vec2::ZERO);
        let mover = s.boxed(vec2(-300.0, 0.0), vec2(10.0, 10.0), 0.4, 0.0);
        s.vel(mover).linear = vec2(200.0, 0.0);
        s.step(300); // 5 s: crosses the zone completely
        let (enters, exits) = (s.triggers(true), s.triggers(false));
        assert_eq!((enters.len(), exits.len()), (1, 1));
        assert!(enters.iter().chain(&exits).all(|t| t.trigger == zone && t.other == mover));
        near(s.tf(mover).position.x, -300.0 + 200.0 * 5.0, 1.0); // passed straight through

        // an entity destroyed while inside produces no exit event for a dead handle
        let inside = s.boxed(Vec2::ZERO, vec2(5.0, 5.0), 0.4, 0.0);
        s.vel(inside).linear = Vec2::ZERO;
        s.step(5);
        assert_eq!(s.triggers(true).len(), 2);
        s.w.destroy(inside);
        s.step(5);
        assert_eq!(s.triggers(false).len(), 1);
    }

    #[test]
    fn layers_and_masks() {
        let mut s = Sim::new();
        let plat = Collider { layer: 1, mask: 1, ..Collider::boxed(vec2(100.0, 10.0)) };
        s.add_body(vec2(0.0, 300.0), plat, RigidBody::fixed(0.6), Vec2::ZERO);
        let ghost = Collider { layer: 2, mask: 2, ..Collider::boxed(vec2(10.0, 10.0)) };
        let g = s.add_body(vec2(0.0, 100.0), ghost, RigidBody::dynamic(1.0), Vec2::ZERO);
        let solid = Collider::boxed(vec2(10.0, 10.0)); // layer 1, mask all
        let c = s.add_body(vec2(40.0, 100.0), solid, RigidBody::dynamic(1.0), Vec2::ZERO);
        s.step(90);
        assert!(s.tf(g).position.y > 400.0); // fell straight through
        near(s.tf(c).position.y, 280.0, 0.8); // landed on the platform (top 290 - 10)
    }

    #[test]
    fn one_way_platforms() {
        let mut s = Sim::new();
        s.floor(900.0);
        let plat = Collider { one_way: true, ..Collider::boxed(vec2(100.0, 10.0)) };
        s.add_body(vec2(0.0, 300.0), plat, RigidBody::fixed(0.6), Vec2::ZERO); // top surface at y = 290

        let rb = RigidBody::dynamic(1.0);
        let b10 = Collider::boxed(vec2(10.0, 10.0));
        let above = s.add_body(vec2(-50.0, 150.0), b10, rb, Vec2::ZERO);
        let below = s.add_body(vec2(50.0, 500.0), b10, rb, vec2(0.0, -900.0)); // jumps up through it
        let mut passed = false;
        for _ in 0..300 {
            s.step(1);
            passed |= s.tf(below).position.y < 290.0;
        }
        assert!(passed); // rose through the platform from below
        near(s.tf(above).position.y, 280.0, 0.8); // landed on top
        near(s.tf(below).position.y, 280.0, 0.8); // came back down and landed on top too
        assert!(s.rb(above).on_ground && s.rb(below).on_ground);

        s.rb(above).ignore_one_way_timer = 0.4; // drop through
        s.step(120);
        assert!(s.tf(above).position.y > 700.0); // now resting on the floor below (top 900)
        near(s.tf(above).position.y, 890.0, 1.0);
    }

    #[test]
    fn kinematic_platform_carries_riders() {
        let mut s = Sim::new();
        let plat =
            s.add_body(vec2(0.0, 300.0), Collider::boxed(vec2(100.0, 10.0)), RigidBody::kinematic(), vec2(100.0, 0.0));
        let rider = s.boxed(vec2(0.0, 280.0), vec2(10.0, 10.0), 1.0, 0.0);
        s.step(60);
        near(s.tf(plat).position.x, 100.0, 1.0);
        near(s.tf(rider).position.x, s.tf(plat).position.x, 15.0); // carried along by friction
        near(s.tf(rider).position.y, 280.0, 1.0);
        assert!(s.rb(rider).on_ground);
        assert_eq!(s.rb(rider).ground_entity, plat);
        near(s.rb(rider).ground_velocity.x, 100.0, 0.5);
        near(s.vel(plat).linear.x, 100.0, 1e-4); // the platform itself is never slowed down
    }

    #[test]
    fn fast_bodies_do_not_tunnel() {
        for start_y in [0.0, -3000.0] {
            let mut s = Sim::new();
            s.add_body(vec2(0.0, 1000.0), Collider::boxed(vec2(300.0, 14.0)), RigidBody::fixed(0.6), Vec2::ZERO); // 28 px thick
            let b = s.boxed(vec2(0.0, start_y), vec2(14.0, 22.0), 0.4, 0.0);
            s.step(420);
            near(s.tf(b).position.y, 986.0 - 22.0, 1.0);
        }
    }

    #[test]
    fn circles_and_mixed_shapes() {
        let mut s = Sim::new();
        s.floor(600.0);
        s.add_body(vec2(0.0, 400.0), Collider::circle(30.0), RigidBody::fixed(0.0), Vec2::ZERO);
        let ball = s.ball(vec2(2.0, 300.0), 10.0, 0.0, 0.0);
        s.step(300);
        assert!(s.tf(ball).position.x > 25.0); // rolled off the bump instead of balancing
        near(s.tf(ball).position.y, 590.0, 1.0); // and came to rest on the floor

        let mut t = Sim::new(); // ball dropped onto the corner of a box slides off
        t.floor(600.0);
        t.add_body(vec2(0.0, 500.0), Collider::boxed(vec2(100.0, 10.0)), RigidBody::fixed(0.0), Vec2::ZERO);
        let b2 = t.ball(vec2(108.0, 400.0), 10.0, 0.0, 0.0);
        t.step(300);
        assert!(t.tf(b2).position.x > 115.0);
        near(t.tf(b2).position.y, 590.0, 1.0);

        let mut u = Sim::new(); // circle resting on a flat box
        u.add_body(vec2(0.0, 400.0), Collider::boxed(vec2(100.0, 10.0)), RigidBody::fixed(0.6), Vec2::ZERO);
        let b3 = u.ball(vec2(0.0, 300.0), 12.0, 0.4, 0.0);
        u.step(200);
        near(u.tf(b3).position.y, 390.0 - 12.0, 0.6);
    }

    #[test]
    fn raycast_hits_the_nearest_collider() {
        let mut s = Sim::new();
        let fixed = |s: &mut Sim, p: Vec2, c: Collider| s.add_body(p, c, RigidBody::fixed(0.6), Vec2::ZERO);
        let near_box = fixed(&mut s, vec2(100.0, 0.0), Collider::boxed(vec2(20.0, 20.0)));
        let far_box = fixed(&mut s, vec2(300.0, 0.0), Collider::boxed(vec2(20.0, 20.0)));
        let circ = fixed(&mut s, vec2(0.0, 200.0), Collider::circle(25.0));
        let any = RayFilter::default();
        let cast = |s: &Sim, o: Vec2, d: Vec2, max: f32, f: &RayFilter| s.p.raycast(&s.w, o, d, max, f);

        let h = cast(&s, Vec2::ZERO, vec2(1.0, 0.0), 1000.0, &any).expect("hit");
        assert_eq!(h.entity, near_box);
        near(h.distance, 80.0, 1e-3);
        near(h.normal.x, -1.0, 1e-4);
        near(h.point.x, 80.0, 1e-3);

        // un-normalized direction, ignore the nearest
        let skip = RayFilter { ignore: near_box, ..any };
        let h2 = cast(&s, Vec2::ZERO, vec2(5.0, 0.0), 1000.0, &skip).expect("hit");
        assert_eq!(h2.entity, far_box);
        near(h2.distance, 280.0, 1e-3);

        let h3 = cast(&s, Vec2::ZERO, vec2(0.0, 1.0), 1000.0, &any).expect("hit");
        assert_eq!(h3.entity, circ);
        near(h3.distance, 175.0, 1e-3);
        near(h3.normal.y, -1.0, 1e-4);

        assert!(cast(&s, Vec2::ZERO, vec2(1.0, 0.0), 50.0, &any).is_none()); // too short
        assert!(cast(&s, Vec2::ZERO, vec2(-1.0, 0.0), 1000.0, &any).is_none()); // wrong way
        assert!(cast(&s, Vec2::ZERO, vec2(1.0, 0.0), 1000.0, &RayFilter { layer_mask: 2, ..any }).is_none());
        assert!(cast(&s, Vec2::ZERO, Vec2::ZERO, 1000.0, &any).is_none()); // zero direction

        let inside = cast(&s, vec2(100.0, 0.0), vec2(1.0, 0.0), 1000.0, &any).expect("hit");
        assert_eq!(inside.distance, 0.0);

        let grazing = cast(&s, vec2(0.0, 19.0), vec2(1.0, 0.0), 1000.0, &any); // just inside the top/bottom extent
        assert_eq!(grazing.map(|h| h.entity), Some(near_box));
        assert!(cast(&s, vec2(0.0, 21.0), vec2(1.0, 0.0), 1000.0, &any).is_none()); // just outside
    }

    #[test]
    fn raycast_skips_triggers_unless_asked() {
        let mut s = Sim::new();
        let zone =
            s.add_body(vec2(100.0, 0.0), Collider::sensor_box(vec2(10.0, 10.0)), RigidBody::fixed(0.6), Vec2::ZERO);
        let wall = s.add_body(vec2(200.0, 0.0), Collider::boxed(vec2(10.0, 10.0)), RigidBody::fixed(0.6), Vec2::ZERO);
        let ray = |s: &Sim, include_triggers| {
            s.p.raycast(
                &s.w,
                Vec2::ZERO,
                vec2(1.0, 0.0),
                1000.0,
                &RayFilter { include_triggers, ..RayFilter::default() },
            )
            .map(|h| h.entity)
        };
        assert_eq!(ray(&s, false), Some(wall));
        assert_eq!(ray(&s, true), Some(zone));
    }

    #[test]
    fn query_rect_finds_overlapping_colliders() {
        let mut s = Sim::new();
        let a = s.add_body(Vec2::ZERO, Collider::boxed(vec2(10.0, 10.0)), RigidBody::fixed(0.6), Vec2::ZERO);
        let b = s.add_body(vec2(100.0, 0.0), Collider::circle(10.0), RigidBody::fixed(0.6), Vec2::ZERO);
        s.add_body(vec2(500.0, 500.0), Collider::boxed(vec2(10.0, 10.0)), RigidBody::fixed(0.6), Vec2::ZERO);
        let r = s.p.query_rect(&s.w, Rect::new(vec2(-20.0, -20.0), vec2(105.0, 20.0)), u32::MAX);
        assert_eq!(r, vec![a, b]);
        assert!(s.p.query_rect(&s.w, Rect::new(vec2(1000.0, 1000.0), vec2(1100.0, 1100.0)), u32::MAX).is_empty());
        assert!(s.p.query_rect(&s.w, Rect::new(vec2(-20.0, -20.0), vec2(105.0, 20.0)), 2).is_empty());
    }

    #[test]
    fn collision_begin_events_fire_once() {
        let mut s = Sim::new();
        s.floor(380.0);
        let b = s.boxed(vec2(0.0, 200.0), vec2(16.0, 16.0), 0.4, 0.0);
        s.step(240);
        assert_eq!(s.collisions_of(b), 1); // resting contact must not re-fire every step
    }

    fn run_physics_scenario() -> Vec<f32> {
        let mut s = Sim::new();
        s.floor(380.0);
        s.add_body(vec2(-400.0, 0.0), Collider::boxed(vec2(10.0, 2000.0)), RigidBody::fixed(0.6), Vec2::ZERO);
        s.add_body(vec2(400.0, 0.0), Collider::boxed(vec2(10.0, 2000.0)), RigidBody::fixed(0.6), Vec2::ZERO);
        let mut rng = Rng::new(2024);
        let mut es = Vec::new();
        for _ in 0..40 {
            let p = vec2(rng.range(-300.0, 300.0), rng.range(-600.0, 300.0));
            es.push(if rng.next01() < 0.5 {
                let half = vec2(rng.range(6.0, 18.0), rng.range(6.0, 18.0));
                s.boxed(p, half, 0.5, 0.3)
            } else {
                let r = rng.range(6.0, 16.0);
                s.ball(p, r, 0.3, 0.4)
            });
        }
        s.step(600);
        let mut out = Vec::new();
        for e in es {
            let (t, v) = (s.tf(e), *s.vel(e));
            out.extend([t.position.x, t.position.y, v.linear.x, v.linear.y]);
        }
        out
    }

    #[test]
    fn physics_is_deterministic() {
        let (a, b) = (run_physics_scenario(), run_physics_scenario());
        assert!(a.iter().map(|f| f.to_bits()).eq(b.iter().map(|f| f.to_bits())));
        assert!(a.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn handles_a_large_pile() {
        let mut s = Sim::new();
        s.floor(380.0);
        s.add_body(vec2(-300.0, 0.0), Collider::boxed(vec2(10.0, 3000.0)), RigidBody::fixed(0.6), Vec2::ZERO);
        s.add_body(vec2(300.0, 0.0), Collider::boxed(vec2(10.0, 3000.0)), RigidBody::fixed(0.6), Vec2::ZERO);
        let mut es = Vec::new();
        for row in 0..20 {
            for col in 0..15 {
                es.push(s.boxed(
                    vec2(-150.0 + col as f32 * 22.0, -400.0 - row as f32 * 22.0),
                    vec2(10.0, 10.0),
                    0.4,
                    0.0,
                ));
            }
        }
        s.step(300);
        for e in es {
            let p = s.tf(e).position;
            assert!(p.is_finite() && p.x.abs() < 295.0 && p.y < 372.0, "{p:?}"); // inside, above floor
        }
        assert_eq!(s.p.body_count(), 303); // 300 boxes + floor + two walls
    }

    #[test]
    fn repairs_non_finite_state() {
        let (nan, inf) = (f32::NAN, f32::INFINITY);
        let mut s = Sim::new();
        s.floor(380.0);
        let good = s.boxed(vec2(0.0, 350.0), vec2(10.0, 10.0), 0.4, 0.0);
        let bad_pos = s.ball(vec2(200.0, 100.0), 8.0, 0.4, 0.0);
        let bad_vel = s.ball(vec2(-200.0, 100.0), 8.0, 0.4, 0.0);
        let bad_col = s.ball(vec2(100.0, 100.0), 8.0, 0.4, 0.0);
        let both = s.ball(vec2(300.0, 100.0), 8.0, 0.4, 0.0);
        s.step(2); // everyone has a valid history
        s.w.get_mut::<Transform>(bad_pos).unwrap().position.x = nan;
        s.vel(bad_vel).linear = vec2(inf, nan);
        s.w.get_mut::<Collider>(bad_col).unwrap().radius = nan;
        s.w.get_mut::<Transform>(both).unwrap().position.y = inf;
        s.vel(both).linear.x = nan;

        s.events.clear();
        let before = s.p.faults();
        s.step(1);
        assert_eq!(s.p.faults() - before, 4); // one report per faulty entity, not per bad field
        let reported: Vec<Entity> = s
            .events
            .iter()
            .filter_map(|e| match e {
                PhysicsEvent::Fault(f) => Some(f.entity),
                _ => None,
            })
            .collect();
        assert_eq!(reported.len(), 4);
        assert!(!reported.contains(&good));

        s.step(120);
        let mut checked = 0;
        s.w.each_ref::<(&Transform, &Velocity)>(|_, (t, v)| {
            assert!(t.position.is_finite() && v.linear.is_finite());
            checked += 1;
        });
        assert_eq!(checked, 5);
        // the healthy body was never disturbed: it fell the 10 px to the floor and rests there
        near(s.tf(good).position.y, 380.0 - 10.0, 1.0);
        // the repaired ball with a valid collider falls onto the floor like any other
        assert!(s.rb(bad_pos).on_ground);
    }

    #[test]
    fn reset_forgets_contact_history() {
        let mut s = Sim::new();
        s.floor(380.0);
        let b = s.boxed(vec2(0.0, 300.0), vec2(10.0, 10.0), 0.4, 0.0);
        s.step(120);
        assert_eq!(s.collisions_of(b), 1); // landing is one "begin"; resting contact does not repeat it
        s.p.reset();
        assert_eq!(s.p.body_count(), 0);
        s.step(2);
        assert_eq!(s.collisions_of(b), 2); // history forgotten: the same resting contact reads as new
        assert_eq!(s.p.config.gravity.y, 980.0); // reset() leaves configuration alone
    }

    #[test]
    fn non_positive_or_non_finite_dt_does_nothing() {
        let mut s = Sim::new();
        let b = s.boxed(vec2(0.0, 0.0), vec2(5.0, 5.0), 0.4, 0.0);
        for dt in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(s.p.step(&mut s.w, dt).is_empty());
        }
        assert_eq!(s.tf(b).position, Vec2::ZERO);
        assert_eq!(s.p.body_count(), 0);
    }

    #[test]
    fn rigid_bodies_without_colliders_still_move() {
        let mut s = Sim::new();
        let e = s.w.create();
        s.w.insert(e, Transform::new(Vec2::ZERO));
        s.w.insert(e, RigidBody::dynamic(1.0));
        s.w.insert(e, Velocity { linear: vec2(60.0, 0.0), angular: 0.0 });
        s.step(60);
        let t = s.tf(e);
        assert!(t.position.x > 55.0 && t.position.y > 400.0, "{t:?}"); // drifts right and falls under gravity
        assert_eq!(s.p.body_count(), 0);
    }

    #[test]
    fn hash_state_tracks_contact_history() {
        let hash = |s: &Sim| {
            let mut h = StateHasher::new();
            s.p.hash_state(&mut h);
            h.value()
        };
        let mut s = Sim::new();
        s.floor(380.0);
        s.boxed(vec2(0.0, 300.0), vec2(10.0, 10.0), 0.4, 0.0);
        let airborne = hash(&s);
        s.step(120);
        let resting = hash(&s);
        assert_ne!(airborne, resting);
        s.p.reset();
        assert_eq!(hash(&s), airborne);
    }

    /// Steady-state steps reuse every buffer: nothing grows once the scene has settled.
    #[test]
    fn steady_state_steps_do_not_grow_buffers() {
        let mut s = Sim::new();
        s.floor(380.0);
        for i in 0..60 {
            s.boxed(vec2(-300.0 + i as f32 * 10.0, 300.0 - (i % 4) as f32 * 25.0), vec2(4.0, 4.0), 0.4, 0.0);
        }
        s.step(240);
        let caps = |p: &Physics| {
            (
                p.bodies.capacity(),
                p.solid_pairs.capacity(),
                p.trigger_pairs.capacity(),
                p.chunks.iter().map(|c| c.cand.capacity() + c.solid.capacity() + c.trigger.capacity()).sum::<usize>(),
                p.grid.footprint(),
                p.ranges.capacity(),
                p.exits.capacity(),
            )
        };
        let settled = caps(&s.p);
        s.step(240);
        assert_eq!(caps(&s.p), settled);
    }

    /// The flat grid answers exactly like a naive map of vectors: same members, in the order they were added,
    /// through table growth, key collisions and reuse across builds.
    #[test]
    fn cell_grid_matches_a_naive_multimap() {
        let mut g = CellGrid::default();
        let mut seed = 12345u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        for round in 0..6 {
            let n = [3usize, 40, 700, 5000, 20, 0][round];
            let span = [4i32, 6, 30, 90, 3, 1][round];
            g.begin();
            let mut naive: std::collections::BTreeMap<i64, Vec<u32>> = Default::default();
            for body in 0..n as u32 {
                for _ in 0..1 + next() % 3 {
                    let (x, y) = ((next() % span as u32) as i32 - span / 2, (next() % span as u32) as i32 - span / 2);
                    // every body is added to a given cell at most once, as the broadphase does
                    let list = naive.entry(cell_key(x, y)).or_default();
                    if list.last() != Some(&body) {
                        list.push(body);
                        g.add(cell_key(x, y), body);
                    }
                }
            }
            g.finish();
            for (k, v) in &naive {
                assert_eq!(g.cell(*k), v.as_slice(), "round {round} key {k}");
            }
            for probe in [cell_key(1000, 1000), cell_key(-1, 7777), 0, i64::MAX, i64::MIN] {
                if !naive.contains_key(&probe) {
                    assert!(g.cell(probe).is_empty());
                }
            }
        }
    }

    #[test]
    fn cell_grid_reuses_its_buffers() {
        let mut g = CellGrid::default();
        let build = |g: &mut CellGrid, shift: i32| {
            g.begin();
            for b in 0..500u32 {
                g.add(cell_key(b as i32 % 40 + shift, b as i32 / 40), b);
            }
            g.finish();
        };
        build(&mut g, 0);
        let settled = g.footprint();
        for shift in 1..50 {
            build(&mut g, shift); // the same shape moving over fresh cells, as a scrolling level does
            assert_eq!(g.footprint(), settled);
        }
    }
}
