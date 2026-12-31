//! Cycle collector for the `Rc` values of the scheduler VM and the portable VM.
//!
//! Crush frees values by reference counting, so a cycle (`a.push(a)`,
//! `m.me = m`, a closure that calls itself through its own cell, a JS child
//! that points back at its parent) would never be freed. This module finds
//! such cycles by *trial deletion*, as CPython's `gc` does, in safe Rust and
//! without enumerating roots:
//!
//! 1. Every container (array, vector, set, list, map, cell, function,
//!    record) is registered here, as a `Weak`, when it is made (the
//!    `Value::new_*` constructors do it).
//! 2. A collection upgrades the live ones and counts, for each, how many
//!    strong references come from *other containers in the same scan*.
//! 3. A container whose `Rc::strong_count` is higher than that is held from
//!    somewhere else: a VM stack or frame, a global, another green thread, a
//!    host capability, the embedder. Those are the roots; everything reachable
//!    from them is kept.
//! 4. What is left is reachable only from itself: garbage. Its contents are
//!    taken out, which breaks the cycles, and plain refcounting frees it.
//!
//! Anything this module can't see (a container that was never registered, a
//! container outside the scanned generation, a `RefCell` borrowed right now)
//! counts as an outside reference. So a gap can keep garbage alive; it can
//! never free a value that is still reachable.
//!
//! **Generations.** New containers are *young*. A young collection scans only
//! them (old containers count as outside references), and the survivors
//! become *old*. A full collection scans everything; it runs when the old
//! generation has grown fourfold since the last full one, and when a run
//! ends.
//!
//! **When.** The VMs call [`due`] between two instructions, where the VM holds
//! no `RefCell` borrow, and [`collect`] when it says so. An embedder can call
//! [`collect_full`] at any time it holds no borrow, for example after dropping
//! a VM.
//!
//! The registry is per OS thread, like `Rc` itself.

use std::cell::{Cell as StdCell, RefCell};
use std::collections::{HashMap, LinkedList};
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::{Rc, Weak};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::cosm_rt::RecordValue;
use crate::vm::{FuncValue, MapStore, Value};

type VecRc = RefCell<Vec<Value>>;
type ListRc = RefCell<LinkedList<Value>>;

enum Weakly {
    Vec(Weak<VecRc>),
    List(Weak<ListRc>),
    Map(Weak<RefCell<MapStore>>),
    Cell(Weak<RefCell<Value>>),
    Func(Weak<FuncValue>),
    Record(Weak<RecordValue>),
}

enum Strong {
    Vec(Rc<VecRc>),
    List(Rc<ListRc>),
    Map(Rc<RefCell<MapStore>>),
    Cell(Rc<RefCell<Value>>),
    Func(Rc<FuncValue>),
    Record(Rc<RecordValue>),
}

/// Counters for this thread, since it started (or since [`reset_stats`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CycleStats {
    /// Containers registered.
    pub registered: u64,
    /// Young collections run.
    pub young_collections: u64,
    /// Full collections run.
    pub full_collections: u64,
    /// Live containers looked at, over all collections.
    pub scanned: u64,
    /// Containers freed because they were only reachable from a cycle.
    pub freed: u64,
    /// Containers met during a full collection that were never registered
    /// (a construction path that bypasses `Value::new_*`). Should stay 0;
    /// such a container can keep a dead cycle alive.
    pub untracked: u64,
}

const YOUNG_THRESHOLD: usize = 10_000;
/// Smallest young length at which registration prunes dead entries.
const PRUNE_MIN: usize = 4 * YOUNG_THRESHOLD;
const MIN_FULL_THRESHOLD: usize = 100_000;
/// A full collection runs when the old generation has grown this many times
/// over since the last one, so a growing heap is scanned ~1.3 times in all.
const FULL_GROWTH: usize = 4;
/// How often (in VM steps) [`due`] looks at the registry.
const CHECK_EVERY: usize = 1024; // a power of two

/// The registration hot path in one thread-local: on/off (0 unknown, 1 off,
/// 2 on), the young generation and the registration count.
struct Hot {
    enabled: StdCell<u8>,
    young: RefCell<Vec<Weakly>>,
    registered: StdCell<u64>,
    /// Young length at which [`track`] drops dead entries itself, for a
    /// thread that makes values but never runs a VM (so never collects).
    prune_at: StdCell<usize>,
}

