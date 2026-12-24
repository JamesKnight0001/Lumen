//! The order of values for `sort`, `sort_by`, `min`, `max` and heaps. The
//! native runtime has the same in `num_order` and `sort.c`.

use super::content_eq::{self, too_deep, DEPTH};
use super::operators::operand_error;
use super::{MapHost, Value};
use crate::ast::BinOp;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::rc::Rc;

/// The order of two numbers. It is exact, also between a large integer and a
/// float, and NaN comes after every other number.
fn numbers(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Some(x.cmp(y)),
        (Value::Float(x), Value::Float(y)) => {
            Some(x.partial_cmp(y).unwrap_or_else(|| x.is_nan().cmp(&y.is_nan())))
        }
        (Value::Int(x), Value::Float(y)) => Some(int_float(*x, *y)),
        (Value::Float(x), Value::Int(y)) => Some(int_float(*y, *x).reverse()),
        _ => None,
    }
}

fn int_float(x: i64, y: f64) -> Ordering {
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if y.is_nan() || y >= LIMIT {
        return Ordering::Less;
    }
    if y < -LIMIT {
        return Ordering::Greater;
    }
    let whole = y as i64;
    let rest = y - whole as f64;
    x.cmp(&whole).then_with(|| 0.0.partial_cmp(&rest).unwrap_or(Ordering::Equal))
}

/// The order of two numbers or two strings.
pub(crate) fn plain(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Str(x), Value::Str(y)) => Some(x.cmp(y)),
        _ => numbers(a, b),
    }
}

const NO_ORDER: &str = "these values have no order: use all numbers, all strings, lists of these, \
                        or structs with `__lt__`";

/// An engine that can call the `__lt__` of a struct.
pub(crate) trait LessThan {
    /// `a < b` by the `__lt__` of `a`, or None if it has none.
    fn less(&mut self, a: &Value, b: &Value) -> Option<Result<bool, String>>;
    /// `a == b`
    fn same(&mut self, a: &Value, b: &Value) -> Result<bool, String>;
}

/// `x op y` for two lists: their first items that are not equal decide, and a
/// list is smaller than a longer one that starts with it. `lists_ordered` in
/// `lumen_rt/equality.c` is the same for native programs.
pub(crate) fn lists<H: MapHost>(
    host: &mut H,
    op: BinOp,
    x: &RefCell<Vec<Value>>,
    y: &RefCell<Vec<Value>>,
    depth: usize,
) -> Result<Value, String> {
    if depth == DEPTH {
        return Err(too_deep());
    }
    // `__eq__` and `__lt__` may change the lists, so no borrow lasts.
    for i in 0.. {
        let pair = (x.borrow().get(i).cloned(), y.borrow().get(i).cloned());
        let (Some(p), Some(q)) = pair else { break };
        if !content_eq::equal(host, &p, &q)? {
            return match (&p, &q) {
                (Value::List(p), Value::List(q)) => lists(host, op, p, q, depth + 1),
                _ => host.ordered(op, &p, &q),
            };
        }
    }
    let order = x.borrow().len().cmp(&y.borrow().len());
    Ok(Value::Bool(match op {
        BinOp::Lt => order.is_lt(),
        BinOp::Le => order.is_le(),
        BinOp::Gt => order.is_gt(),
        _ => order.is_ge(),
    }))
}

/// Why two values could not be put in order.
enum Fault {
    /// These two have no order. They may be items of the compared lists.
    NoOrder(Value, Value),
    Raised(String),
}

impl From<String> for Fault {
    fn from(error: String) -> Self {
        Fault::Raised(error)
    }
}

/// The error for sorting and heaps.
impl From<Fault> for String {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::NoOrder(..) => NO_ORDER.into(),
            Fault::Raised(error) => error,
        }
    }
}

/// The order of two values: numbers, strings, lists item by item, and structs
/// by their `__lt__`.
fn compare(
    a: &Value,
    b: &Value,
    engine: &mut dyn LessThan,
    depth: usize,
) -> Result<Ordering, Fault> {
    if let (Value::List(x), Value::List(y)) = (a, b) {
        if Rc::ptr_eq(x, y) {
            return Ok(Ordering::Equal);
        }
        if depth == DEPTH {
            return Err(too_deep().into());
        }
        // `__lt__` may change the lists, so no borrow lasts.
        for i in 0.. {
            let pair = (x.borrow().get(i).cloned(), y.borrow().get(i).cloned());
            let (Some(p), Some(q)) = pair else { break };
            // Items that are equal need no order, as in `[nil, 1]`.
            if plain(&p, &q).is_none() && engine.same(&p, &q)? {
                continue;
            }
            match compare(&p, &q, engine, depth + 1)? {
                Ordering::Equal => {}
                order => return Ok(order),
            }
        }
        let order = x.borrow().len().cmp(&y.borrow().len());
        return Ok(order);
    }
    if let Some(order) = plain(a, b) {
        return Ok(order);
    }
    let before = engine.less(a, b).transpose()?;
    if before == Some(true) {
        return Ok(Ordering::Less);
    }
    let after = engine.less(b, a).transpose()?;
    if after == Some(true) {
        return Ok(Ordering::Greater);
    }
    match before.or(after) {
        Some(_) => Ok(Ordering::Equal),
        None => Err(Fault::NoOrder(a.clone(), b.clone())),
    }
}

