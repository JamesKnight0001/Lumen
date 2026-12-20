//! Cycle collection for the interpreter and the bytecode VM.
//!
//! Their values are reference counted (`Rc`), so containers that refer to
//! each other in a cycle never reach a count of zero: a struct whose field
//! holds itself, or a node and the list of its neighbours that holds it.
//! Every list and map, every struct whose fields can hold a container, and
//! every closure that captures a container registers a weak pointer here
//! when it is created. Now and then, at a safe point, the collector:
//!
//! 1. counts, for each registered object, the references to it held by other
//!    registered objects;
//! 2. treats an object whose reference count is higher than that as reachable
//!    from elsewhere (a variable, a VM register, an interpreter frame, a value
//!    that was never registered) and marks everything reachable from it;
//! 3. empties the unmarked lists, maps and structs. Every reference to an
//!    unmarked object comes from another unmarked object, so no program can
//!    reach one; emptying them breaks their cycles and reference counting
//!    frees them.
//!
//! The collector only reads reference counts and container contents. An
//! object it cannot read (one borrowed for writing, which a safe point never
//! sees) counts as reachable, and everything it holds is then counted as held
//! from outside. A value that was never registered is likewise outside the
//! count. So a missed registration can only keep garbage alive; it can never
//! free a live object.
//!
//! Collection is generational. Every `YOUNG_EVERY` registrations a safe
//! point examines only the objects registered since the last collection;
//! references from older objects then count as references from elsewhere,
//! and the survivors become old. A full collection, which also frees cycles
//! among old objects, runs when the old generation has tripled since the
//! last one.
//!
//! Safe points are loop back-edges and function calls in the VM and the
//! interpreter, where no container is borrowed. `gc.collect()` runs a full
//! collection, `gc.live()` counts registered objects still alive, and
//! `gc.pause()`/`gc.resume()` stop and restart automatic collection.
//! `LUMEN_CYCLE_STRESS=1` makes every safe point after a registration
//! collect, to test that no live object is ever emptied.

use crate::interp::{LumenMap, Value};
use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::rc::{Rc, Weak};

type ListRc = Rc<RefCell<Vec<Value>>>;
type MapRc = Rc<RefCell<LumenMap>>;
type FieldsRc = Rc<RefCell<Vec<(Rc<str>, Value)>>>;
type FieldsWeak = Weak<RefCell<Vec<(Rc<str>, Value)>>>;
type CapsRc = Rc<Vec<Value>>;

enum Tracked {
    List(Weak<RefCell<Vec<Value>>>),
    Map(Weak<RefCell<LumenMap>>),
    Fields(FieldsWeak),
    Caps(Weak<Vec<Value>>),
}

/// A registered object held strongly for the length of a collection.
enum Obj {
    List(ListRc),
    Map(MapRc),
    Fields(FieldsRc),
    Caps(CapsRc),
}

impl Tracked {
    fn alive(&self) -> bool {
        match self {
            Tracked::List(w) => w.strong_count() > 0,
            Tracked::Map(w) => w.strong_count() > 0,
            Tracked::Fields(w) => w.strong_count() > 0,
            Tracked::Caps(w) => w.strong_count() > 0,
        }
    }

    fn upgrade(&self) -> Option<Obj> {
        Some(match self {
            Tracked::List(w) => Obj::List(w.upgrade()?),
            Tracked::Map(w) => Obj::Map(w.upgrade()?),
            Tracked::Fields(w) => Obj::Fields(w.upgrade()?),
            Tracked::Caps(w) => Obj::Caps(w.upgrade()?),
        })
    }
}

/// The address that identifies the container a value refers to, if any.
fn child_addr(v: &Value) -> Option<usize> {
    match v {
        Value::List(r) => Some(Rc::as_ptr(r) as *const () as usize),
        Value::Map(r) => Some(Rc::as_ptr(r) as *const () as usize),
        Value::Struct { fields, .. } => Some(Rc::as_ptr(fields) as *const () as usize),
        Value::Func(_, caps) => Some(Rc::as_ptr(caps) as *const () as usize),
        Value::Int(_)
        | Value::Float(_)
        | Value::Str(_)
        | Value::Bool(_)
        | Value::Nil
        | Value::CBuf(_) => None,
    }
}

