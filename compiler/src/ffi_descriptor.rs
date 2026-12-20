//! Shared validation for interpreter and VM C calls.
//!
//! This descriptor is deliberately platform-neutral. The platform trampoline
//! only receives the normalized scalar and pointer words produced here.
use crate::ast::{ExternFn, Type};
use crate::cabi::CLayout;
use crate::interp::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FfiConvention {
    C,
    System,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FfiType {
    Void,
    Bool,
    Integer { bits: u8, signed: bool },
    Float { bits: u8 },
    Pointer,
    CString,
    Struct(String),
}

impl FfiType {
    fn from_type(ty: &Type) -> Result<Self, String> {
        match ty {
            Type::Nil => Ok(Self::Void),
            Type::Ptr(_) | Type::FnPtr { .. } => Ok(Self::Pointer),
            Type::Named(name) => {
                if matches!(name.as_str(), "f16" | "bf16") {
                    return Err(format!(
                        "unsupported FFI float type '{name}'; use f32 or f64"
                    ));
                }
                let ty = match name.as_str() {
                    "nil" | "void" => Self::Void,
                    "bool" => Self::Bool,
                    "int" => Self::Integer {
                        bits: 64,
                        signed: true,
                    },
                    "i8" | "c_schar" => Self::Integer {
                        bits: 8,
                        signed: true,
                    },
                    "u8" | "c_uchar" => Self::Integer {
                        bits: 8,
                        signed: false,
                    },
                    "i16" | "c_short" => Self::Integer {
                        bits: 16,
                        signed: true,
                    },
                    "u16" | "c_ushort" => Self::Integer {
                        bits: 16,
                        signed: false,
                    },
                    "i32" | "c_int" => Self::Integer {
                        bits: 32,
                        signed: true,
                    },
                    "u32" | "c_uint" => Self::Integer {
                        bits: 32,
                        signed: false,
                    },
                    "i64" => Self::Integer {
                        bits: 64,
                        signed: true,
                    },
                    "u64" => Self::Integer {
                        bits: 64,
                        signed: false,
                    },
                    "isize" | "ssize_t" => Self::Integer {
                        bits: usize::BITS as u8,
                        signed: true,
                    },
                    "usize" | "size_t" => Self::Integer {
                        bits: usize::BITS as u8,
                        signed: false,
                    },
                    "c_long" => Self::Integer {
                        bits: if cfg!(windows) { 32 } else { 64 },
                        signed: true,
                    },
                    "c_ulong" => Self::Integer {
                        bits: if cfg!(windows) { 32 } else { 64 },
                        signed: false,
                    },
                    "f32" | "c_float" => Self::Float { bits: 32 },
                    "f64" | "float" | "c_double" => Self::Float { bits: 64 },
                    "ptr" => Self::Pointer,
                    "str" => Self::CString,
                    _ => Self::Struct(name.clone()),
                };
                Ok(ty)
            }
            _ => Err(format!("unsupported FFI type shape: {ty:?}")),
        }
    }

    pub fn float_width(&self) -> Option<u8> {
        match self {
            Self::Float { bits } => Some(*bits),
            _ => None,
        }
    }

    /// Normalize the declared integer width before constructing a Lumen value.
    /// Hosted Lumen already boxes full-width signed integers (`OBJ_INT64`).
    /// Unsigned words above i64::MAX need a pointer or byte buffer instead.
    pub fn normalize_integer_return(&self, word: i64) -> Result<i64, String> {
        match *self {
            Self::Integer { bits: 64, signed: false } if word < 0 => {
                Err("unsigned result is outside Lumen's signed 64-bit range; return ptr for opaque words or use a cbuf output parameter".into())
            }
            Self::Integer { bits: 64, .. } => Ok(word),
            Self::Integer { bits, signed } if bits > 0 && bits < 64 => {
                let shift = 64 - bits;
                Ok(if signed {
                    (word << shift) >> shift
                } else {
                    (word as u64 & ((1u64 << bits) - 1)) as i64
                })
            }
            _ => Err("FFI: integer return normalization requires an integer descriptor".into()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExternDescriptor {
    pub library: String,
    pub symbol: String,
    pub convention: FfiConvention,
    pub function: ExternFn,
    pub params: Vec<FfiType>,
    pub ret: FfiType,
}

impl ExternDescriptor {
    pub fn new(library: &str, abi: &str, function: &ExternFn) -> Result<Self, String> {
        let convention = match abi.to_ascii_lowercase().as_str() {
            "c" => FfiConvention::C,
            "system" => FfiConvention::System,
            other => {
                return Err(format!(
                    "FFI: unsupported calling convention '{other}' for {}!{}",
                    library, function.name
                ));
            }
        };
        let params = function
            .params
            .iter()
            .map(|param| {
                FfiType::from_type(&param.ty).map_err(|e| {
                    format!(
                        "FFI: {}!{} parameter '{}': {e}",
                        library, function.name, param.name
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if function.is_variadic {
            return Err(format!(
                "FFI: variadic extern declaration {}!{} is unsupported; declare a fixed signature",
                library, function.name
            ));
        }
        if params
            .iter()
            .any(|param| matches!(param, FfiType::Struct(_)))
        {
            return Err(format!(
                "FFI: by-value struct parameters are unsupported in {}!{}; pass a pointer instead",
                library, function.name
            ));
        }
        if params.iter().any(|param| matches!(param, FfiType::Void)) {
            return Err(format!(
                "FFI: void parameter in {}!{}",
                library, function.name
            ));
        }
        let ret = FfiType::from_type(&function.ret)
            .map_err(|e| format!("FFI: {}!{} return type: {e}", library, function.name))?;
        if matches!(ret, FfiType::Struct(_)) {
            return Err(format!(
                "FFI: by-value struct returns are unsupported in {}!{}; use an output pointer",
                library, function.name
            ));
        }
        Ok(Self {
            library: library.to_string(),
            symbol: function.name.clone(),
            convention,
            function: function.clone(),
            params,
            ret,
        })
    }

    pub fn validate_call(&self, cabi: &CLayout, args: &[Value]) -> Result<(), String> {
        let expected = self.params.len();
        if (!self.function.is_variadic && args.len() != expected)
            || (self.function.is_variadic && args.len() < expected)
        {
            let relation = if self.function.is_variadic {
                "at least"
            } else {
                ""
            };
            return Err(format!(
                "FFI: {}!{} expected {relation} {expected} arguments, got {}",
                self.library,
                self.symbol,
                args.len()
            ));
        }
        for (index, (kind, value)) in self.params.iter().zip(args).enumerate() {
            self.validate_value(cabi, kind, value, index)?;
        }
        for (index, value) in args.iter().enumerate().skip(expected) {
            self.validate_variadic_value(value, index)?;
        }
        if let FfiType::Struct(name) = &self.ret {
            if cabi.get(name).is_none() {
                return Err(format!(
                    "FFI: {}!{} uses undeclared repr(C) return type '{name}'",
                    self.library, self.symbol
                ));
            }
        }
        Ok(())
    }

    fn validate_value(
        &self,
        cabi: &CLayout,
        kind: &FfiType,
        value: &Value,
        index: usize,
    ) -> Result<(), String> {
        let param = &self.function.params[index];
        let ok = match kind {
            FfiType::Void => false,
            FfiType::Bool => matches!(value, Value::Bool(_)) || matches!(value, Value::Int(0 | 1)),
            FfiType::Integer { bits, signed } => {
                let Some(n) = integer_value(value) else {
                    return Err(self.argument_error(index, &param.name, "an integer", value));
                };
                integer_fits(n, *bits, *signed)
            }
            FfiType::Float { .. } => {
                matches!(value, Value::Float(_) | Value::Int(_) | Value::Bool(_))
            }
            FfiType::Pointer => matches!(value, Value::Int(_) | Value::CBuf(_) | Value::Nil),
            FfiType::CString => match value {
                Value::Str(s) => !s.contains('\0'),
                _ => false,
            },
            FfiType::Struct(name) => {
                let Some(desc) = cabi.get(name) else {
                    return Err(format!(
                        "FFI: {}!{} parameter '{}' uses undeclared repr(C) type '{name}'",
                        self.library, self.symbol, param.name
                    ));
                };
                if desc.pack_fields().is_none() {
                    return Err(format!(
                        "FFI: {}!{} cannot pass nested, array, or bitfield struct '{name}' by value",
                        self.library, self.symbol
                    ));
                }
                match value {
                    Value::Struct { name: actual, .. } => **actual == *name,
                    Value::CBuf(_) | Value::Int(_) => true,
                    _ => false,
                }
            }
        };
        if ok {
            return Ok(());
        }
        if matches!(kind, FfiType::CString) && matches!(value, Value::Str(s) if s.contains('\0')) {
            return Err(format!(
                "FFI: {}!{} parameter '{}' contains an interior NUL",
                self.library, self.symbol, param.name
            ));
        }
        if let FfiType::Integer { bits, signed } = kind {
            if let Some(n) = integer_value(value) {
                return Err(format!(
                    "FFI: {}!{} parameter '{}' value {n} is outside {}{} range",
                    self.library,
                    self.symbol,
                    param.name,
                    if *signed { "i" } else { "u" },
                    bits
                ));
            }
        }
        Err(self.argument_error(index, &param.name, kind_name(kind), value))
    }

    fn validate_variadic_value(&self, value: &Value, index: usize) -> Result<(), String> {
        match value {
            Value::Str(s) if s.contains('\0') => Err(format!(
                "FFI: {}!{} variadic argument {index} contains an interior NUL",
                self.library, self.symbol
            )),
            Value::Int(_)
            | Value::Bool(_)
            | Value::Float(_)
            | Value::Str(_)
            | Value::CBuf(_)
            | Value::Nil => Ok(()),
            _ => Err(self.argument_error(index, "...", "a scalar, pointer, or string", value)),
        }
    }

    fn argument_error(&self, index: usize, name: &str, expected: &str, value: &Value) -> String {
        format!(
            "FFI: {}!{} argument {} ('{}') expected {expected}, got {}",
            self.library,
            self.symbol,
            index + 1,
            name,
            value_kind(value)
        )
    }
}

fn integer_value(value: &Value) -> Option<i64> {
    match value {
        Value::Int(n) => Some(*n),
        Value::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }
}

fn integer_fits(n: i64, bits: u8, signed: bool) -> bool {
    // Hosted Lumen carries a signed i64, with OBJ_INT64 promotion in native
    // code. Negative integers cannot stand in for unsigned numeric arguments;
    // callers use ptr or a cbuf for arbitrary 64-bit words.
    if bits >= 64 {
        return signed || n >= 0;
    }
    if signed {
        let bound = 1i128 << (bits - 1);
        (n as i128) >= -bound && (n as i128) < bound
    } else {
        n >= 0 && (n as u64) < (1u64 << bits)
    }
}

fn kind_name(kind: &FfiType) -> &'static str {
    match kind {
        FfiType::Void => "void",
        FfiType::Bool => "a bool",
        FfiType::Integer { .. } => "an in-range integer",
        FfiType::Float { .. } => "a number",
        FfiType::Pointer => "a pointer, cbuf, or nil",
        FfiType::CString => "a NUL-free string",
        FfiType::Struct(_) => "a matching repr(C) value, cbuf, or pointer",
    }
}

fn value_kind(value: &Value) -> &'static str {
    match value {
        Value::Int(_) => "int",
        Value::Float(_) => "float",
        Value::Str(_) => "str",
        Value::Bool(_) => "bool",
        Value::Nil => "nil",
        Value::List(_) => "list",
        Value::Map(_) => "map",
        Value::Func(..) => "function",
        Value::Struct { .. } => "struct",
        Value::CBuf(_) => "cbuf",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{Param, Type};

    fn function(name: &str, params: Vec<Param>, ret: Type) -> ExternFn {
        ExternFn {
            name: name.into(),
            params,
            ret,
            is_variadic: false,
        }
    }

    fn param(name: &str, ty: &str) -> Param {
        Param {
            name: name.into(),
            ty: Type::Named(ty.into()),
            default: None,
            is_restrict: false,
        }
    }

    #[test]
    fn c_aliases_follow_lp64_and_llp64() {
        let fun = function(
            "f",
            vec![param("n", "c_long")],
            Type::Named("size_t".into()),
        );
        let desc = ExternDescriptor::new("fixture", "C", &fun).unwrap();
        assert_eq!(
            desc.params[0],
            FfiType::Integer {
                bits: if cfg!(windows) { 32 } else { 64 },
                signed: true
            }
        );
        assert_eq!(
            desc.ret,
            FfiType::Integer {
                bits: usize::BITS as u8,
                signed: false
            }
        );
    }

    #[test]
    fn integer_widths_are_checked_before_native_entry() {
        let fun = function("f", vec![param("n", "i8")], Type::Nil);
        let desc = ExternDescriptor::new("fixture", "C", &fun).unwrap();
        assert!(integer_fits(127, 8, true));
        assert!(!integer_fits(128, 8, true));
        assert!(integer_fits(255, 8, false));
        assert!(!integer_fits(-1, 8, false));
        assert!(matches!(
            desc.params[0],
            FfiType::Integer {
                bits: 8,
                signed: true
            }
        ));
    }

    #[test]
    fn only_c_and_system_conventions_are_accepted() {
        let fun = function("f", Vec::new(), Type::Nil);
        assert!(ExternDescriptor::new("fixture", "C", &fun).is_ok());
        assert!(ExternDescriptor::new("fixture", "system", &fun).is_ok());
        assert!(ExternDescriptor::new("fixture", "fastcall", &fun).is_err());
    }

    #[test]
    fn unsupported_declarations_fail_before_library_resolution() {
        let mut variadic = function("f", vec![param("n", "i32")], Type::Nil);
        variadic.is_variadic = true;
        assert!(ExternDescriptor::new("missing-library", "C", &variadic)
            .unwrap_err()
            .contains("variadic extern declaration"));
        let aggregate = function("f", vec![param("value", "Pair")], Type::Nil);
        assert!(ExternDescriptor::new("missing-library", "C", &aggregate)
            .unwrap_err()
            .contains("by-value struct parameters"));
    }

    #[test]
    fn integer_returns_normalize_width_and_preserve_signed_i64() {
        let signed_byte = FfiType::Integer {
            bits: 8,
            signed: true,
        };
        let unsigned_byte = FfiType::Integer {
            bits: 8,
            signed: false,
        };
        assert_eq!(
            signed_byte.normalize_integer_return(0x1234_5680).unwrap(),
            -128
        );
        assert_eq!(
            unsigned_byte.normalize_integer_return(0x1234_56ff).unwrap(),
            255
        );
        let signed = FfiType::Integer {
            bits: 64,
            signed: true,
        };
        assert_eq!(signed.normalize_integer_return(i64::MIN).unwrap(), i64::MIN);
        assert_eq!(
            signed.normalize_integer_return(1i64 << 48).unwrap(),
            1i64 << 48
        );
        let unsigned = FfiType::Integer {
            bits: 64,
            signed: false,
        };
        assert!(unsigned
            .normalize_integer_return(-1)
            .unwrap_err()
            .contains("outside Lumen's signed 64-bit range"));
        assert!(!integer_fits(-1, 64, false));
        assert!(integer_fits(i64::MAX, 64, false));
    }
}