/// Sorts numbers or strings. For other keys it returns false and leaves the
/// items alone.
fn sort_plain<T>(items: &mut [T], key: impl Fn(&T) -> &Value) -> bool {
    let strings = items.iter().filter(|i| matches!(key(i), Value::Str(_))).count();
    let numbers = items.iter().filter(|i| matches!(key(i), Value::Int(_) | Value::Float(_))).count();
    if strings != items.len() && numbers != items.len() {
        return false;
    }
    items.sort_by(|a, b| plain(key(a), key(b)).unwrap_or(Ordering::Equal));
    true
}

/// A stable sort for an order that may fail. The sort of the standard library
/// may panic when an `__lt__` is not a consistent order.
fn sort_any<T: Clone>(
    items: &mut [T],
    key: &impl Fn(&T) -> &Value,
    engine: &mut dyn LessThan,
) -> Result<(), String> {
    if items.len() < 2 {
        return Ok(());
    }
    let (left, right) = items.split_at_mut(items.len() / 2);
    sort_any(left, key, engine)?;
    sort_any(right, key, engine)?;
    let mut merged = Vec::with_capacity(left.len() + right.len());
    let (mut i, mut j) = (0, 0);
    while i < left.len() && j < right.len() {
        let order = compare(key(&left[i]), key(&right[j]), engine, 0)?;
        if order == Ordering::Greater {
            merged.push(right[j].clone());
            j += 1;
        } else {
            merged.push(left[i].clone());
            i += 1;
        }
    }
    merged.extend_from_slice(&left[i..]);
    merged.extend_from_slice(&right[j..]);
    items.clone_from_slice(&merged);
    Ok(())
}

/// `list.sort()`. The list changes only when the whole sort succeeds.
pub(crate) fn sort(list: &RefCell<Vec<Value>>, engine: &mut dyn LessThan) -> Result<(), String> {
    if sort_plain(&mut list.borrow_mut(), |item| item) {
        return Ok(());
    }
    let mut items = list.borrow().clone();
    sort_any(&mut items, &|item| item, engine)?;
    *list.borrow_mut() = items;
    Ok(())
}

/// Sorts pairs of a key and its item, and returns the items.
pub(crate) fn sort_by_key(
    mut pairs: Vec<(Value, Value)>,
    engine: &mut dyn LessThan,
) -> Result<Vec<Value>, String> {
    if !sort_plain(&mut pairs, |(key, _)| key) {
        sort_any(&mut pairs, &|(key, _)| key, engine)?;
    }
    Ok(pairs.into_iter().map(|(_, item)| item).collect())
}

/// `min(items)` and `max(items)`: the first of the smallest or largest items.
/// Items without an order raise the error of `<`.
pub(crate) fn pick(
    name: &str,
    items: &RefCell<Vec<Value>>,
    engine: &mut dyn LessThan,
) -> Result<Value, String> {
    let wanted = if name == "min" { Ordering::Less } else { Ordering::Greater };
    let nan = |v: &Value| matches!(v, Value::Float(x) if x.is_nan());
    let first = items.borrow().first().cloned();
    let mut best = first.ok_or_else(|| format!("{name}() of an empty list"))?;
    for i in 1.. {
        // `__lt__` may change the list, so no borrow lasts.
        let Some(item) = items.borrow().get(i).cloned() else { break };
        let order = compare(&item, &best, engine, 0).map_err(|fault| match fault {
            Fault::NoOrder(a, b) => operand_error(BinOp::Lt, &a, &b),
            Fault::Raised(error) => error,
        })?;
        if order == wanted && !nan(&item) && !nan(&best) {
            best = item;
        }
    }
    Ok(best)
}

/// Whether `a` goes before `b` in a heap.
pub(crate) fn heap_before(a: &Value, b: &Value, engine: &mut dyn LessThan) -> Result<bool, String> {
    let order = compare(a, b, engine, 0)?;
    Ok(order == Ordering::Less)
}

/// `heap.to_list`: the items in order.
pub(crate) fn heap_sorted(items: Vec<Value>, engine: &mut dyn LessThan) -> Result<Value, String> {
    let list = RefCell::new(items);
    sort(&list, engine)?;
    Ok(Value::new_list(list.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_and_floats_have_one_exact_order() {
        let big = 9_007_199_254_740_992i64;
        let sorted = [
            Value::Float(f64::NEG_INFINITY),
            Value::Int(i64::MIN),
            Value::Float(-0.5),
            Value::Int(0),
            Value::Float(0.5),
            Value::Float(big as f64),
            Value::Int(big + 1),
            Value::Int(i64::MAX),
            Value::Float(9_223_372_036_854_775_808.0),
            Value::Float(f64::INFINITY),
            Value::Float(f64::NAN),
        ];
        for (i, a) in sorted.iter().enumerate() {
            for (j, b) in sorted.iter().enumerate() {
                assert_eq!(plain(a, b), Some(i.cmp(&j)), "items {i} and {j}");
            }
        }
    }
}