impl Obj {
    fn addr(&self) -> usize {
        match self {
            Obj::List(r) => Rc::as_ptr(r) as *const () as usize,
            Obj::Map(r) => Rc::as_ptr(r) as *const () as usize,
            Obj::Fields(r) => Rc::as_ptr(r) as *const () as usize,
            Obj::Caps(r) => Rc::as_ptr(r) as *const () as usize,
        }
    }

    fn strong(&self) -> usize {
        match self {
            Obj::List(r) => Rc::strong_count(r),
            Obj::Map(r) => Rc::strong_count(r),
            Obj::Fields(r) => Rc::strong_count(r),
            Obj::Caps(r) => Rc::strong_count(r),
        }
    }

    /// Calls `f` with the address of every container this object refers to.
    /// False if the object is borrowed for writing and could not be read.
    fn children(&self, f: &mut impl FnMut(usize)) -> bool {
        let mut visit = |v: &Value| {
            if let Some(a) = child_addr(v) {
                f(a)
            }
        };
        match self {
            Obj::List(r) => match r.try_borrow() {
                Ok(items) => items.iter().for_each(&mut visit),
                Err(_) => return false,
            },
            Obj::Map(r) => match r.try_borrow() {
                Ok(m) => m.for_each_value(&mut visit),
                Err(_) => return false,
            },
            Obj::Fields(r) => match r.try_borrow() {
                Ok(fields) => fields.iter().for_each(|(_, v)| visit(v)),
                Err(_) => return false,
            },
            Obj::Caps(r) => r.iter().for_each(&mut visit),
        }
        true
    }

    /// Drop this unreachable object's contents. Captured values are
    /// immutable; every cycle through them also passes through a list, map
    /// or struct, whose emptying frees them.
    fn empty(&self) {
        match self {
            Obj::List(r) => {
                if let Ok(mut items) = r.try_borrow_mut() {
                    let old = std::mem::take(&mut *items);
                    drop(items);
                    drop(old);
                }
            }
            Obj::Map(r) => {
                if let Ok(mut m) = r.try_borrow_mut() {
                    let old = std::mem::take(&mut *m);
                    drop(m);
                    drop(old);
                }
            }
            Obj::Fields(r) => {
                if let Ok(mut fields) = r.try_borrow_mut() {
                    let old: Vec<Value> = fields
                        .iter_mut()
                        .map(|(_, v)| std::mem::replace(v, Value::Nil))
                        .collect();
                    drop(fields);
                    drop(old);
                }
            }
            Obj::Caps(_) => {}
        }
    }
}

/// Registrations between young collections. A young collection examines
/// only objects registered since the previous collection, so its cost is
/// bounded by this number, and it removes dead entries from the registry.
const YOUNG_EVERY: u32 = 32 * 1024;
/// The old-generation size at which the first full collection runs. After a
/// full collection the next one waits until the old generation has grown to
/// `FULL_GROWTH` times its surviving size, so full collections cost amortized
/// O(1) per surviving object, and garbage cycles among old objects stay
/// below twice the live old objects.
const FIRST_FULL: usize = 128 * 1024;
const FULL_GROWTH: usize = 3;

struct Registry {
    objs: Vec<Tracked>,
    /// `objs[..old]` survived a collection; `objs[old..]` are young.
    old: usize,
    full_at: usize,
    paused: bool,
    stress: bool,
}

impl Registry {
    fn new() -> Self {
        Registry {
            objs: Vec::new(),
            old: 0,
            full_at: FIRST_FULL,
            paused: false,
            stress: std::env::var("LUMEN_CYCLE_STRESS").is_ok_and(|v| v == "1"),
        }
    }
}

thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::new(Registry::new());
}

/// The registry of the first thread that registers an object, normally the
/// main thread, kept outside thread-local storage. On Windows GNU targets
/// `thread_local!` goes through `TlsGetValue` on every access, which costs
/// more than the registration itself; reading the thread id from the TEB is
/// one instruction. Other threads use `REGISTRY`.
#[cfg(all(windows, target_arch = "x86_64"))]
struct OwnerRegistry(std::cell::UnsafeCell<Option<Registry>>);
// SAFETY: only the thread whose id is in `OWNER` ever touches the contents.
#[cfg(all(windows, target_arch = "x86_64"))]
unsafe impl Sync for OwnerRegistry {}
#[cfg(all(windows, target_arch = "x86_64"))]
static OWNER_REGISTRY: OwnerRegistry = OwnerRegistry(std::cell::UnsafeCell::new(None));
#[cfg(all(windows, target_arch = "x86_64"))]
static OWNER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(all(windows, target_arch = "x86_64"))]
#[inline(always)]
fn thread_id() -> usize {
    let id: usize;
    // SAFETY: GS points at this thread's TEB; offset 0x48 is
    // ClientId.UniqueThread on x86-64 Windows.
    unsafe {
        std::arch::asm!("mov {}, gs:[0x48]", out(reg) id,
            options(nostack, readonly, preserves_flags, pure));
    }
    id
}