thread_local! {
    static HOT: Hot = const { Hot {
        enabled: StdCell::new(0),
        young: RefCell::new(Vec::new()),
        registered: StdCell::new(0),
        prune_at: StdCell::new(PRUNE_MIN),
    } };
    static OLD: RefCell<Vec<Weakly>> = const { RefCell::new(Vec::new()) };
    static NEXT_FULL: StdCell<usize> = const { StdCell::new(MIN_FULL_THRESHOLD) };
    static STATS: StdCell<CycleStats> = const { StdCell::new(CycleStats {
        registered: 0, young_collections: 0, full_collections: 0, scanned: 0, freed: 0, untracked: 0,
    }) };
    static COLLECTING: StdCell<bool> = const { StdCell::new(false) };
    /// Runs in progress on this thread (a print hook or a sequential
    /// `parallel_map` item runs nested inside its caller's run).
    static RUN_DEPTH: StdCell<usize> = const { StdCell::new(0) };
}

/// Whether registration and collection are on for this thread. On unless
/// `CRUSH_CYCLE_GC=0` is set or [`set_enabled`] turned it off.
pub fn enabled() -> bool {
    HOT.with(enabled_in)
}

#[inline]
fn enabled_in(h: &Hot) -> bool {
    match h.enabled.get() {
        2 => true,
        1 => false,
        _ => {
            let on = std::env::var("CRUSH_CYCLE_GC")
                .map(|v| v != "0")
                .unwrap_or(true);
            h.enabled.set(if on { 2 } else { 1 });
            on
        }
    }
}

/// Turn the collector on or off for this thread. Turning it off drops the
/// registry (nothing is freed; values keep their reference counts).
pub fn set_enabled(on: bool) {
    HOT.with(|h| {
        h.enabled.set(if on { 2 } else { 1 });
        if !on {
            h.young.borrow_mut().clear();
        }
    });
    if !on {
        OLD.with(|r| r.borrow_mut().clear());
    }
}

/// Steps between registry checks, minus one; 0 in stress mode. Global so
/// the per-step test in [`due`] is one relaxed load.
static CHECK_MASK: AtomicUsize = AtomicUsize::new(CHECK_EVERY - 1);
static STRESS: AtomicBool = AtomicBool::new(false);
static ENV: Once = Once::new();

/// Stress mode, for tests: [`due`] says yes at every step and every
/// collection is full. Process-wide. Also `CRUSH_CYCLE_STRESS=1`.
pub fn set_stress(on: bool) {
    STRESS.store(on, Ordering::Relaxed);
    CHECK_MASK.store(if on { 0 } else { CHECK_EVERY - 1 }, Ordering::Relaxed);
}

fn stress() -> bool {
    STRESS.load(Ordering::Relaxed)
}

fn read_env() {
    ENV.call_once(|| {
        if std::env::var_os("CRUSH_CYCLE_STRESS").is_some_and(|v| v != "0") {
            set_stress(true);
        }
    });
}

/// This thread's counters.
pub fn stats() -> CycleStats {
    let mut st = STATS.with(|s| s.get());
    st.registered = HOT.with(|h| h.registered.get());
    st
}

/// Zero this thread's counters.
pub fn reset_stats() {
    STATS.with(|s| s.set(CycleStats::default()));
    HOT.with(|h| h.registered.set(0));
}

fn bump(f: impl FnOnce(&mut CycleStats)) {
    STATS.with(|s| {
        let mut st = s.get();
        f(&mut st);
        s.set(st);
    });
}

/// Register a container that was just made. One `Weak` push.
#[inline]
pub fn track(v: &Value) {
    let w = match v {
        Value::Array(a) | Value::Vector(a) | Value::Set(a) => Weakly::Vec(Rc::downgrade(a)),
        Value::List(l) => Weakly::List(Rc::downgrade(l)),
        Value::Map(m) => Weakly::Map(Rc::downgrade(m)),
        Value::Cell(c) => Weakly::Cell(Rc::downgrade(c)),
        // Captures never change, so a function that captured no container
        // can't be on a cycle: skip it (most lambdas).
        Value::Func(f) if !captures_containers(f) => return,
        Value::Func(f) => Weakly::Func(Rc::downgrade(f)),
        Value::Record(r) => Weakly::Record(Rc::downgrade(r)),
        _ => return,
    };
    HOT.with(|h| {
        if enabled_in(h) {
            let mut young = h.young.borrow_mut();
            young.push(w);
            h.registered.set(h.registered.get() + 1);
            if young.len() >= h.prune_at.get() {
                // Nobody has collected for a while (no VM is running on this
                // thread): forget containers that are already gone, so the
                // registry stays proportional to what is alive.
                young.retain(Weakly::alive);
                h.prune_at.set((young.len() * 2).max(PRUNE_MIN));
            }
        }
    });
}

