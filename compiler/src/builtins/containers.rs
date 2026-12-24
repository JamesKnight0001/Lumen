//! Sets, deques, heaps and byte buffers for the interpreter and VM.
use super::*;
use crate::interp::order;

/// The values behind the handles of deques, heaps and byte buffers.
///
/// A handle is the place of its value and, above 32 bits, how often that place
/// was freed before. A freed handle stays invalid when its place is used again.
/// `LumenSlots` in `runtime/lumen_rt/collections.c` gives the same numbers.
struct Handles<T> {
    places: Vec<(u32, Option<T>)>,
    spare: Vec<u32>,
}

impl<T> Handles<T> {
    const fn new() -> Self {
        Handles { places: Vec::new(), spare: Vec::new() }
    }

    fn add(&mut self, value: T) -> i64 {
        let place = self.spare.pop().unwrap_or_else(|| {
            self.places.push((0, None));
            self.places.len() as u32
        });
        let (freed, held) = &mut self.places[place as usize - 1];
        *held = Some(value);
        i64::from(*freed) << 32 | i64::from(place)
    }

    fn place(&mut self, handle: i64) -> Option<&mut (u32, Option<T>)> {
        let index = (handle as u32 as usize).checked_sub(1)?;
        self.places.get_mut(index).filter(|(freed, _)| i64::from(*freed) == handle >> 32)
    }

    fn get(&mut self, handle: i64) -> Option<&mut T> {
        self.place(handle)?.1.as_mut()
    }

    fn free(&mut self, handle: i64) {
        if let Some((freed, held @ Some(_))) = self.place(handle) {
            *held = None;
            *freed = (*freed + 1) & 0x7fff_ffff;
            self.spare.push(handle as u32);
        }
    }
}

std::thread_local! {
    #[allow(clippy::missing_const_for_thread_local)]
    static L1_DEQUES: std::cell::RefCell<Handles<std::collections::VecDeque<Value>>> = const { std::cell::RefCell::new(Handles::new()) };
    #[allow(clippy::missing_const_for_thread_local)]
    static L1_HEAPS: std::cell::RefCell<Handles<Vec<Value>>> = const { std::cell::RefCell::new(Handles::new()) };
}

pub(super) fn l1_deque_new() -> i64 {
    L1_DEQUES.with(|d| d.borrow_mut().add(std::collections::VecDeque::new()))
}
pub(super) fn l1_deque_op<R>(
    id: i64,
    f: impl FnOnce(&mut std::collections::VecDeque<Value>) -> R,
) -> Result<R, String> {
    L1_DEQUES.with(|d| {
        let mut table = d.borrow_mut();
        Ok(f(table.get(id).ok_or("deque: invalid handle")?))
    })
}
pub(super) fn l1_deque_free(id: i64) {
    L1_DEQUES.with(|d| d.borrow_mut().free(id));
}

pub(super) fn l1_heap_new() -> i64 {
    L1_HEAPS.with(|h| h.borrow_mut().add(Vec::new()))
}
pub(super) fn l1_heap_op<R>(id: i64, f: impl FnOnce(&mut Vec<Value>) -> R) -> Result<R, String> {
    L1_HEAPS.with(|h| {
        let mut table = h.borrow_mut();
        Ok(f(table.get(id).ok_or("heap: invalid handle")?))
    })
}
/// `heap_call` for a caller that has no engine at hand.
pub(super) fn without_operators(name: &str, args: &[Value]) -> Result<Value, String> {
    struct NoOperators;
    impl order::LessThan for NoOperators {
        fn same(&mut self, a: &Value, b: &Value) -> Result<bool, String> {
            Ok(crate::interp::values_eq(a, b))
        }

        fn less(&mut self, _: &Value, _: &Value) -> Option<Result<bool, String>> {
            None
        }
    }
    heap_call(name, args, &mut NoOperators).unwrap_or_else(|| Err(format!("heap.{name}: wrong arguments")))
}

fn heap_id(v: &Value) -> Result<i64, String> {
    handle_of(v, "heap: handle must be an int")
}

/// The heap functions that compare items. The engines call them here and not
/// through the builtin table, because an item may have an `__lt__`.
pub(crate) fn heap_call(
    name: &str,
    args: &[Value],
    engine: &mut dyn order::LessThan,
) -> Option<Result<Value, String>> {
    match (name, args) {
        ("push", [heap, item]) => Some(heap_id(heap).and_then(|id| heap_push(id, item, engine))),
        ("pop", [heap]) => Some(heap_id(heap).and_then(|id| heap_pop(id, engine))),
        ("to_list", [heap]) => Some(
            heap_id(heap)
                .and_then(|id| l1_heap_op(id, |items| items.clone()))
                .and_then(|items| order::heap_sorted(items, engine)),
        ),
        _ => None,
    }
}

