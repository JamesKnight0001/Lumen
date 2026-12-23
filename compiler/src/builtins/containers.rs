//! Sets, deques, heaps and byte buffers for the interpreter and VM.
use super::*;
use crate::interp::order;

std::thread_local! {
    #[allow(clippy::missing_const_for_thread_local)]
    static L1_DEQUES: std::cell::RefCell<Vec<Option<std::collections::VecDeque<Value>>>> = const { std::cell::RefCell::new(Vec::new()) };
    #[allow(clippy::missing_const_for_thread_local)]
    static L1_HEAPS: std::cell::RefCell<Vec<Option<Vec<Value>>>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) fn l1_deque_new() -> i64 {
    L1_DEQUES.with(|d| {
        let mut v = d.borrow_mut();
        if v.is_empty() {
            v.push(None);
        }
        v.push(Some(std::collections::VecDeque::new()));
        (v.len() - 1) as i64
    })
}
pub(super) fn l1_deque_op<R>(
    id: i64,
    f: impl FnOnce(&mut std::collections::VecDeque<Value>) -> R,
) -> Result<R, String> {
    L1_DEQUES.with(|d| {
        let mut v = d.borrow_mut();
        let dq = v
            .get_mut(id.max(0) as usize)
            .and_then(|s| s.as_mut())
            .ok_or("deque: invalid handle")?;
        Ok(f(dq))
    })
}
pub(super) fn l1_deque_free(id: i64) {
    L1_DEQUES.with(|d| {
        let mut v = d.borrow_mut();
        if let Some(s) = v.get_mut(id.max(0) as usize) {
            *s = None;
        }
    });
}

pub(super) fn l1_heap_new() -> i64 {
    L1_HEAPS.with(|h| {
        let mut v = h.borrow_mut();
        if v.is_empty() {
            v.push(None);
        }
        v.push(Some(Vec::new()));
        (v.len() - 1) as i64
    })
}
pub(super) fn l1_heap_op<R>(id: i64, f: impl FnOnce(&mut Vec<Value>) -> R) -> Result<R, String> {
    L1_HEAPS.with(|h| {
        let mut v = h.borrow_mut();
        let hp = v
            .get_mut(id.max(0) as usize)
            .and_then(|s| s.as_mut())
            .ok_or("heap: invalid handle")?;
        Ok(f(hp))
    })
}
/// `heap_call` for a caller that has no engine at hand.
pub(super) fn without_operators(name: &str, args: &[Value]) -> Result<Value, String> {
    struct NoOperators;
    impl order::LessThan for NoOperators {
        fn less(&mut self, _: &Value, _: &Value) -> Option<Result<bool, String>> {
            None
        }
    }
    heap_call(name, args, &mut NoOperators).unwrap_or_else(|| Err(format!("heap.{name}: wrong arguments")))
}

/// The heap functions that compare items. The engines call them here and not
/// through the builtin table, because an item may have an `__lt__`.
pub(crate) fn heap_call(
    name: &str,
    args: &[Value],
    engine: &mut dyn order::LessThan,
) -> Option<Result<Value, String>> {
    match (name, args) {
        ("push", [heap, item]) => Some(heap_push(int_of(heap), item, engine)),
        ("pop", [heap]) => Some(heap_pop(int_of(heap), engine)),
        ("to_list", [heap]) => Some(
            l1_heap_op(int_of(heap), |items| items.clone())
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
    L1_HEAPS.with(|h| {
        let mut v = h.borrow_mut();
        if let Some(s) = v.get_mut(id.max(0) as usize) {
            *s = None;
        }
    });
}

pub(super) fn l1_bb_table() -> &'static std::sync::Mutex<Vec<Option<Vec<u8>>>> {
    static T: std::sync::OnceLock<std::sync::Mutex<Vec<Option<Vec<u8>>>>> =
        std::sync::OnceLock::new();
    T.get_or_init(|| std::sync::Mutex::new(vec![None]))
}
pub(super) fn l1_bb_new(init: Vec<u8>) -> i64 {
    let mut t = l1_bb_table().lock().unwrap();
    for (i, s) in t.iter_mut().enumerate().skip(1) {
        if s.is_none() {
            *s = Some(init);
            return i as i64;
        }
    }
    t.push(Some(init));
    (t.len() - 1) as i64
}
pub(super) fn l1_bb_op<R>(id: i64, f: impl FnOnce(&mut Vec<u8>) -> R) -> Result<R, String> {
    let mut t = l1_bb_table().lock().unwrap();
    let v = t
        .get_mut(id.max(0) as usize)
        .and_then(|s| s.as_mut())
        .ok_or("bytes.buf: invalid handle")?;
    Ok(f(v))
}
pub(super) fn l1_bb_free(id: i64) {
    let mut t = l1_bb_table().lock().unwrap();
    if let Some(s) = t.get_mut(id.max(0) as usize) {
        *s = None;
    }
}