/// Run `f` on this thread's registry. `f` must not call back into this
/// module's registry functions.
#[inline]
fn with_registry<R>(f: impl FnOnce(&mut Registry) -> R) -> R {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        let me = thread_id();
        let owner = OWNER.load(Relaxed);
        if owner == me
            || (owner == 0
                && OWNER
                    .compare_exchange(0, me, std::sync::atomic::Ordering::AcqRel, Relaxed)
                    .is_ok())
        {
            // SAFETY: only the owner thread gets here, and `f` does not
            // re-enter, so this is the only reference.
            let slot = unsafe { &mut *OWNER_REGISTRY.0.get() };
            return f(slot.get_or_insert_with(Registry::new));
        }
    }
    REGISTRY.with(|r| f(&mut r.borrow_mut()))
}

/// Registrations since the last collection, summed over all threads. A
/// relaxed global counter is cheaper than thread-local storage on every
/// call and loop iteration; a thread that sees a count raised by another
/// only runs one young collection of its own registry early.
static SINCE_YOUNG: AtomicU32 = AtomicU32::new(0);

fn register(t: Tracked) {
    let stress = with_registry(|r| {
        r.objs.push(t);
        r.stress
    });
    // Under stress the next safe point collects.
    let next = if stress { YOUNG_EVERY } else { SINCE_YOUNG.load(Relaxed).wrapping_add(1) };
    SINCE_YOUNG.store(next, Relaxed);
}

pub(crate) fn track_list(r: &ListRc) {
    register(Tracked::List(Rc::downgrade(r)));
}

pub(crate) fn track_map(r: &MapRc) {
    register(Tracked::Map(Rc::downgrade(r)));
}

/// Structs are registered only when a field can hold a container (see
/// `struct_may_hold_containers`); a struct of numbers and strings can never
/// be part of a cycle.
pub(crate) fn track_fields(r: &FieldsRc) {
    register(Tracked::Fields(Rc::downgrade(r)));
}

/// Captures are immutable, so ones without a container can never be part of
/// a cycle and are not registered.
pub(crate) fn track_caps(r: &CapsRc) {
    if r.iter().any(|v| child_addr(v).is_some()) {
        register(Tracked::Caps(Rc::downgrade(r)));
    }
}

/// False when every field is declared with a scalar type (numbers, `bool`,
/// `str`, or an optional of one), so values of this struct never hold a
/// list, map, struct or closure. A dynamically typed value stored in such a
/// field anyway is still safe: it is only left out of cycle collection.
pub(crate) fn struct_may_hold_containers(sd: &crate::ast::StructDef) -> bool {
    fn scalar(t: &crate::ast::Type) -> bool {
        use crate::ast::Type;
        match t {
            Type::Named(n) => matches!(
                n.as_str(),
                "int" | "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64"
                    | "usize" | "float" | "f16" | "bf16" | "f32" | "f64" | "bool" | "str"
                    | "string" | "char"
            ),
            Type::Optional(inner) => scalar(inner),
            Type::Nil => true,
            _ => false,
        }
    }
    !sd.fields.iter().all(|f| scalar(&f.ty))
}

/// Call where no list, map or struct is borrowed: loop back-edges and calls.
#[inline]
pub(crate) fn safepoint() {
    if SINCE_YOUNG.load(Relaxed) >= YOUNG_EVERY {
        slow_safepoint();
    }
}

#[cold]
#[inline(never)]
fn slow_safepoint() {
    SINCE_YOUNG.store(0, Relaxed);
    let (paused, full) = with_registry(|r| (r.paused, r.stress || r.old >= r.full_at));
    if paused {
        // Still drop dead young entries so the registry stays small.
        with_registry(|r| {
            let old = r.old.min(r.objs.len());
            let mut keep = old;
            for i in old..r.objs.len() {
                if r.objs[i].alive() {
                    r.objs.swap(keep, i);
                    keep += 1;
                }
            }
            r.objs.truncate(keep);
        });
        return;
    }
    run(full);
}

