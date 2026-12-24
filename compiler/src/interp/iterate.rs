//! Values that `sum`, `min`, `max` and `in` go through like a `for` loop, for
//! the VM and the tree interpreter. `items_of` and `lumen_contains` in the
//! native runtime are the same.

use std::cell::RefCell;
use std::rc::Rc;

use super::{content_eq, MapHost, Value};

type Items = Rc<RefCell<Vec<Value>>>;

/// The error of `in` for a struct without items.
pub(crate) const NOT_IN: &str = "'in' requires a list, map, string, generator, or __contains__ struct";

/// Calls `each` with the items that a `for` loop gives, until it returns
/// false. The answer is false for a value that a loop cannot go through.
fn walk<H: MapHost>(
    host: &mut H,
    value: &Value,
    mut each: impl FnMut(&mut H, Value) -> Result<bool, String>,
) -> Result<bool, String> {
    let source = match host.key_method(value.clone(), "__iter__", Vec::new()) {
        Some(result) => result?,
        None => value.clone(),
    };
    match &source {
        Value::List(items) => {
            // By index, because the calls may change the list.
            for i in 0.. {
                let Some(item) = items.borrow().get(i).cloned() else { break };
                if !each(host, item)? {
                    break;
                }
            }
        }
        Value::Map(map) => {
            let mut state = 0;
            loop {
                let key = map.borrow().next_key(&mut state)?;
                let Some(key) = key else { break };
                if !each(host, key)? {
                    break;
                }
            }
        }
        Value::Str(s) => {
            for piece in s.pieces() {
                if !each(host, Value::text(piece))? {
                    break;
                }
            }
        }
        Value::Struct { fields, .. } if host.has_key_method(&source, "__lm_step") => loop {
            let more = host.key_method(source.clone(), "__lm_step", Vec::new());
            let more = more.unwrap_or(Ok(Value::Bool(false)))?;
            if !host.key_truthy(&more)? {
                break;
            }
            let item = fields.borrow().iter().find(|(k, _)| &**k == "__val").map(|(_, v)| v.clone());
            if !each(host, item.unwrap_or(Value::Nil))? {
                break;
            }
        },
        Value::Struct { .. } if host.has_key_method(&source, "__next__") => loop {
            let item = host.key_method(source.clone(), "__next__", Vec::new()).unwrap_or(Ok(Value::Nil))?;
            if matches!(item, Value::Nil) || !each(host, item)? {
                break;
            }
        },
        _ => return Ok(false),
    }
    Ok(true)
}

/// The list of items for the builtin function `name`; a list is itself.
pub(crate) fn items_of<H: MapHost>(host: &mut H, name: &str, value: &Value) -> Result<Items, String> {
    if let Value::List(items) = value {
        return Ok(Rc::clone(items));
    }
    let mut items = Vec::new();
    let known = walk(host, value, |_, item| {
        items.push(item);
        Ok(true)
    })?;
    if !known {
        return Err(format!(
            "{name}() needs a list, a generator or another value that a `for` loop goes through, not {}",
            super::kind_name(value)
        ));
    }
    Ok(Rc::new(RefCell::new(items)))
}

/// `target in value` for a struct without `__contains__`. It stops at the
/// first item that is equal; `None` when a loop cannot go through the value.
pub(crate) fn contains<H: MapHost>(host: &mut H, value: &Value, target: &Value) -> Result<Option<bool>, String> {
    let mut found = false;
    let known = walk(host, value, |host, item| {
        found = content_eq::equal(host, &item, target)?;
        Ok(!found)
    })?;
    Ok(known.then_some(found))
}
