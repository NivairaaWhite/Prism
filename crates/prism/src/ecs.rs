//! Prism ECS.
//!
//! * Entities are generational handles: a stale handle to a recycled slot is detected.
//! * Components live in sparse-set pools: dense contiguous arrays, O(1) add/remove/lookup.
//! * [`World::each`](crate::ecs::World::each) iterates the *smallest* pool of the query densely and looks the entity up in
//!   the others; the visiting order is the dense order of that pool and is simulation state.
//! * Structural changes (create / destroy / insert / remove) cannot happen inside a query callback:
//!   the world is mutably borrowed for its duration. Collect entities first, then change the world.
//!   [`World::destroy`](crate::ecs::World::destroy) therefore needs no deferral machinery.
//!
//! ```
//! use prism::ecs::World;
//! struct Hp(i32);
//! struct Pos(f32);
//! let mut w = World::new();
//! let e = w.create();
//! w.insert(e, Hp(3));
//! w.insert(e, Pos(1.5));
//! w.each::<(&mut Hp, &Pos)>(|_, (hp, pos)| hp.0 += pos.0 as i32);
//! assert_eq!(w.get::<Hp>(e).unwrap().0, 4);
//! ```

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use crate::hash::StateHasher;

/// A generational entity handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Entity {
    pub index: u32,
    pub generation: u32,
}

impl Entity {
    /// The "no entity" handle (what `Entity::default()` returns).
    pub const NULL: Entity = Entity { index: u32::MAX, generation: 0 };

    #[inline]
    pub const fn valid(self) -> bool {
        self.index != u32::MAX
    }

    /// `generation << 32 | index`: a stable 64-bit identity, used by hashes and tie-breaks.
    #[inline]
    pub const fn pack(self) -> u64 {
        ((self.generation as u64) << 32) | self.index as u64
    }
}

impl Default for Entity {
    fn default() -> Self {
        Entity::NULL
    }
}

pub const NULL_ENTITY: Entity = Entity::NULL;

const NONE: u32 = u32::MAX;

/// Type-erased view of a component pool.
pub trait AnyPool: Any {
    fn remove(&mut self, index: u32);
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn entity_at(&self, dense: usize) -> u32;
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// A sparse-set pool of one component type.
pub struct Pool<T> {
    sparse: Vec<u32>,  // entity index -> dense index
    ents: Vec<Entity>, // dense index -> entity (with generation: no per-visit lookup)
    data: Vec<T>,      // dense component storage
}

impl<T> Default for Pool<T> {
    fn default() -> Self {
        Pool { sparse: Vec::new(), ents: Vec::new(), data: Vec::new() }
    }
}

impl<T> Pool<T> {
    #[inline]
    pub fn contains(&self, i: u32) -> bool {
        self.sparse.get(i as usize).is_some_and(|&d| d != NONE)
    }

    #[inline]
    pub fn find(&self, i: u32) -> Option<&T> {
        match self.sparse.get(i as usize) {
            Some(&d) if d != NONE => Some(&self.data[d as usize]),
            _ => None,
        }
    }

    #[inline]
    pub fn find_mut(&mut self, i: u32) -> Option<&mut T> {
        match self.sparse.get(i as usize) {
            Some(&d) if d != NONE => Some(&mut self.data[d as usize]),
            _ => None,
        }
    }

    /// Lookup for iteration. `d` is the dense position the caller is at in another pool. When both
    /// pools hold the same entities in the same order (the normal case for components added
    /// together and never removed separately) the entity sits at the same position here: one
    /// sequential read, no sparse-array lookup. Otherwise fall back to the sparse array.
    #[inline]
    fn find_near_ptr(&mut self, d: usize, i: u32) -> Option<*mut T> {
        if d < self.ents.len() && self.ents[d].index == i {
            return Some(&raw mut self.data[d]);
        }
        self.find_mut(i).map(|r| r as *mut T)
    }

    fn emplace(&mut self, e: Entity, value: T) -> &mut T {
        if let Some(&d) = self.sparse.get(e.index as usize).filter(|&&d| d != NONE) {
            let slot = &mut self.data[d as usize];
            *slot = value;
            return slot;
        }
        if e.index as usize >= self.sparse.len() {
            self.sparse.resize(e.index as usize + 1, NONE);
        }
        self.sparse[e.index as usize] = self.data.len() as u32;
        self.ents.push(e);
        self.data.push(value);
        self.data.last_mut().expect("just pushed")
    }

