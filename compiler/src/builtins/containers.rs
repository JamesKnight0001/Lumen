//! Sets, deques, heaps and byte buffers for the interpreter and VM.
use super::*;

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
pub(super) fn l1_heap_push(id: i64, val: Value) -> Result<Value, String> {
    l1_heap_op(id, |hp| {
        hp.push(val);
        let mut i = hp.len() - 1;
        while i > 0 {
            let p = (i - 1) / 2;
            if crate::interp::cmp_values(&hp[i], &hp[p]).unwrap_or(std::cmp::Ordering::Equal)
                == std::cmp::Ordering::Less
            {
                hp.swap(i, p);
                i = p;
            } else {
                break;
            }
        }
        Value::Nil
    })
}
pub(super) fn l1_heap_pop(id: i64) -> Result<Value, String> {
    l1_heap_op(id, |hp| {
        if hp.is_empty() {
            return Value::Nil;
        }
        let top = hp.swap_remove(0);
        let mut i = 0;
        loop {
            let (l, r) = (2 * i + 1, 2 * i + 2);
            let mut best = i;
            if l < hp.len()
                && crate::interp::cmp_values(&hp[l], &hp[best]).unwrap_or(std::cmp::Ordering::Equal)
                    == std::cmp::Ordering::Less
            {
                best = l;
            }
            if r < hp.len()
                && crate::interp::cmp_values(&hp[r], &hp[best]).unwrap_or(std::cmp::Ordering::Equal)
                    == std::cmp::Ordering::Less
            {
                best = r;
            }
            if best == i {
                break;
            }
            hp.swap(i, best);
            i = best;
        }
        top
    })
}
pub(super) fn l1_heap_to_list(id: i64) -> Result<Value, String> {
    l1_heap_op(id, |hp| {
        let mut copy = hp.clone();
        copy.sort_by(|a, b| crate::interp::cmp_values(a, b).unwrap_or(std::cmp::Ordering::Equal));
        list_val(copy)
    })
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
