//! `clear`, `copy`, `pop`, `update` and `setdefault` of maps, for the
//! interpreter and the VM. The native ones are in `lumen_rt/maps.c`.

use super::*;

pub(crate) const NAMES: &[&str] = &["clear", "copy", "pop", "update", "setdefault"];

/// Calls method `name` of a map. `None` means that it is none of `NAMES`.
pub(crate) fn call<H: MapHost>(
    host: &mut H,
    map: &Rc<RefCell<LumenMap>>,
    name: &str,
    args: &[Value],
) -> Result<Option<Value>, String> {
    if !NAMES.contains(&name) {
        return Ok(None);
    }
    crate::arity::check(Kind::Map, name, args.len())?;
    crate::arity::check_types(Kind::Map, name, args, |_| true)?;
    // Keys can have an `__eq__`, so nothing stays borrowed over `map_set`.
    let pairs = |m: &Rc<RefCell<LumenMap>>| -> Vec<(Value, Value)> {
        m.borrow().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    };
    Ok(Some(match name {
        "clear" => {
            // The old entries are dropped after the borrow ends.
            let old = std::mem::take(&mut *map.borrow_mut());
            drop(old);
            Value::Nil
        }
        "copy" => {
            let out = Value::new_map(LumenMap::default());
            if let Value::Map(into) = &out {
                for (k, v) in pairs(map) {
                    host.map_set(into, k, v)?;
                }
            }
            out
        }
        "pop" => match (host.map_remove(map, &args[0])?, args.get(1)) {
            (Some(v), _) => v,
            (None, Some(default)) => default.clone(),
            (None, None) => {
                return Err("map.pop: the map has no such key; give a default: m.pop(key, default)".into())
            }
        },
        "update" => {
            let Value::Map(other) = &args[0] else {
                unreachable!("`arity::check_types` has checked it")
            };
            if !Rc::ptr_eq(map, other) {
                for (k, v) in pairs(other) {
                    host.map_set(map, k, v)?;
                }
            }
            Value::Nil
        }
        _ => match host.map_get(map, &args[0])? {
            Some(v) => v,
            None => {
                host.map_set(map, args[0].clone(), args[1].clone())?;
                args[1].clone()
            }
        },
    }))
}
