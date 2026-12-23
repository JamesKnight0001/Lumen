//! `v as T`: what the interpreter and the VM do, and which values every
//! engine refuses.

use crate::ast::Type;
use crate::cabi::{canonical_scalar, DataModel};
use crate::interp::{kind_name, Value};

/// How the message begins for a value that `v as ty` refuses, or `None` for a
/// type that is no number, bool or pointer: that cast leaves `v` as it is.
/// A compiled program passes the text to the runtime, which adds the type.
pub fn refusal(ty: &Type) -> Option<String> {
    let expected = match ty {
        Type::Ptr(_) | Type::FnPtr { .. } => {
            return Some("cast to a pointer expected a number or buffer".into())
        }
        Type::Named(name) if name == "ptr" => "a number or buffer",
        Type::Named(name) if name == "bool" => "a bool",
        Type::Named(name) if is_number(name) => "a number",
        _ => return None,
    };
    let Type::Named(name) = ty else { return None };
    Some(format!("cast to {name} expected {expected}"))
}

// The width of a C type depends on the target, but not that it is a number.
fn scalar(name: &str) -> &str {
    canonical_scalar(name, DataModel::host_default())
}

fn is_float(name: &str) -> bool {
    matches!(scalar(name), "f16" | "bf16" | "f32" | "f64")
}

/// `f16`, `bf16`, `f32` or `f64` if `ty` is one of them or another name of it.
pub fn float_type(ty: &Type) -> Option<&str> {
    match ty {
        Type::Named(name) if is_float(name) => Some(scalar(name)),
        _ => None,
    }
}

fn is_number(name: &str) -> bool {
    is_float(name)
        || matches!(
            scalar(name),
            "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "i128" | "u128" | "isize" | "usize"
        )
}

/// How the message begins if parameter `index` of a `@nogc` function is a
/// number and gets a value that is none.
pub fn parameter_refusal(function: &str, index: usize, param: &crate::ast::Param) -> Option<String> {
    let Type::Named(name) = &param.ty else { return None };
    is_number(name).then(|| {
        let function = crate::imports::source_name(function);
        format!("{function} argument {} ('{}') expected a number", index + 1, param.name)
    })
}

/// Refuses such a value for that parameter.
pub fn check_parameter(v: &Value, ty: &Type, what: &str) -> Result<(), String> {
    match ty {
        Type::Named(name) if is_float(name) => refuse_no_float(v, what),
        _ => refuse_object(v, what),
    }
}

/// An error if `v` is a value that has no number: only its address could be used.
pub fn refuse_object(v: &Value, what: &str) -> Result<(), String> {
    match v {
        Value::List(_) | Value::Map(_) | Value::Func(..) | Value::Struct { .. } => {
            Err(format!("{what}, got {}", kind_name(v)))
        }
        _ => Ok(()),
    }
}

/// The same for a float, which cannot be the address of a text or buffer.
pub fn refuse_no_float(v: &Value, what: &str) -> Result<(), String> {
    match v {
        Value::Str(_) | Value::CBuf(_) => Err(format!("{what}, got {}", kind_name(v))),
        _ => refuse_object(v, what),
    }
}

pub fn cast(v: &Value, ty: &Type) -> Result<Value, String> {
    if let (Value::Int(n), Type::Named(t)) = (v, ty) {
        return Ok(match t.as_str() {
            name if is_float(name) => Value::Float(*n as f64),
            "u8" => Value::Int(i64::from(*n as u8)),
            "i8" => Value::Int(i64::from(*n as i8)),
            "u16" => Value::Int(i64::from(*n as u16)),
            "i16" => Value::Int(i64::from(*n as i16)),
            "u32" => Value::Int(i64::from(*n as u32)),
            "i32" => Value::Int(i64::from(*n as i32)),
            _ => Value::Int(*n),
        });
    }
    match (v, ty) {
        (Value::Float(x), Type::Named(t))
            if matches!(
                t.as_str(),
                "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "int"
            ) =>
        {
            Ok(Value::Int(*x as i64))
        }
        (Value::CBuf(b), Type::Ptr(_) | Type::FnPtr { .. }) => {
            Ok(Value::Int(b.borrow().as_ptr() as i64))
        }
        (Value::List(_) | Value::Map(_) | Value::Func(..) | Value::Struct { .. }, _) => {
            if let Some(what) = refusal(ty) {
                refuse_object(v, &what)?;
            }
            Ok(v.clone())
        }
        _ => Ok(v.clone()),
    }
}
