//! What `v as T` does, for every engine.
//!
//! - An integer type cuts the number to its width. A float loses its fraction
//!   first, and is an error if the rest does not fit 64 bits.
//! - A float type rounds to its precision.
//! - `bool` takes a bool, or nil as false.
//! - A pointer type takes the address of a buffer or of the text of a string.
//! - Any other type leaves the value as it is, like an annotation.
//!
//! nil is 0, 0.0 or a null pointer. The interpreter, the VM and constants
//! use `Cast` itself. A compiled program calls `lumen_cast_*` in
//! `runtime/lumen_rt/casts.c`, which has the same rules and messages.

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cast {
    Int { bits: u8, signed: bool },
    F64,
    F32,
    F16,
    Bf16,
    Bool,
    Address,
    Same,
}

impl Cast {
    pub fn to(ty: &Type, model: DataModel) -> Cast {
        let name = match ty {
            Type::Ptr(_) | Type::FnPtr { .. } => return Cast::Address,
            Type::Named(name) => canonical_scalar(name, model),
            _ => return Cast::Same,
        };
        let int = |bits, signed| Cast::Int { bits, signed };
        match name {
            "i8" => int(8, true),
            "u8" => int(8, false),
            "i16" => int(16, true),
            "u16" => int(16, false),
            "i32" => int(32, true),
            "u32" => int(32, false),
            // A value holds 64 bits with a sign, also for u64.
            "i64" | "u64" | "i128" | "u128" | "isize" | "usize" => int(64, true),
            "f64" => Cast::F64,
            "f32" => Cast::F32,
            "f16" => Cast::F16,
            "bf16" => Cast::Bf16,
            "bool" => Cast::Bool,
            "ptr" => Cast::Address,
            _ => Cast::Same,
        }
    }

    /// `what` is the text of `refusal`.
    pub fn apply(self, v: &Value, what: &str) -> Result<Value, String> {
        Ok(match self {
            Cast::Int { .. } => match v {
                Value::Str(_) => return Err(refused(v, what, "; use int(s) to read a number")),
                _ => Value::Int(self.cut(word(v, what)?)),
            },
            Cast::Address => match v {
                Value::Str(s) => Value::Int(crate::c_text::address(s)),
                _ => Value::Int(word(v, what)?),
            },
            Cast::F64 | Cast::F32 | Cast::F16 | Cast::Bf16 => Value::Float(self.round(match v {
                Value::Float(x) => *x,
                Value::Int(n) => *n as f64,
                Value::Bool(b) => f64::from(u8::from(*b)),
                Value::Nil => 0.0,
                Value::Str(_) => return Err(refused(v, what, "; use float(s) to read a number")),
                _ => return Err(refused(v, what, "")),
            })),
            Cast::Bool => match v {
                Value::Bool(b) => Value::Bool(*b),
                Value::Nil => Value::Bool(false),
                Value::Int(_) | Value::Float(_) => return Err(refused(v, what, "; compare it, as in x != 0")),
                _ => return Err(refused(v, what, "")),
            },
            Cast::Same => v.clone(),
        })
    }

    /// `n` in the width of an integer type.
    pub fn cut(self, n: i64) -> i64 {
        match self {
            Cast::Int { bits: 8, signed: true } => i64::from(n as i8),
            Cast::Int { bits: 8, signed: false } => i64::from(n as u8),
            Cast::Int { bits: 16, signed: true } => i64::from(n as i16),
            Cast::Int { bits: 16, signed: false } => i64::from(n as u16),
            Cast::Int { bits: 32, signed: true } => i64::from(n as i32),
            Cast::Int { bits: 32, signed: false } => i64::from(n as u32),
            _ => n,
        }
    }

    /// `x` in the precision of a float type.
    pub fn round(self, x: f64) -> f64 {
        use crate::builtins::{bf16_bits_to_f32, f16_bits_to_f32, f32_to_bf16_bits, f32_to_f16_bits};
        match self {
            Cast::F32 => f64::from(x as f32),
            Cast::F16 => f64::from(f16_bits_to_f32(f32_to_f16_bits(x as f32))),
            Cast::Bf16 => f64::from(bf16_bits_to_f32(f32_to_bf16_bits(x as f32))),
            _ => x,
        }
    }
}

/// `x` without its fraction, if that fits 64 bits.
pub fn whole(x: f64) -> Option<i64> {
    (-9223372036854775808.0..9223372036854775808.0).contains(&x).then_some(x as i64)
}

fn word(v: &Value, what: &str) -> Result<i64, String> {
    match v {
        Value::Int(n) => Ok(*n),
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Nil => Ok(0),
        Value::Float(x) => whole(*x).ok_or_else(|| refused(v, what, " that does not fit 64 bits")),
        Value::CBuf(b) => Ok(b.borrow().as_ptr() as i64),
        _ => Err(refused(v, what, "")),
    }
}

fn refused(v: &Value, what: &str, more: &str) -> String {
    format!("{what}, got {}{more}", kind_name(v))
}

/// Whether `v as ty` is an address.
pub fn is_address(ty: &Type) -> bool {
    Cast::to(ty, DataModel::host_default()) == Cast::Address
}

/// `v as ty` in the interpreter and for constants.
pub fn cast(v: &Value, ty: &Type) -> Result<Value, String> {
    let to = Cast::to(ty, DataModel::host_default());
    to.apply(v, &refusal(ty).unwrap_or_default())
}
