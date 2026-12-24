//! Values of enums with payloads, for the VM and the tree interpreter. The
//! native engines have the same in `lumen_rt/enum_values.c`.
//!
//! `typecheck::lower_enums` stores such a value in a struct. Its first field,
//! `#tag`, says which variant it is and how many of the others count.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use super::{map_key, MapHost, Value};
use crate::imports::source_name;
use crate::lstr::LStr;
use crate::typecheck::ENUM_TAG;

type Fields = [(Rc<str>, Value)];

/// A hash looks this deep.
const HASH_DEPTH: usize = 4;

/// The name of the variant and its payloads; `None` for a plain struct.
fn variant(fields: &Fields) -> Option<(String, &Fields)> {
    let ((name, Value::Str(tag)), payloads) = fields.split_first()? else { return None };
    if **name != *ENUM_TAG {
        return None;
    }
    let tag = tag.text();
    let (path, count) = tag.rsplit_once('/')?;
    let name = path.rsplit_once('.').map_or(path, |(_, variant)| variant);
    Some((name.to_string(), payloads.get(..count.parse().ok()?)?))
}

pub(crate) fn is_enum_value(v: &Value) -> bool {
    matches!(v, Value::Struct { fields, .. } if fields.borrow().first().is_some_and(|(name, _)| **name == *ENUM_TAG))
}

/// Whether `v` is the variant that `tag` names (`builtin_names::IS_VARIANT`).
pub(crate) fn is_variant(v: Option<&Value>, tag: Option<&Value>) -> bool {
    let (Some(Value::Struct { fields, .. }), Some(Value::Str(tag))) = (v, tag) else { return false };
    let fields = fields.borrow();
    matches!(fields.first(), Some((name, Value::Str(own))) if **name == *ENUM_TAG && (Rc::ptr_eq(own, tag) || own == tag))
}

/// What a struct or an enum value shows, where neither has a `__str__`:
/// `Point(x: 1, y: 2)`, `Shape.Box(1, 2)`, `Shape.Dot`.
pub(crate) fn struct_text<E>(
    name: &str,
    fields: &Fields,
    mut show: impl FnMut(&Value) -> Result<LStr, E>,
) -> Result<LStr, E> {
    let name = source_name(name);
    let Some((variant, payloads)) = variant(fields) else {
        let parts = fields
            .iter()
            .map(|(k, v)| Ok(LStr::entry(k.as_bytes(), &show(v)?)))
            .collect::<Result<Vec<_>, E>>()?;
        return Ok(LStr::listing(&format!("{name}("), &parts, ")"));
    };
    if payloads.is_empty() {
        return Ok(format!("{name}.{variant}").into());
    }
    let parts = payloads.iter().map(|(_, v)| show(v)).collect::<Result<Vec<_>, E>>()?;
    Ok(LStr::listing(&format!("{name}.{variant}("), &parts, ")"))
}

/// The pairs that must be equal for two enum values to be equal, the first
/// pair last. `None` if the variants differ.
pub(super) fn payload_pairs(a: &Value, b: &Value) -> Option<Vec<(Value, Value)>> {
    let (Value::Struct { fields: x, .. }, Value::Struct { fields: y, .. }) = (a, b) else { return None };
    if Rc::ptr_eq(x, y) {
        return Some(Vec::new());
    }
    let (x, y) = (x.borrow(), y.borrow());
    let ((_, Value::Str(p)), (name, Value::Str(q))) = (x.first()?, y.first()?) else { return None };
    if **name != *ENUM_TAG || p != q {
        return None;
    }
    let (_, payloads) = variant(&x)?;
    Some(payloads.iter().zip(&y[1..]).map(|((_, p), (_, q))| (p.clone(), q.clone())).rev().collect())
}

/// The hash of a list, a map or an enum value as a key. Equal values have equal
/// hashes. It looks a few levels deep, so that a long chain or a list that
/// contains itself costs little.
pub(super) fn hash<H: MapHost>(host: &mut H, v: &Value) -> Result<i64, String> {
    let mut hasher = DefaultHasher::new();
    add(host, v, &mut hasher, 0)?;
    Ok(hasher.finish() as i64)
}

fn add<H: MapHost>(host: &mut H, v: &Value, to: &mut DefaultHasher, depth: usize) -> Result<(), String> {
    match v {
        Value::List(_) | Value::Map(_) if depth == HASH_DEPTH => 1u8.hash(to),
        Value::List(items) => {
            let items = items.borrow().clone();
            for item in &items {
                add(host, item, to, depth + 1)?;
            }
            items.len().hash(to);
        }
        Value::Map(m) => {
            let entries: Vec<(Value, Value)> = m.borrow().iter().cloned().collect();
            // The order of the keys does not count.
            let mut sum = 0u64;
            for (k, v) in &entries {
                let mut entry = DefaultHasher::new();
                add(host, k, &mut entry, depth + 1)?;
                add(host, v, &mut entry, depth + 1)?;
                sum = sum.wrapping_add(entry.finish());
            }
            sum.hash(to);
        }
        Value::Struct { fields, .. } => {
            if let Some(own) = host.key_hash(v)? {
                own.hash(to);
            } else if host.has_key_method(v, "__eq__") {
                3u8.hash(to);
            } else if !is_enum_value(v) {
                (Rc::as_ptr(fields) as *const () as usize).hash(to);
            } else if depth < HASH_DEPTH {
                let parts: Vec<Value> = fields.borrow().iter().map(|(_, v)| v.clone()).collect();
                for part in &parts {
                    add(host, part, to, depth + 1)?;
                }
            }
        }
        _ => map_key(v).hash(to),
    }
    Ok(())
}
