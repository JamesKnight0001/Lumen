//! Lists, maps and enum values as keys of maps, for the VM and the tree
//! interpreter. The native engines have the same in `lumen_rt/container_keys.c`.
//!
//! Such a key counts by its contents. So the map stores a copy of it, and what
//! the map gives out is a copy too: nothing that the program can change is a
//! key. A struct in a key is not copied, since it counts by its own methods or
//! by identity.

use super::*;

/// How deep the lists and maps of a key may be nested.
const DEPTH: usize = 200;

/// Whether `v` is, or holds in the payloads of enums, a list or a map. A chain
/// of enum values can be long, so the rest to look at is not on the stack.
fn holds_container(v: &Value) -> bool {
    let mut todo = vec![v.clone()];
    while let Some(v) = todo.pop() {
        match &v {
            Value::List(_) | Value::Map(_) => return true,
            Value::Struct { fields, .. } if enum_values::is_enum_value(&v) => {
                todo.extend(fields.borrow().iter().map(|(_, v)| v.clone()));
            }
            _ => {}
        }
    }
    false
}

/// The copy of a key that a map stores.
pub(super) fn own(key: &Value) -> Result<Value, String> {
    copy(key, 0)
}

fn copy(v: &Value, depth: usize) -> Result<Value, String> {
    if v.is_scalar() || !holds_container(v) {
        return Ok(v.clone());
    }
    if depth == DEPTH {
        return Err(format!(
            "cannot use this value as a map key: it contains itself or is nested more than {DEPTH} deep"
        ));
    }
    Ok(match v {
        Value::List(items) => {
            let items = items.borrow().iter().map(|v| copy(v, depth + 1)).collect::<Result<_, _>>()?;
            Value::new_list(items)
        }
        // Keys of a map are never changed, so only the values need copies.
        Value::Map(m) => {
            let mut out = LumenMap::default();
            for (k, v) in m.borrow().iter() {
                out.set(k.clone(), copy(v, depth + 1)?);
            }
            Value::new_map(out)
        }
        Value::Struct { name, fields } => {
            let fields = fields
                .borrow()
                .iter()
                .map(|(k, v)| Ok((k.clone(), copy(v, depth + 1)?)))
                .collect::<Result<_, String>>()?;
            Value::new_struct(name.clone(), fields, true)
        }
        other => other.clone(),
    })
}

/// What the program gets for a stored key.
pub(crate) fn handed_out(key: &Value) -> Value {
    match key {
        // The stored key was copied once, so it is not nested too deep.
        Value::List(_) | Value::Map(_) | Value::Struct { .. } => own(key).unwrap_or_else(|_| key.clone()),
        _ => key.clone(),
    }
}