pub(crate) fn pause() {
    with_registry(|r| r.paused = true);
}

pub(crate) fn resume() {
    with_registry(|r| r.paused = false);
}

/// Registered objects still alive (`gc.live()` under `lumen run`).
pub(crate) fn live() -> usize {
    with_registry(|r| r.objs.iter().filter(|t| t.alive()).count())
}

/// A full collection (`gc.collect()`). Returns how many objects were emptied.
pub(crate) fn collect() -> usize {
    run(true)
}

/// Empty the cycles a finished run left on this thread. A host that runs
/// several programs on one thread (`lumen test` workers, the REPL after
/// `:clear`) calls this between them once the engine is dropped; otherwise
/// the next program starts with the previous one's garbage still registered
/// and counted by `gc.live()`. Returns how many objects were emptied.
pub fn release_unreachable() -> usize {
    collect()
}

/// Find and empty unreachable cycles among the young objects, or among all
/// of them when `full`. References from objects outside the examined set
/// count as references from elsewhere, so a young object an old one holds is
/// kept; a cycle that has become old waits for a full collection.
fn run(full: bool) -> usize {
    // The examined objects, held strongly until the end. Dead entries are
    // dropped from the registry here.
    let objs: Vec<Obj> = with_registry(|r| {
        let from = if full { 0 } else { r.old.min(r.objs.len()) };
        let mut live = Vec::with_capacity(r.objs.len() - from);
        let mut keep = from;
        for i in from..r.objs.len() {
            if let Some(o) = r.objs[i].upgrade() {
                live.push(o);
                r.objs.swap(keep, i);
                keep += 1;
            }
        }
        r.objs.truncate(keep);
        r.old = from;
        live
    });

    // One entry per object; `copies` counts the strong references `objs`
    // itself holds (one per registration of the object), and `slot_of` maps
    // each `objs` position to its object.
    let mut index: crate::vm::FxMap<usize, u32> = crate::vm::FxMap::default();
    index.reserve(objs.len());
    let mut uniq: Vec<usize> = Vec::with_capacity(objs.len());
    let mut copies: Vec<u32> = Vec::with_capacity(objs.len());
    let mut slot_of: Vec<u32> = Vec::with_capacity(objs.len());
    for (i, o) in objs.iter().enumerate() {
        match index.entry(o.addr()) {
            std::collections::hash_map::Entry::Occupied(e) => {
                copies[*e.get() as usize] += 1;
                slot_of.push(*e.get());
            }
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(uniq.len() as u32);
                slot_of.push(uniq.len() as u32);
                uniq.push(i);
                copies.push(1);
            }
        }
    }
    let n = uniq.len();

    // 1. References from examined objects, recorded as edges so marking
    // needs no second pass over the contents.
    let mut internal = vec![0u32; n];
    let mut readable = vec![true; n];
    let mut edge_start: Vec<u32> = Vec::with_capacity(n + 1);
    let mut edges: Vec<u32> = Vec::new();
    for (j, &i) in uniq.iter().enumerate() {
        edge_start.push(edges.len() as u32);
        readable[j] = objs[i].children(&mut |a| {
            if let Some(&k) = index.get(&a) {
                internal[k as usize] += 1;
                edges.push(k);
            }
        });
    }
    edge_start.push(edges.len() as u32);
    drop(index);

    // 2. Mark from objects referenced from elsewhere.
    let mut marked = vec![false; n];
    let mut stack: Vec<u32> = Vec::new();
    for j in 0..n {
        let outside = objs[uniq[j]].strong().saturating_sub(copies[j] as usize);
        if !readable[j] || outside > internal[j] as usize {
            marked[j] = true;
            stack.push(j as u32);
        }
    }
    while let Some(j) = stack.pop() {
        let j = j as usize;
        for &k in &edges[edge_start[j] as usize..edge_start[j + 1] as usize] {
            if !marked[k as usize] {
                marked[k as usize] = true;
                stack.push(k);
            }
        }
    }

    // 3. Empty the rest. `objs` still holds every one of them, so emptying
    // frees nothing until it is dropped below, and no drop recurses deeply.
    let mut emptied = 0;
    for j in 0..n {
        if !marked[j] {
            objs[uniq[j]].empty();
            emptied += 1;
        }
    }
    // Survivors become old. The registry holds one entry per position of
    // `objs`, in the same order, at `objs[from..]`; keep one entry for each
    // marked object.
    let keep_entry: Vec<bool> = slot_of
        .iter()
        .enumerate()
        .map(|(i, &j)| marked[j as usize] && uniq[j as usize] == i)
        .collect();
    drop(objs);
    with_registry(|r| {
        let from = r.old;
        let mut k = from;
        for (i, &keep) in keep_entry.iter().enumerate() {
            if keep && from + i < r.objs.len() {
                r.objs.swap(k, from + i);
                k += 1;
            }
        }
        // Registrations made while emptying (none today) stay young.
        let tail = from + keep_entry.len();
        if tail < r.objs.len() {
            let extra: Vec<Tracked> = r.objs.drain(tail..).collect();
            r.objs.truncate(k);
            r.objs.extend(extra);
        } else {
            r.objs.truncate(k);
        }
        r.old = k;
        if full {
            r.full_at = FIRST_FULL.max(FULL_GROWTH * k);
        }
    });
    emptied
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: Vec<Value>) -> (Value, Weak<RefCell<Vec<Value>>>) {
        let v = Value::new_list(items);
        let Value::List(r) = &v else { unreachable!() };
        let w = Rc::downgrade(r);
        (v, w)
    }

    #[test]
    fn unreachable_cycles_are_freed_and_reachable_ones_kept() {
        // a <-> b, unreachable once the locals are gone.
        let (a, wa) = list(vec![]);
        let (b, wb) = list(vec![a.clone()]);
        if let Value::List(r) = &a {
            r.borrow_mut().push(b.clone());
        }
        drop((a, b));
        // c holds itself and is still referenced by a local.
        let (c, wc) = list(vec![Value::Int(7)]);
        if let Value::List(r) = &c {
            r.borrow_mut().push(c.clone());
        }
        // A struct whose field holds a closure that captures the struct.
        let s = Value::new_struct("S".into(), vec![("f".into(), Value::Nil)], true);
        let Value::Struct { fields, .. } = &s else { unreachable!() };
        let ws = Rc::downgrade(fields);
        let prog = crate::compile("fn g():\n    return 1\n", std::path::Path::new("."), false)
            .expect("compile");
        let def = prog
            .iter()
            .find_map(|it| match it {
                crate::ast::Item::Fn(f) if f.name == "g" => Some(Rc::new(f.clone())),
                _ => None,
            })
            .expect("fn g");
        let f = Value::new_func(def, vec![s.clone()]);
        fields.borrow_mut()[0].1 = f;
        drop(s);

        let emptied = collect();
        assert!(emptied >= 3, "emptied {emptied}");
        assert!(wa.upgrade().is_none() && wb.upgrade().is_none(), "a/b cycle kept");
        assert!(ws.upgrade().is_none(), "struct/closure cycle kept");
        let kept = wc.upgrade().expect("reachable cycle freed");
        assert_eq!(kept.borrow().len(), 2, "reachable cycle emptied");
        drop(kept);
        drop(c);
        collect();
        assert!(wc.upgrade().is_none());
    }

    #[test]
    fn values_held_only_by_unregistered_holders_are_kept() {
        let (inner, w) = list(vec![]);
        if let Value::List(r) = &inner {
            r.borrow_mut().push(inner.clone());
        }
        // An unregistered list (built directly) holds the cycle.
        let holder = Rc::new(RefCell::new(vec![inner]));
        collect();
        let r = w.upgrade().expect("freed while an unregistered holder had it");
        assert_eq!(r.borrow().len(), 1);
        drop(r);
        drop(holder);
    }

    #[test]
    fn borrowed_objects_and_their_contents_are_kept() {
        let (a, wa) = list(vec![]);
        let (b, wb) = list(vec![a.clone()]);
        if let Value::List(r) = &a {
            r.borrow_mut().push(b.clone());
        }
        let Value::List(ra) = &a else { unreachable!() };
        let ra = ra.clone();
        drop((a, b));
        // Unreachable except through `ra`, which is borrowed for writing.
        let guard = ra.borrow_mut();
        collect();
        drop(guard);
        assert!(wb.upgrade().is_some(), "content of a borrowed object freed");
        drop(ra);
        collect();
        assert!(wa.upgrade().is_none() && wb.upgrade().is_none());
    }
}