fn captures_containers(f: &FuncValue) -> bool {
    let mut any = false;
    f.captured
        .iter()
        .for_each(|v| edges(v, &mut |_| any = true));
    any
}

/// `v`, after registering it.
#[inline]
pub fn tracked(v: Value) -> Value {
    track(&v);
    v
}

/// Whether a collection should run now. `tick` is a step counter: the
/// registry is only looked at every `CHECK_EVERY` steps.
#[inline]
pub fn due(tick: usize) -> bool {
    tick & CHECK_MASK.load(Ordering::Relaxed) == 0 && due_slow()
}

#[cold]
fn due_slow() -> bool {
    HOT.with(|h| enabled_in(h) && (stress() || h.young.borrow().len() >= YOUNG_THRESHOLD))
}

/// Run the collection that is due: young, then full if the old generation
/// has grown enough since the last full one. Returns how many containers were
/// freed. Call it only where no `RefCell` borrow of a value is held.
pub fn collect() -> usize {
    if stress() {
        return collect_full();
    }
    let mut freed = collect_young();
    if OLD.with(|r| r.borrow().len()) >= NEXT_FULL.with(|n| n.get()) {
        freed += collect_full();
    }
    freed
}

/// Scan only the young generation; survivors become old.
pub fn collect_young() -> usize {
    if !enabled() || COLLECTING.with(|c| c.replace(true)) {
        return 0;
    }
    let entries = HOT.with(|h| std::mem::take(&mut *h.young.borrow_mut()));
    let (freed, survivors) = scan(entries, false);
    OLD.with(|r| r.borrow_mut().extend(survivors));
    HOT.with(|h| h.prune_at.set(PRUNE_MIN));
    bump(|s| s.young_collections += 1);
    COLLECTING.with(|c| c.set(false));
    freed
}

/// Scan everything. Survivors are old.
pub fn collect_full() -> usize {
    if !enabled() || COLLECTING.with(|c| c.replace(true)) {
        return 0;
    }
    let mut entries = OLD.with(|r| std::mem::take(&mut *r.borrow_mut()));
    entries.extend(HOT.with(|h| std::mem::take(&mut *h.young.borrow_mut())));
    let (freed, survivors) = scan(entries, true);
    let kept = survivors.len();
    OLD.with(|r| r.borrow_mut().extend(survivors));
    NEXT_FULL.with(|n| n.set((kept * FULL_GROWTH).max(MIN_FULL_THRESHOLD)));
    bump(|s| s.full_collections += 1);
    COLLECTING.with(|c| c.set(false));
    freed
}

/// Keys are allocation addresses: already unique, so a multiply is enough
/// (SipHash was most of a scan's cost).
#[derive(Default)]
struct PtrHasher(u64);

