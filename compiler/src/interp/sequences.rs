//! `a + b` and `a += b` for lists, and `"ab" * 3` and `[0] * 3`, for the VM and
//! the tree interpreter. The native ones are in `lumen_rt/sequences.c`.

use super::string_methods::with_room;
use super::*;
use crate::int_ops::{arithmetic, IntOp};

const LIST_TOO_LARGE: &str = "list too large";
const TEXT_TOO_LARGE: &str = "repeated string too large";

fn list_with_room(size: usize) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    out.try_reserve_exact(size).map_err(|_| LIST_TOO_LARGE)?;
    Ok(out)
}

/// `a + b`: a new list.
pub(super) fn join(a: &RefCell<Vec<Value>>, b: &RefCell<Vec<Value>>) -> Result<Value, String> {
    let (a, b) = (a.borrow(), b.borrow());
    let mut out = list_with_room(a.len() + b.len())?;
    out.extend_from_slice(&a);
    out.extend_from_slice(&b);
    Ok(Value::new_list(out))
}

/// `a += b` and `a.extend(b)`: the items of `b` go into `a` itself.
pub(super) fn extend(a: &RefCell<Vec<Value>>, b: &RefCell<Vec<Value>>) {
    // Copy first: `xs += xs` borrows the same list.
    let more = b.borrow().clone();
    a.borrow_mut().extend(more);
}

/// `[0] * n`: the items `n` times, none for `n` below 1.
pub(super) fn repeat_list(items: &RefCell<Vec<Value>>, n: i64) -> Result<Value, String> {
    let items = items.borrow();
    let count = usize::try_from(n).unwrap_or(0);
    let mut out = list_with_room(items.len().checked_mul(count).ok_or(LIST_TOO_LARGE)?)?;
    if let [item] = items.as_slice() {
        out.resize(count, item.clone());
    } else if !items.is_empty() {
        for _ in 0..count {
            out.extend_from_slice(&items);
        }
    }
    Ok(Value::new_list(out))
}

/// `"ab" * n` and `s.repeat(n)`
pub(super) fn repeat_text(s: &[u8], n: i64) -> Result<Vec<u8>, String> {
    let count = usize::try_from(n).unwrap_or(0);
    let size = s.len().checked_mul(count).ok_or(TEXT_TOO_LARGE)?;
    // Doubles what is there, so that it takes few copies.
    let mut out = with_room(size, TEXT_TOO_LARGE)?;
    if size > 0 {
        out.extend_from_slice(s);
    }
    while out.len() < size {
        let more = out.len().min(size - out.len());
        out.extend_from_within(..more);
    }
    Ok(out)
}

/// `sum(items)`.
pub(crate) fn sum(items: &[Value]) -> Result<Value, String> {
    let ints = items.iter().try_fold(Some(0), |total: Option<i64>, v| match (total, v) {
        (Some(total), Value::Int(n)) => arithmetic(IntOp::Sum, total, *n).map(Some),
        _ => Ok(None),
    });
    if items.iter().all(|v| matches!(v, Value::Int(_))) {
        return ints.map(|total| Value::Int(total.unwrap_or(0)));
    }
    if let Some(other) = items.iter().find(|v| !matches!(v, Value::Int(_) | Value::Float(_))) {
        return Err(format!("sum() needs numbers, not {}", super::kind_name(other)));
    }
    Ok(Value::Float(items.iter().map(num_of).sum()))
}