    /// Swap-remove; the last component takes the removed one's dense slot.
    fn remove_index(&mut self, i: u32) {
        let Some(&d) = self.sparse.get(i as usize).filter(|&&d| d != NONE) else { return };
        let d = d as usize;
        self.data.swap_remove(d);
        self.ents.swap_remove(d);
        if d < self.ents.len() {
            self.sparse[self.ents[d].index as usize] = d as u32;
        }
        self.sparse[i as usize] = NONE;
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// # Safety
    /// `p` must point to a live pool.
    #[inline]
    unsafe fn len_raw(p: *mut Self) -> usize {
        // SAFETY: caller contract.
        unsafe { (*p).data.len() }
    }

    /// # Safety
    /// `p` must point to a live pool and `d < len`.
    #[inline]
    unsafe fn handle_raw(p: *mut Self, d: usize) -> Entity {
        // SAFETY: caller contract.
        unsafe { (&(*p).ents)[d] }
    }

    /// # Safety
    /// `p` must point to a live pool and `d < len`.
    #[inline]
    unsafe fn slot_raw(p: *mut Self, d: usize) -> *mut T {
        // SAFETY: caller contract.
        unsafe { (*p).data.as_mut_ptr().add(d) }
    }

    /// # Safety
    /// `p` must point to a live pool.
    #[inline]
    unsafe fn near_raw(p: *mut Self, d: usize, i: u32) -> Option<*mut T> {
        // SAFETY: caller contract.
        unsafe { (&mut *p).find_near_ptr(d, i) }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Components in dense order.
    pub fn iter(&self) -> impl Iterator<Item = (Entity, &T)> {
        self.ents.iter().copied().zip(self.data.iter())
    }
}

impl<T: 'static> AnyPool for Pool<T> {
    fn remove(&mut self, index: u32) {
        self.remove_index(index);
    }
    fn len(&self) -> usize {
        self.data.len()
    }
    fn entity_at(&self, dense: usize) -> u32 {
        self.ents[dense].index
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// `TypeId` is already a hash: use it as-is.
#[derive(Default)]
struct IdHasher(u64);
impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 << 8) | u64::from(b);
        }
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = v;
    }
}
type IdMap<V> = HashMap<TypeId, V, BuildHasherDefault<IdHasher>>;

/// A human-readable label for an entity (see [`World::set_name`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Name(pub String);

type HashFn = Box<dyn Fn(&dyn AnyPool, u32, &mut StateHasher)>;

struct Tracked {
    type_id: TypeId,
    pool: usize,
    hash: HashFn,
}

#[derive(Default)]
pub struct World {
    generation: Vec<u32>,
    alive: Vec<bool>,
    free_list: Vec<u32>,
    pools: Vec<Box<dyn AnyPool>>,
    pool_index: IdMap<usize>,
    tracked: Vec<Tracked>,
    alive_count: usize,
}

impl World {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn create(&mut self) -> Entity {
        let idx = if let Some(i) = self.free_list.pop() {
            i
        } else {
            self.generation.push(0);
            self.alive.push(false);
            (self.generation.len() - 1) as u32
        };
        self.alive[idx as usize] = true;
        self.alive_count += 1;
        Entity { index: idx, generation: self.generation[idx as usize] }
    }

    /// Destroys the entity and all its components. Stale or already-dead handles are ignored.
    pub fn destroy(&mut self, e: Entity) {
        if !self.alive(e) {
            return;
        }
        for p in &mut self.pools {
            p.remove(e.index);
        }
        self.alive[e.index as usize] = false;
        self.generation[e.index as usize] += 1;
        self.free_list.push(e.index);
        self.alive_count -= 1;
    }

    #[inline]
    pub fn alive(&self, e: Entity) -> bool {
        let i = e.index as usize;
        i < self.generation.len() && self.alive[i] && self.generation[i] == e.generation
    }

    /// Number of live entities.
    pub fn len(&self) -> usize {
        self.alive_count
    }

    pub fn is_empty(&self) -> bool {
        self.alive_count == 0
    }

