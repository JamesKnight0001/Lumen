//! The errors for a value of a kind that a builtin function cannot take. The
//! native runtime words them the same way in `needs_die` and
//! `lumen_range_int`.

use super::{kind_name, Value};

/// The error for `name(value)`; `None` if `name` is no such builtin.
pub(crate) fn needs(name: &str, value: &Value) -> Option<String> {
    let wants = match name {
        "len" => "a list, a map or a string",
        "abs" | "round" => "a number",
        "int" | "float" => "a number or a string",
        "is_digit" | "is_alpha" | "is_space" => "a string",
        "enumerate" => "a list",
        "zip" => "two lists",
        "join" => "a list of strings",
        _ => return None,
    };
    Some(format!("{name}() needs {wants}, not {}", kind_name(value)))
}

/// The error for the first of the values that is no int.
pub(crate) fn range_needs_ints(values: &[&Value]) -> String {
    let wrong = values.iter().find(|v| !matches!(v, Value::Int(_)));
    let kind = wrong.map_or("nil", |v| kind_name(v));
    let hint = if kind == "f64" { "; convert it with int(x)" } else { "" };
    format!("a range needs ints, not {kind}{hint}")
}

/// The string of an argument of a method.
pub(crate) fn text(value: Option<&Value>) -> Result<&[u8], String> {
    match value {
        Some(Value::Str(s)) => Ok(s.as_bytes()),
        other => Err(crate::builtins::no_string(other.unwrap_or(&Value::Nil))),
    }
}

/// The integer of an argument of a method.
pub(crate) fn int(value: Option<&Value>) -> Result<i64, String> {
    match value {
        Some(Value::Int(n)) => Ok(*n),
        other => Err(format!("expected an int, got {}", kind_name(other.unwrap_or(&Value::Nil)))),
    }
}

/// The items of a list joined with `separator`.
pub(crate) fn join(items: &[Value], separator: &[u8]) -> Result<Value, String> {
    if let Some(wrong) = items.iter().find(|v| !matches!(v, Value::Str(_))) {
        return Err(format!(
            "join() needs strings, not {}; convert the items, as in [str(x) for x in xs]",
            kind_name(wrong)
        ));
    }
    Ok(Value::text(super::join_values(items, separator)))
}
