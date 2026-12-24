//! The arguments of a method that must be a string or an int. `rt_text_arg` and
//! `rt_int_arg` in the C runtime word the errors the same way.

use super::{kind_name, Value};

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