    /// Destroys every entity. Afterwards new entities are handed out lowest-index-first, exactly
    /// like a fresh world, so "clear + rebuild" reproduces the same indices (and therefore the same
    /// draw-order tie-breaks) as the first build. Generations are kept, so handles from before the
    /// clear stay detectably stale.
    pub fn clear(&mut self) {
        for i in 0..self.generation.len() {
            if self.alive[i] {
                self.destroy(Entity { index: i as u32, generation: self.generation[i] });
            }
        }
        self.free_list.sort_unstable_by(|a, b| b.cmp(a)); // last element = lowest index
    }

    /// Adds `component` to `e` (replacing an existing one of the same type) and returns it.
    ///
    /// # Panics
    /// If `e` is not alive.
    pub fn insert<T: 'static>(&mut self, e: Entity, component: T) -> &mut T {
        assert!(self.alive(e), "insert() on a dead entity");
        self.pool_mut::<T>().emplace(e, component)
    }

    #[inline]
    pub fn get<T: 'static>(&self, e: Entity) -> Option<&T> {
        if !self.alive(e) {
            return None;
        }
        self.pool::<T>()?.find(e.index)
    }

    #[inline]
    pub fn get_mut<T: 'static>(&mut self, e: Entity) -> Option<&mut T> {
        if !self.alive(e) {
            return None;
        }
        self.pool_mut_opt::<T>()?.find_mut(e.index)
    }

    #[inline]
    pub fn has<T: 'static>(&self, e: Entity) -> bool {
        self.get::<T>(e).is_some()
    }

    /// Removes one component from an entity (the entity stays alive).
    pub fn remove<T: 'static>(&mut self, e: Entity) {
        if !self.alive(e) {
            return;
        }
        if let Some(p) = self.pool_mut_opt::<T>() {
            p.remove_index(e.index);
        }
    }

    /// The pool for `T`, if any component of that type was ever added.
    pub fn pool<T: 'static>(&self) -> Option<&Pool<T>> {
        let &i = self.pool_index.get(&TypeId::of::<T>())?;
        self.pools[i].as_any().downcast_ref()
    }

    fn pool_mut_opt<T: 'static>(&mut self) -> Option<&mut Pool<T>> {
        let &i = self.pool_index.get(&TypeId::of::<T>())?;
        self.pools[i].as_any_mut().downcast_mut()
    }

    fn pool_slot<T: 'static>(&mut self) -> usize {
        *self.pool_index.entry(TypeId::of::<T>()).or_insert_with(|| {
            self.pools.push(Box::<Pool<T>>::default());
            self.pools.len() - 1
        })
    }

    fn pool_mut<T: 'static>(&mut self) -> &mut Pool<T> {
        let i = self.pool_slot::<T>();
        self.pools[i].as_any_mut().downcast_mut().expect("pool type matches its TypeId")
    }

    /// Raw pointer to the pool for `T`, for the query machinery.
    fn pool_ptr<T: 'static>(&self) -> Option<*mut Pool<T>> {
        let &i = self.pool_index.get(&TypeId::of::<T>())?;
        let p: &Pool<T> = self.pools[i].as_any().downcast_ref()?;
        Some(std::ptr::from_ref(p).cast_mut())
    }

    /// Visits every entity that has all components of the query `Q`, e.g.
    /// `world.each::<(&mut Transform, &Velocity)>(|entity, (t, v)| ...)`; a single component can be
    /// written without the tuple: `world.each::<&mut Lifetime>(|e, l| ...)`.
    ///
    /// The smallest pool drives the iteration (dense order), so the visiting order is deterministic.
    ///
    /// # Panics
    /// If the query names the same component type twice.
    pub fn each<Q: Query>(&mut self, f: impl for<'a> FnMut(Entity, Q::Item<'a>)) {
        // SAFETY: `&mut self` gives exclusive access; Q::run asserts its component types are distinct.
        unsafe { Q::run(self, f) }
    }

    /// Read-only [`each`](Self::each): works on a shared world.
    pub fn each_ref<Q: ReadOnlyQuery>(&self, f: impl for<'a> FnMut(Entity, Q::Item<'a>)) {
        // SAFETY: a read-only query only ever creates shared references.
        unsafe { Q::run(self, f) }
    }

    /// Number of entities matching a read-only query.
    pub fn count<Q: ReadOnlyQuery>(&self) -> usize {
        let mut n = 0;
        self.each_ref::<Q>(|_, _| n += 1);
        n
    }

    /// Every live entity, in index order.
    pub fn entities(&self) -> impl Iterator<Item = Entity> + '_ {
        (0..self.generation.len())
            .filter(|&i| self.alive[i])
            .map(|i| Entity { index: i as u32, generation: self.generation[i] })
    }

    pub fn set_name(&mut self, e: Entity, name: impl Into<String>) {
        self.insert(e, Name(name.into()));
    }

    /// The entity's [`Name`], or `""`.
    pub fn name(&self, e: Entity) -> &str {
        self.get::<Name>(e).map_or("", |n| n.0.as_str())
    }

    /// The first entity (in dense order) carrying this name.
    pub fn find_by_name(&self, name: &str) -> Option<Entity> {
        self.pool::<Name>()?.iter().find(|(_, n)| n.0 == name).map(|(e, _)| e)
    }

    // ---- state hashing (determinism checks, replays, rollback) ----

    /// Registers a component type for [`state_hash`](Self::state_hash). `fn_` feeds every field that
    /// influences the simulation. Registration order is part of the hash, so register in the same
    /// order on every machine (the engine does this for its own components). Registering a type
    /// again replaces its function and keeps its position.
    pub fn track<T: 'static>(&mut self, fn_: impl Fn(&T, &mut StateHasher) + 'static) {
        let pool = self.pool_slot::<T>();
        let hash: HashFn = Box::new(move |p, idx, h| {
            let p: &Pool<T> = p.as_any().downcast_ref().expect("tracked pool type");
            if let Some(c) = p.find(idx) {
                h.add_u32(1);
                fn_(c, h);
            } else {
                h.add_u32(0);
            }
        });
        let t = Tracked { type_id: TypeId::of::<T>(), pool, hash };
        match self.tracked.iter_mut().find(|old| old.type_id == t.type_id) {
            Some(old) => *old = t,
            None => self.tracked.push(t),
        }
    }

    /// Hash of every live entity (in index order), their generations, and all tracked components,
    /// plus the dense order of each tracked pool (iteration order is simulation state).
    pub fn state_hash(&self) -> u64 {
        let mut h = StateHasher::new();
        self.hash_into(&mut h);
        h.value()
    }

    pub fn hash_into(&self, h: &mut StateHasher) {
        h.add_u64(self.generation.len() as u64);
        for i in 0..self.generation.len() {
            h.add_u32(self.generation[i]);
            h.add_u32(u32::from(self.alive[i]));
            if !self.alive[i] {
                continue;
            }
            for t in &self.tracked {
                (t.hash)(self.pools[t.pool].as_ref(), i as u32, h);
            }
        }
        for t in &self.tracked {
            let p = self.pools[t.pool].as_ref();
            h.add_u64(p.len() as u64);
            for d in 0..p.len() {
                h.add_u32(p.entity_at(d));
            }
        }
    }
}