impl Hasher for PtrHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 << 8 | b as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
    }
    fn write_usize(&mut self, n: usize) {
        self.0 = ((n as u64) >> 3).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

type PtrMap = HashMap<usize, usize, BuildHasherDefault<PtrHasher>>;

fn ptr_of(v: &Value) -> Option<usize> {
    Some(match v {
        Value::Array(a) | Value::Vector(a) | Value::Set(a) => Rc::as_ptr(a) as *const u8 as usize,
        Value::List(l) => Rc::as_ptr(l) as *const u8 as usize,
        Value::Map(m) => Rc::as_ptr(m) as *const u8 as usize,
        Value::Cell(c) => Rc::as_ptr(c) as *const u8 as usize,
        Value::Func(f) => Rc::as_ptr(f) as *const u8 as usize,
        Value::Record(r) => Rc::as_ptr(r) as *const u8 as usize,
        _ => return None,
    })
}

/// Call `f` on every container a value refers to directly, looking through
/// values stored inline (tuples).
fn edges(v: &Value, f: &mut dyn FnMut(&Value)) {
    match v {
        Value::Tuple(t) => {
            let mut work: Vec<&Value> = t.iter().collect();
            while let Some(x) = work.pop() {
                match x {
                    Value::Tuple(inner) => work.extend(inner.iter()),
                    other if ptr_of(other).is_some() => f(other),
                    _ => {}
                }
            }
        }
        other if ptr_of(other).is_some() => f(other),
        _ => {}
    }
}

impl Strong {
    fn ptr(&self) -> usize {
        match self {
            Strong::Vec(a) => Rc::as_ptr(a) as *const u8 as usize,
            Strong::List(l) => Rc::as_ptr(l) as *const u8 as usize,
            Strong::Map(m) => Rc::as_ptr(m) as *const u8 as usize,
            Strong::Cell(c) => Rc::as_ptr(c) as *const u8 as usize,
            Strong::Func(x) => Rc::as_ptr(x) as *const u8 as usize,
            Strong::Record(r) => Rc::as_ptr(r) as *const u8 as usize,
        }
    }

    fn strong(&self) -> usize {
        match self {
            Strong::Vec(a) => Rc::strong_count(a),
            Strong::List(l) => Rc::strong_count(l),
            Strong::Map(m) => Rc::strong_count(m),
            Strong::Cell(c) => Rc::strong_count(c),
            Strong::Func(x) => Rc::strong_count(x),
            Strong::Record(r) => Rc::strong_count(r),
        }
    }

    /// Visit children; `false` if the container is borrowed right now.
    fn children(&self, f: &mut dyn FnMut(&Value)) -> bool {
        match self {
            Strong::Vec(a) => a
                .try_borrow()
                .map(|v| v.iter().for_each(|x| edges(x, f)))
                .is_ok(),
            Strong::List(l) => l
                .try_borrow()
                .map(|v| v.iter().for_each(|x| edges(x, f)))
                .is_ok(),
            Strong::Map(m) => m
                .try_borrow()
                .map(|v| v.values().for_each(|x| edges(x, f)))
                .is_ok(),
            Strong::Cell(c) => c.try_borrow().map(|v| edges(&v, f)).is_ok(),
            Strong::Func(x) => {
                x.captured.iter().for_each(|v| edges(v, f));
                true
            }
            Strong::Record(r) => r.gc_children(&mut |v| edges(v, f)),
        }
    }

    /// Take the contents out (breaking cycles); the caller drops them.
    fn clear(&self, trash: &mut Vec<Value>) {
        match self {
            Strong::Vec(a) => {
                if let Ok(mut v) = a.try_borrow_mut() {
                    trash.append(&mut v);
                }
            }
            Strong::List(l) => {
                if let Ok(mut v) = l.try_borrow_mut() {
                    trash.extend(std::mem::take(&mut *v));
                }
            }
            Strong::Map(m) => {
                if let Ok(mut v) = m.try_borrow_mut() {
                    trash.extend(std::mem::take(&mut *v).into_values());
                }
            }
            Strong::Cell(c) => {
                if let Ok(mut v) = c.try_borrow_mut() {
                    trash.push(std::mem::replace(&mut *v, Value::Null));
                }
            }
            // Captures are immutable, so a cycle through a function always
            // passes through a cell or another container too, and that one
            // is cleared.
            Strong::Func(_) => {}
            Strong::Record(r) => r.gc_clear(trash),
        }
    }

    fn downgrade(&self) -> Weakly {
        match self {
            Strong::Vec(a) => Weakly::Vec(Rc::downgrade(a)),
            Strong::List(l) => Weakly::List(Rc::downgrade(l)),
            Strong::Map(m) => Weakly::Map(Rc::downgrade(m)),
            Strong::Cell(c) => Weakly::Cell(Rc::downgrade(c)),
            Strong::Func(x) => Weakly::Func(Rc::downgrade(x)),
            Strong::Record(r) => Weakly::Record(Rc::downgrade(r)),
        }
    }
}

impl Weakly {
    fn alive(&self) -> bool {
        match self {
            Weakly::Vec(w) => w.strong_count() > 0,
            Weakly::List(w) => w.strong_count() > 0,
            Weakly::Map(w) => w.strong_count() > 0,
            Weakly::Cell(w) => w.strong_count() > 0,
            Weakly::Func(w) => w.strong_count() > 0,
            Weakly::Record(w) => w.strong_count() > 0,
        }
    }
}

fn upgrade(w: &Weakly) -> Option<Strong> {
    Some(match w {
        Weakly::Vec(w) => Strong::Vec(w.upgrade()?),
        Weakly::List(w) => Strong::List(w.upgrade()?),
        Weakly::Map(w) => Strong::Map(w.upgrade()?),
        Weakly::Cell(w) => Strong::Cell(w.upgrade()?),
        Weakly::Func(w) => Strong::Func(w.upgrade()?),
        Weakly::Record(w) => Strong::Record(w.upgrade()?),
    })
}

/// Trial deletion over `entries`. Returns (freed, survivors).
fn scan(entries: Vec<Weakly>, full: bool) -> (usize, Vec<Weakly>) {
    let live: Vec<Strong> = entries.iter().filter_map(upgrade).collect();
    drop(entries);
    let n = live.len();
    let mut index = PtrMap::with_capacity_and_hasher(n, Default::default());
    index.extend(live.iter().enumerate().map(|(i, s)| (s.ptr(), i)));

    // References between containers of this scan.
    let mut internal = vec![0usize; n];
    let mut root = vec![false; n];
    let mut untracked = 0u64;
    for (i, s) in live.iter().enumerate() {
        let ok = s.children(&mut |c| match ptr_of(c).and_then(|p| index.get(&p)) {
            Some(&j) => internal[j] += 1,
            None => {
                if !matches!(c, Value::Func(f) if !captures_containers(f)) {
                    untracked += 1;
                }
            }
        });
        if !ok {
            root[i] = true;
        }
    }
    // Roots: held from outside the scan (our own upgrade accounts for one).
    let mut stack: Vec<usize> = Vec::new();
    for i in 0..n {
        if root[i] || live[i].strong() - 1 > internal[i] {
            root[i] = true;
            stack.push(i);
        }
    }
    let mut keep = root;
    while let Some(i) = stack.pop() {
        live[i].children(&mut |c| {
            if let Some(&j) = ptr_of(c).and_then(|p| index.get(&p))
                && !keep[j]
            {
                keep[j] = true;
                stack.push(j);
            }
        });
    }
    // Break the garbage; the survivors stay registered.
    let mut trash = Vec::new();
    let mut freed = 0;
    let mut survivors = Vec::with_capacity(n);
    for (i, s) in live.iter().enumerate() {
        if keep[i] {
            survivors.push(s.downgrade());
        } else {
            s.clear(&mut trash);
            freed += 1;
        }
    }
    drop(live);
    crate::vm::drop_values(trash);
    bump(|s| {
        s.scanned += n as u64;
        s.freed += freed as u64;
        if full {
            s.untracked += untracked;
        }
    });
    (freed, survivors)
}

/// Declared first in a VM's run function, so it drops last. When the
/// outermost run on this thread ends (its stacks and frames are gone), it
/// collects once more, so an embedder running many programs gets their
/// cycles back. A nested run (a print hook, a sequential `parallel_map` item)
/// doesn't: that would rescan the caller's whole heap each time.
pub struct RunEnd;

impl RunEnd {
    /// Start of a run: reads `CRUSH_CYCLE_STRESS` once per process.
    pub fn start() -> Self {
        read_env();
        RUN_DEPTH.with(|d| d.set(d.get() + 1));
        RunEnd
    }
}

impl Drop for RunEnd {
    fn drop(&mut self) {
        let outermost = RUN_DEPTH.with(|d| {
            let n = d.get().saturating_sub(1);
            d.set(n);
            n == 0
        });
        if outermost {
            collect_full();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh() {
        set_enabled(true);
        set_stress(false);
        collect_full();
        reset_stats();
    }

    fn arr(v: Vec<Value>) -> Value {
        Value::new_array(v)
    }

    fn weak_of(v: &Value) -> Weak<VecRc> {
        match v {
            Value::Array(a) => Rc::downgrade(a),
            _ => unreachable!(),
        }
    }

    #[test]
    fn self_cycle_is_freed() {
        fresh();
        let a = arr(vec![Value::Int(1)]);
        if let Value::Array(r) = &a {
            r.borrow_mut().push(a.clone());
        }
        let w = weak_of(&a);
        drop(a);
        assert!(w.upgrade().is_some(), "refcounting alone leaks the cycle");
        assert_eq!(collect_full(), 1);
        assert!(w.upgrade().is_none());
    }

    #[test]
    fn held_cycle_survives_with_contents() {
        fresh();
        let a = arr(vec![Value::Int(7)]);
        if let Value::Array(r) = &a {
            r.borrow_mut().push(a.clone());
        }
        assert_eq!(collect_full(), 0);
        if let Value::Array(r) = &a {
            let v = r.borrow();
            assert_eq!(v.len(), 2);
            assert_eq!(v[0], Value::Int(7));
        }
    }

    #[test]
    fn cycle_held_by_an_untracked_container_survives() {
        fresh();
        let a = arr(vec![]);
        if let Value::Array(r) = &a {
            r.borrow_mut().push(a.clone());
        }
        // Built without `Value::new_array`: invisible to the collector.
        let outside = Value::Array(Rc::new(RefCell::new(vec![a.clone()])));
        let w = weak_of(&a);
        drop(a);
        assert_eq!(collect_full(), 0);
        assert!(w.upgrade().is_some());
        drop(outside);
        assert_eq!(collect_full(), 1);
        assert!(w.upgrade().is_none());
    }

    #[test]
    fn borrowed_container_is_kept() {
        fresh();
        let a = arr(vec![]);
        if let Value::Array(r) = &a {
            r.borrow_mut().push(a.clone());
        }
        let w = weak_of(&a);
        let r = w.upgrade().unwrap();
        drop(a);
        let guard = r.borrow();
        // Held from outside (`r`) and borrowed: kept either way.
        assert_eq!(collect_full(), 0);
        drop(guard);
        drop(r);
        assert_eq!(collect_full(), 1);
    }

    #[test]
    fn cell_closure_cycle_is_freed() {
        fresh();
        let cell = Value::new_cell(Value::Null);
        let f = Value::new_func(FuncValue {
            name: "f".into(),
            arity: 0,
            captured: vec![cell.clone()],
        });
        if let Value::Cell(c) = &cell {
            *c.borrow_mut() = f.clone();
        }
        let wf = match &f {
            Value::Func(x) => Rc::downgrade(x),
            _ => unreachable!(),
        };
        drop(f);
        drop(cell);
        assert!(wf.upgrade().is_some());
        collect_full();
        assert!(wf.upgrade().is_none());
    }

    #[test]
    fn cycle_through_tuple_and_map_is_freed() {
        fresh();
        let m = Value::new_map(Vec::<(String, Value)>::new());
        if let Value::Map(r) = &m {
            r.borrow_mut()
                .insert("t".into(), Value::Tuple(vec![Value::Int(1), m.clone()]));
        }
        let w = match &m {
            Value::Map(r) => Rc::downgrade(r),
            _ => unreachable!(),
        };
        drop(m);
        assert_eq!(collect_full(), 1);
        assert!(w.upgrade().is_none());
    }

    #[test]
    fn young_collection_keeps_what_old_values_hold() {
        fresh();
        let old = arr(vec![]);
        collect_young(); // `old` is now old
        let young = arr(vec![]);
        if let Value::Array(r) = &young {
            r.borrow_mut().push(young.clone());
        }
        if let Value::Array(r) = &old {
            r.borrow_mut().push(young.clone());
        }
        let w = weak_of(&young);
        drop(young);
        assert_eq!(collect_young(), 0, "held from an old container");
        assert!(w.upgrade().is_some());
        if let Value::Array(r) = &old {
            r.borrow_mut().clear();
        }
        // Now an old self-cycle: only a full collection sees it.
        assert_eq!(collect_young(), 0);
        assert_eq!(collect_full(), 1);
        assert!(w.upgrade().is_none());
        drop(old);
    }

    #[test]
    fn untracked_counts_unregistered_children() {
        fresh();
        let outside = Value::Array(Rc::new(RefCell::new(vec![])));
        let a = arr(vec![outside]);
        collect_full();
        assert_eq!(stats().untracked, 1);
        drop(a);
    }

    #[test]
    fn only_the_outermost_run_collects_at_its_end() {
        fresh();
        let outer = RunEnd::start();
        let inner = RunEnd::start();
        drop(inner);
        assert_eq!(stats().full_collections, 0, "a nested run ended");
        drop(outer);
        assert_eq!(stats().full_collections, 1);
    }

    #[test]
    fn registry_stays_bounded_without_collections() {
        fresh();
        for i in 0..200_000 {
            drop(arr(vec![Value::Int(i)]));
        }
        let young = HOT.with(|h| h.young.borrow().len());
        assert!(young < 2 * PRUNE_MIN, "young registry grew to {young}");
        let kept: Vec<Value> = (0..60_000).map(|i| arr(vec![Value::Int(i)])).collect();
        let young = HOT.with(|h| h.young.borrow().len());
        assert!(young >= 60_000, "live containers stay registered");
        drop(kept);
    }

    #[test]
    fn disabled_registers_nothing() {
        fresh();
        set_enabled(false);
        let a = arr(vec![]);
        assert_eq!(stats().registered, 0);
        drop(a);
        set_enabled(true);
    }
}
