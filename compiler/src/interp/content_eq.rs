//! What `==` says about two values, for the VM and the tree interpreter.
//! `!=`, `in` and the list methods `contains`, `index`, `count` and `remove`
//! ask the same question. The native engines have it in `lumen_rt/equality.c`.
//!
//! Lists and maps are equal when their contents are, also nested. So are values
//! of an enum with payloads. A struct answers with its `__eq__`, or by identity
//! when it has none, as functions and byte buffers do. Keys of maps have their own rule: see `struct_keys`.

use std::cell::RefCell;
use std::rc::Rc;

use super::{enum_values, values_eq, LumenMap, MapHost, Value};

/// The nesting at which a comparison stops, the same as for ordering lists.
pub(super) const DEPTH: usize = 200;

/// The error for lists or maps nested deeper than `DEPTH`.
pub(super) fn too_deep() -> String {
    format!("cannot compare these values: they contain themselves or are nested more than {DEPTH} deep")
}

/// The answer that needs no user code and no walk through the contents.
fn quick(a: &Value, b: &Value) -> Option<bool> {
    match (a, b) {
        (Value::List(x), Value::List(y)) if !Rc::ptr_eq(x, y) => {
            (x.borrow().len() != y.borrow().len()).then_some(false)
        }
        (Value::Map(x), Value::Map(y)) if !Rc::ptr_eq(x, y) => {
            (x.borrow().len() != y.borrow().len()).then_some(false)
        }
        (Value::Struct { .. }, _) => None,
        _ => Some(values_eq(a, b)),
    }
}

/// `a == b`
pub(crate) fn equal<H: MapHost>(host: &mut H, a: &Value, b: &Value) -> Result<bool, String> {
    equal_at(host, a, b, 0)
}

fn equal_at<H: MapHost>(host: &mut H, a: &Value, b: &Value, depth: usize) -> Result<bool, String> {
    if let Some(answer) = quick(a, b) {
        return Ok(answer);
    }
    if let Value::Struct { .. } = a {
        return match host.key_method(a.clone(), "__eq__", vec![b.clone()]) {
            Some(result) => {
                let answer = result?;
                host.key_truthy(&answer)
            }
            None if enum_values::is_enum_value(a) => enums_equal(host, a, b, depth),
            None => Ok(values_eq(a, b)),
        };
    }
    if depth == DEPTH {
        return Err(too_deep());
    }
    match (a, b) {
        (Value::List(x), Value::List(y)) => lists_equal(host, x, y, depth + 1),
        (Value::Map(x), Value::Map(y)) => maps_equal(host, x, y, depth + 1),
        _ => Ok(false),
    }
}

/// A chain of enum values, such as a linked list, can be long, so the pairs
/// still to compare are in a list and not on the stack.
fn enums_equal<H: MapHost>(host: &mut H, a: &Value, b: &Value, depth: usize) -> Result<bool, String> {
    let mut todo = vec![(a.clone(), b.clone())];
    while let Some((a, b)) = todo.pop() {
        if enum_values::is_enum_value(&a) && !host.has_key_method(&a, "__eq__") {
            let Some(pairs) = enum_values::payload_pairs(&a, &b) else { return Ok(false) };
            todo.extend(pairs);
        } else if !equal_at(host, &a, &b, depth)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `__eq__` may change the lists, so no borrow lasts while it runs.
fn lists_equal<H: MapHost>(
    host: &mut H,
    x: &RefCell<Vec<Value>>,
    y: &RefCell<Vec<Value>>,
    depth: usize,
) -> Result<bool, String> {
    let mut at = 0;
    loop {
        let (p, q) = {
            let (x, y) = (x.borrow(), y.borrow());
            loop {
                let (Some(p), Some(q)) = (x.get(at), y.get(at)) else {
                    return Ok(x.len() == y.len());
                };
                at += 1;
                match quick(p, q) {
                    Some(true) => {}
                    Some(false) => return Ok(false),
                    None => break (p.clone(), q.clone()),
                }
            }
        };
        if !equal_at(host, &p, &q, depth)? {
            return Ok(false);
        }
    }
}

/// The order of the keys does not count.
fn maps_equal<H: MapHost>(
    host: &mut H,
    x: &Rc<RefCell<LumenMap>>,
    y: &Rc<RefCell<LumenMap>>,
    depth: usize,
) -> Result<bool, String> {
    let entries: Vec<(Value, Value)> = x.borrow().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    for (key, value) in &entries {
        let Some(other) = host.map_get(y, key)? else { return Ok(false) };
        if !equal_at(host, value, &other, depth)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The first position from `from` on whose item equals `target`.
fn find<H: MapHost>(
    host: &mut H,
    items: &RefCell<Vec<Value>>,
    target: &Value,
    from: usize,
) -> Result<Option<usize>, String> {
    let mut at = from;
    loop {
        let item = {
            let items = items.borrow();
            loop {
                let Some(item) = items.get(at) else { return Ok(None) };
                match quick(item, target) {
                    Some(true) => return Ok(Some(at)),
                    Some(false) => at += 1,
                    None => break item.clone(),
                }
            }
        };
        if equal_at(host, &item, target, 0)? {
            return Ok(Some(at));
        }
        at += 1;
    }
}

pub(crate) fn contains<H: MapHost>(host: &mut H, items: &RefCell<Vec<Value>>, target: &Value) -> Result<bool, String> {
    Ok(find(host, items, target, 0)?.is_some())
}

/// The list methods that look for a value; `None` for another method.
pub(crate) fn list_method<H: MapHost>(
    host: &mut H,
    items: &RefCell<Vec<Value>>,
    name: &str,
    target: &Value,
) -> Result<Option<Value>, String> {
    Ok(Some(match name {
        "contains" => Value::Bool(contains(host, items, target)?),
        "index" => Value::Int(find(host, items, target, 0)?.map_or(-1, |at| at as i64)),
        "count" => {
            let (mut n, mut from) = (0, 0);
            while let Some(at) = find(host, items, target, from)? {
                n += 1;
                from = at + 1;
            }
            Value::Int(n)
        }
        "remove" => {
            let at = find(host, items, target, 0)?;
            let mut items = items.borrow_mut();
            match at {
                Some(at) if at < items.len() => items.remove(at),
                _ => return Err("list.remove: value not in list".into()),
            };
            Value::Nil
        }
        _ => return Ok(None),
    }))
}