// ───────────────────────────── queries ─────────────────────────────

/// One term of a query: `&T` (shared) or `&mut T` (exclusive).
pub trait QueryTerm {
    type Comp: 'static;
    type Out<'a>;
    const MUTABLE: bool;
    /// # Safety
    /// `p` must point to a live component that no other reference aliases for `'a`.
    unsafe fn fetch<'a>(p: *mut Self::Comp) -> Self::Out<'a>;
}

impl<T: 'static> QueryTerm for &T {
    type Comp = T;
    type Out<'a> = &'a T;
    const MUTABLE: bool = false;
    #[inline]
    unsafe fn fetch<'a>(p: *mut T) -> &'a T {
        // SAFETY: guaranteed by the caller.
        unsafe { &*p }
    }
}

impl<T: 'static> QueryTerm for &mut T {
    type Comp = T;
    type Out<'a> = &'a mut T;
    const MUTABLE: bool = true;
    #[inline]
    unsafe fn fetch<'a>(p: *mut T) -> &'a mut T {
        // SAFETY: guaranteed by the caller.
        unsafe { &mut *p }
    }
}

/// A set of component terms: a tuple of `&T` / `&mut T`, or a single bare term.
pub trait Query {
    type Item<'a>;
    /// # Safety
    /// If any term is `&mut`, the caller must hold exclusive access to `world` for the whole call.
    #[doc(hidden)]
    unsafe fn run(world: &World, f: impl for<'a> FnMut(Entity, Self::Item<'a>));
}