/// Where a new item belongs in a heap of `n` items: the place of one of the
/// items above the end, or the end. `before(i)` tells whether it goes before
/// item `i`.
fn heap_place<E>(n: usize, mut before: impl FnMut(usize) -> Result<bool, E>) -> Result<usize, E> {
    let mut to = n;
    while to > 0 && before((to - 1) / 2)? {
        to = (to - 1) / 2;
    }
    Ok(to)
}

/// The places that the last of `n` items goes through when it takes the place
/// of the first and moves down. `before(i, j)` compares two items.
fn heap_way<E>(n: usize, mut before: impl FnMut(usize, usize) -> Result<bool, E>) -> Result<Vec<usize>, E> {
    let last = n - 1;
    let mut way = Vec::new();
    let mut i = 0;
    loop {
        let mut best = last;
        for child in [2 * i + 1, 2 * i + 2] {
            if child < last && before(child, best)? {
                best = child;
            }
        }
        if best == last {
            return Ok(way);
        }
        way.push(best);
        i = best;
    }
}

fn heap_insert(items: &mut Vec<Value>, item: &Value, to: usize) -> Value {
    let mut i = items.len();
    items.push(item.clone());
    while i > to {
        items.swap(i, (i - 1) / 2);
        i = (i - 1) / 2;
    }
    Value::Nil
}

fn heap_remove(items: &mut Vec<Value>, way: Vec<usize>) -> Value {
    let top = items.swap_remove(0);
    let mut i = 0;
    for next in way {
        items.swap(i, next);
        i = next;
    }
    top
}

fn heap_item(id: i64, i: usize) -> Result<Value, String> {
    l1_heap_op(id, |items| items.get(i).cloned().unwrap_or(Value::Nil))
}

/// Changes a heap of which `n` items were compared, unless an `__lt__` that
/// ran for that has changed it.
fn heap_change(id: i64, n: usize, change: impl FnOnce(&mut Vec<Value>) -> Value) -> Result<Value, String> {
    l1_heap_op(id, |items| (items.len() == n).then(|| change(items)))?
        .ok_or_else(|| "heap: `__lt__` changed the heap it is called for".into())
}

// push and pop find the way of an item first and move items after that, so a
// comparison that fails leaves the heap as it was. Numbers and strings are
// compared in place.
fn heap_push(id: i64, item: &Value, engine: &mut dyn order::LessThan) -> Result<Value, String> {
    let done = l1_heap_op(id, |items| {
        let before = |i: usize| order::plain(item, &items[i]).map(|o| o.is_lt()).ok_or(items.len());
        heap_place(items.len(), before).map(|to| heap_insert(items, item, to))
    })?;
    let n = match done {
        Ok(result) => return Ok(result),
        Err(n) => n,
    };
    let to = heap_place(n, |i| order::heap_before(item, &heap_item(id, i)?, engine))?;
    heap_change(id, n, |items| heap_insert(items, item, to))
}

fn heap_pop(id: i64, engine: &mut dyn order::LessThan) -> Result<Value, String> {
    let done = l1_heap_op(id, |items| {
        if items.is_empty() {
            return Ok(Value::Nil);
        }
        let before = |i: usize, j: usize| {
            order::plain(&items[i], &items[j]).map(|o| o.is_lt()).ok_or(items.len())
        };
        heap_way(items.len(), before).map(|way| heap_remove(items, way))
    })?;
    let n = match done {
        Ok(result) => return Ok(result),
        Err(n) => n,
    };
    let way = heap_way(n, |i, j| order::heap_before(&heap_item(id, i)?, &heap_item(id, j)?, engine))?;
    heap_change(id, n, |items| heap_remove(items, way))
}
pub(super) fn l1_heap_free(id: i64) {
    L1_HEAPS.with(|h| h.borrow_mut().free(id));
}

static BYTE_BUFFERS: std::sync::Mutex<Handles<Vec<u8>>> = std::sync::Mutex::new(Handles::new());

pub(super) fn bb_handle(v: &Value) -> Result<i64, String> {
    match v {
        Value::Int(n) => Ok(*n),
        _ => Err("bytes.buf: handle must be an int".into()),
    }
}
pub(super) fn l1_bb_new(init: Vec<u8>) -> i64 {
    BYTE_BUFFERS.lock().unwrap().add(init)
}
pub(super) fn l1_bb_op<R>(id: i64, f: impl FnOnce(&mut Vec<u8>) -> R) -> Result<R, String> {
    let mut table = BYTE_BUFFERS.lock().unwrap();
    Ok(f(table.get(id).ok_or("bytes.buf: invalid handle")?))
}
pub(super) fn l1_bb_free(id: i64) {
    BYTE_BUFFERS.lock().unwrap().free(id);
}