/// A query made only of shared terms.
pub trait ReadOnlyQuery: Query {}

macro_rules! impl_query {
    ($(($T:ident, $pool:ident, $item:ident, $i:tt)),+) => {
        impl<$($T: QueryTerm),+> Query for ($($T,)+) {
            type Item<'a> = ($($T::Out<'a>,)+);

            unsafe fn run(world: &World, mut f: impl for<'a> FnMut(Entity, Self::Item<'a>)) {
                let ids = [$(TypeId::of::<$T::Comp>()),+];
                for x in 0..ids.len() {
                    for y in x + 1..ids.len() {
                        assert!(ids[x] != ids[y], "a query must not name the same component type twice");
                    }
                }
                $( let Some($pool) = world.pool_ptr::<$T::Comp>() else { return }; )+
                // SAFETY (whole body): the pools outlive this call and are distinct allocations
                // (distinct component types); `&mut` terms are exclusive because the caller holds
                // `&mut World` (see `run`'s contract); each term touches one dense slot.
                unsafe {
                    let sizes = [$( Pool::len_raw($pool) ),+];
                    let mut driver = 0;
                    for k in 1..sizes.len() {
                        if sizes[k] < sizes[driver] {
                            driver = k;
                        }
                    }
                    for d in 0..sizes[driver] {
                        let e = match driver { $( $i => Pool::handle_raw($pool, d), )+ _ => unreachable!() };
                        $(
                            let slot = if driver == $i { Some(Pool::slot_raw($pool, d)) } else { Pool::near_raw($pool, d, e.index) };
                            let Some(slot) = slot else { continue };
                            let $item = $T::fetch(slot);
                        )+
                        f(e, ($($item,)+));
                    }
                }
            }
        }
        impl<$($T: QueryTerm<Out<'static> = &'static <$T as QueryTerm>::Comp>),+> ReadOnlyQuery for ($($T,)+) {}
    };
}

impl_query!((A, pa, ia, 0));
impl_query!((A, pa, ia, 0), (B, pb, ib, 1));
impl_query!((A, pa, ia, 0), (B, pb, ib, 1), (C, pc, ic, 2));
impl_query!((A, pa, ia, 0), (B, pb, ib, 1), (C, pc, ic, 2), (D, pd, id, 3));
impl_query!((A, pa, ia, 0), (B, pb, ib, 1), (C, pc, ic, 2), (D, pd, id, 3), (E, pe, ie, 4));
impl_query!((A, pa, ia, 0), (B, pb, ib, 1), (C, pc, ic, 2), (D, pd, id, 3), (E, pe, ie, 4), (F, pf, if_, 5));

impl<T: 'static> Query for &T {
    type Item<'a> = &'a T;
    unsafe fn run(world: &World, mut f: impl for<'a> FnMut(Entity, &'a T)) {
        let Some(pool) = world.pool::<T>() else { return };
        for (e, c) in pool.iter() {
            f(e, c);
        }
    }
}
impl<T: 'static> ReadOnlyQuery for &T {}

impl<T: 'static> Query for &mut T {
    type Item<'a> = &'a mut T;
    unsafe fn run(world: &World, mut f: impl for<'a> FnMut(Entity, &'a mut T)) {
        let Some(pool) = world.pool_ptr::<T>() else { return };
        // SAFETY: exclusive access is the caller's contract; one dense slot per call.
        unsafe {
            for d in 0..Pool::len_raw(pool) {
                let e = Pool::handle_raw(pool, d);
                f(e, &mut *Pool::slot_raw(pool, d));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Clone)]
    struct A(i32);
    #[derive(Debug, PartialEq, Clone)]
    struct B(i32);
    #[derive(Debug, PartialEq, Clone)]
    struct C(i32);

    #[test]
    fn stale_handles_are_detected() {
        let mut w = World::new();
        let e = w.create();
        w.insert(e, A(1));
        w.destroy(e);
        assert!(!w.alive(e));
        assert!(w.get::<A>(e).is_none());
        let e2 = w.create();
        assert_eq!(e2.index, e.index, "slot is recycled");
        assert_ne!(e2.generation, e.generation);
        w.insert(e2, A(2));
        assert!(w.get::<A>(e).is_none(), "old handle must not see the new occupant");
        assert_eq!(w.get::<A>(e2), Some(&A(2)));
        w.destroy(e); // destroying through a stale handle is a no-op
        assert!(w.alive(e2));
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn insert_replaces_and_remove_detaches() {
        let mut w = World::new();
        let e = w.create();
        w.insert(e, A(1));
        w.insert(e, A(5));
        assert_eq!(w.get::<A>(e), Some(&A(5)));
        w.get_mut::<A>(e).unwrap().0 = 9;
        assert_eq!(w.get::<A>(e), Some(&A(9)));
        w.remove::<A>(e);
        assert!(!w.has::<A>(e));
        assert!(w.alive(e));
        w.remove::<B>(e); // never-used type: no-op
    }

    #[test]
    fn queries_visit_only_the_intersection() {
        let mut w = World::new();
        let mut want = Vec::new();
        for i in 0..20 {
            let e = w.create();
            w.insert(e, A(i));
            if i % 2 == 0 {
                w.insert(e, B(i * 10));
            }
            if i % 3 == 0 {
                w.insert(e, C(i * 100));
            }
            if i % 2 == 0 && i % 3 == 0 {
                want.push(e);
            }
        }
        let mut got = Vec::new();
        w.each_ref::<(&A, &B, &C)>(|e, (a, b, c)| {
            assert_eq!((a.0 * 10, a.0 * 100), (b.0, c.0));
            got.push(e);
        });
        got.sort_by_key(|e| e.index);
        assert_eq!(got, want);
        assert_eq!(w.count::<(&A, &B)>(), 10);
        assert_eq!(w.count::<&C>(), 7);
        assert_eq!(w.count::<(&A, &B, &C)>(), want.len());
        w.each::<(&mut A, &B)>(|_, (a, b)| a.0 += b.0);
        assert_eq!(w.get::<A>(want[0]), Some(&A(0)));
        assert_eq!(w.get::<A>(want[1]), Some(&A(66)));
    }

    #[test]
    fn query_order_is_the_smallest_pools_dense_order() {
        let mut w = World::new();
        let es: Vec<Entity> = (0..6).map(|_| w.create()).collect();
        for &e in &es {
            w.insert(e, A(0));
        }
        // B holds 3 entities, added in reverse: it is smaller, so it drives and sets the order.
        for &e in [es[4], es[2], es[0]].iter() {
            w.insert(e, B(0));
        }
        let mut order = Vec::new();
        w.each_ref::<(&A, &B)>(|e, _| order.push(e.index));
        assert_eq!(order, [4, 2, 0]);
        // Removing from a pool swap-moves its last element into the hole.
        w.remove::<B>(es[4]);
        order.clear();
        w.each_ref::<&B>(|e, _| order.push(e.index));
        assert_eq!(order, [0, 2]);
    }

    #[test]
    #[should_panic(expected = "same component type twice")]
    fn aliasing_queries_are_rejected() {
        let mut w = World::new();
        let e = w.create();
        w.insert(e, A(1));
        w.each::<(&mut A, &A)>(|_, _| {});
    }

    #[test]
    fn clear_restores_fresh_index_order() {
        let mut w = World::new();
        let first: Vec<Entity> = (0..5).map(|_| w.create()).collect();
        w.destroy(first[3]);
        w.destroy(first[1]);
        w.clear();
        assert_eq!(w.len(), 0);
        let again: Vec<u32> = (0..5).map(|_| w.create().index).collect();
        assert_eq!(again, [0, 1, 2, 3, 4], "clear + rebuild reuses indices lowest-first");
        assert!(!w.alive(first[0]), "handles from before the clear stay stale");
    }

    #[test]
    fn names() {
        let mut w = World::new();
        let a = w.create();
        let b = w.create();
        w.set_name(a, "Alice");
        w.set_name(b, "Bob");
        assert_eq!(w.name(a), "Alice");
        assert_eq!(w.find_by_name("Bob"), Some(b));
        assert_eq!(w.find_by_name("Nobody"), None);
        w.destroy(a);
        assert_eq!(w.name(a), "");
        assert_eq!(w.find_by_name("Alice"), None);
    }

    #[test]
    fn matches_a_reference_model_under_random_operations() {
        use crate::types::Rng;
        use std::collections::BTreeMap;
        let mut rng = Rng::new(2024);
        let mut w = World::new();
        let mut handles: Vec<Entity> = Vec::new();
        let mut model: BTreeMap<u64, (Option<i32>, Option<i32>)> = BTreeMap::new();
        for step in 0..20_000 {
            match rng.range_int(0, 5) {
                0 | 1 => {
                    let e = w.create();
                    handles.push(e);
                    model.insert(e.pack(), (None, None));
                }
                2 if !handles.is_empty() => {
                    let e = handles[rng.range_int(0, handles.len() as i32 - 1) as usize];
                    w.destroy(e);
                    model.remove(&e.pack());
                }
                3 if !handles.is_empty() => {
                    let e = handles[rng.range_int(0, handles.len() as i32 - 1) as usize];
                    if w.alive(e) {
                        w.insert(e, A(step));
                        model.get_mut(&e.pack()).unwrap().0 = Some(step);
                    }
                }
                4 if !handles.is_empty() => {
                    let e = handles[rng.range_int(0, handles.len() as i32 - 1) as usize];
                    if w.alive(e) {
                        w.insert(e, B(step));
                        model.get_mut(&e.pack()).unwrap().1 = Some(step);
                    }
                }
                _ if !handles.is_empty() => {
                    let e = handles[rng.range_int(0, handles.len() as i32 - 1) as usize];
                    w.remove::<A>(e);
                    if let Some(m) = model.get_mut(&e.pack()) {
                        m.0 = None;
                    }
                }
                _ => {}
            }
            if step % 997 == 0 {
                assert_eq!(w.len(), model.len());
                for &e in &handles {
                    let m = model.get(&e.pack());
                    assert_eq!(w.alive(e), m.is_some());
                    assert_eq!(w.get::<A>(e).map(|a| a.0), m.and_then(|m| m.0));
                    assert_eq!(w.get::<B>(e).map(|b| b.0), m.and_then(|m| m.1));
                }
                let mut seen = 0;
                w.each_ref::<(&A, &B)>(|_, _| seen += 1);
                assert_eq!(seen, model.values().filter(|m| m.0.is_some() && m.1.is_some()).count());
            }
        }
    }

    #[test]
    fn state_hash_tracks_components_dense_order_and_generations() {
        let build = |swap: bool| {
            let mut w = World::new();
            w.track::<A>(|a, h| h.add_i32(a.0));
            let e1 = w.create();
            let e2 = w.create();
            let (first, second) = if swap { (e2, e1) } else { (e1, e2) };
            w.insert(first, A(1));
            w.insert(second, A(2));
            (w, e1, e2)
        };
        let (a, ..) = build(false);
        let (b, ..) = build(false);
        assert_eq!(a.state_hash(), b.state_hash());
        let (c, ..) = build(true);
        assert_ne!(a.state_hash(), c.state_hash(), "dense order is simulation state");
        let (mut d, e1, _) = build(false);
        let before = d.state_hash();
        d.get_mut::<A>(e1).unwrap().0 = 3;
        assert_ne!(before, d.state_hash());
        d.get_mut::<A>(e1).unwrap().0 = 1;
        assert_eq!(before, d.state_hash());
        d.destroy(e1);
        let e = d.create();
        assert_eq!(e.index, e1.index);
        assert_ne!(before, d.state_hash(), "a recycled slot has a new generation");
    }

    #[test]
    fn tracking_a_type_again_keeps_its_position() {
        let mut w = World::new();
        w.track::<A>(|a, h| h.add_i32(a.0));
        w.track::<B>(|b, h| h.add_i32(b.0));
        let e = w.create();
        w.insert(e, A(1));
        w.insert(e, B(2));
        let before = w.state_hash();
        w.track::<A>(|a, h| h.add_i32(a.0)); // same function: nothing changes
        assert_eq!(before, w.state_hash());
        w.track::<A>(|a, h| h.add_i32(a.0 + 1));
        assert_ne!(before, w.state_hash());
    }
}
