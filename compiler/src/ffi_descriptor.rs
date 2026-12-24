//! Shared validation for interpreter and VM C calls.
//!
//! This descriptor is deliberately platform-neutral. The platform trampoline
//! only receives the normalized scalar and pointer words produced here.
use crate::ast::{ExternFn, Type};
use crate::cabi::{canonical_scalar, extern_str_return, CLayout, DataModel};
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
    Integer {
        bits: u8,
        signed: bool,
    },
    Float {
        bits: u8,
    },
    Pointer,
    /// NUL-terminated UTF-8. `str?` also accepts and returns NULL as `nil`.
    CString {
        nullable: bool,
    },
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
                let int = |bits, signed| Self::Integer { bits, signed };
                let ty = match canonical_scalar(name, DataModel::host_default()) {
                    "nil" | "void" => Self::Void,
                    "bool" => Self::Bool,
                    "i8" => int(8, true),
                    "u8" => int(8, false),
                    "i16" => int(16, true),
                    "u16" => int(16, false),
                    "i32" => int(32, true),
                    "u32" => int(32, false),
                    "i64" => int(64, true),
                    "u64" => int(64, false),
                    "isize" => int(usize::BITS as u8, true),
                    "usize" => int(usize::BITS as u8, false),
                    "f32" => Self::Float { bits: 32 },
                    "f64" => Self::Float { bits: 64 },
                    "ptr" => Self::Pointer,
                    "str" => Self::CString { nullable: false },
                    _ => Self::Struct(name.clone()),
                };
                Ok(ty)
            }
            Type::Optional(_) if extern_str_return(ty) == Some(true) => {
                Ok(Self::CString { nullable: true })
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

/// A C function in a message: `library!function`, or its name alone if the
/// program does not name a library.
pub fn c_name(library: &str, function: &str) -> String {
    if library.is_empty() {
        function.to_string()
    } else {
        format!("{library}!{function}")
    }
}

/// What a message says about an argument that has the wrong type, up to the
/// type. A compiled program adds that, as `argument_error` does here.
pub fn argument_text(library: &str, function: &ExternFn, index: usize) -> String {
    let name = c_name(library, &function.name);
    match function.params.get(index) {
        Some(p) => expected(
            &name,
            index,
            &p.name,
            FfiType::from_type(&p.ty)
                .as_ref()
                .map_or("a C value", kind_name),
        ),
        None => expected(&name, index, "...", VARIADIC),
    }
}

const VARIADIC: &str = "a scalar, pointer, or string";

fn expected(function: &str, index: usize, param: &str, kind: &str) -> String {
    format!(
        "FFI: {function} argument {} ('{param}') expected {kind}",
        index + 1
    )
}

#[derive(Clone, Debug)]
pub struct ExternDescriptor {
    pub name: String,
    pub convention: FfiConvention,
    pub function: ExternFn,
    pub params: Vec<FfiType>,
    pub ret: FfiType,
}

impl ExternDescriptor {
    pub fn new(library: &str, abi: &str, function: &ExternFn) -> Result<Self, String> {
        let name = c_name(library, &function.name);
        let convention = match abi.to_ascii_lowercase().as_str() {
            "c" => FfiConvention::C,
            "system" => FfiConvention::System,
            other => {
                return Err(format!(
                    "FFI: unsupported calling convention '{other}' for {}",
                    name
                ));
            }
        };
        let params = function
            .params
            .iter()
            .map(|param| {
                FfiType::from_type(&param.ty)
                    .map_err(|e| format!("FFI: {} parameter '{}': {e}", name, param.name))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if params
            .iter()
            .any(|param| matches!(param, FfiType::Struct(_)))
        {
            return Err(format!(
                "FFI: by-value struct parameters are unsupported in {}; pass a pointer instead",
                name
            ));
        }
        if params.iter().any(|param| matches!(param, FfiType::Void)) {
            return Err(format!("FFI: void parameter in {}", name));
        }
        let ret = FfiType::from_type(&function.ret)
            .map_err(|e| format!("FFI: {} return type: {e}", name))?;
        if matches!(ret, FfiType::Struct(_)) {
            return Err(format!(
                "FFI: by-value struct returns are unsupported in {}; use an output pointer",
                name
            ));
        }
        Ok(Self {
            name,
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
                "FFI: {} expected {relation} {expected} arguments, got {}",
                self.name,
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
                    "FFI: {} uses undeclared repr(C) return type '{name}'",
                    self.name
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
                    return Err(self.argument_error(index, &param.name, kind_name(kind), value));
                };
                integer_fits(n, *bits, *signed)
            }
            FfiType::Float { .. } => {
                matches!(value, Value::Float(_) | Value::Int(_) | Value::Bool(_))
            }
            FfiType::Pointer => matches!(value, Value::Int(_) | Value::CBuf(_) | Value::Nil),
            FfiType::CString { nullable } => match value {
                Value::Str(s) => !s.as_bytes().contains(&0),
                Value::Nil => *nullable,
                _ => false,
            },
            FfiType::Struct(name) => {
                let Some(desc) = cabi.get(name) else {
                    return Err(format!(
                        "FFI: {} parameter '{}' uses undeclared repr(C) type '{name}'",
                        self.name, param.name
                    ));
                };
                if desc.pack_fields().is_none() {
                    return Err(format!(
                        "FFI: {} cannot pass nested, array, or bitfield struct '{name}' by value",
                        self.name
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
        if matches!(kind, FfiType::CString { .. })
            && matches!(value, Value::Str(s) if s.as_bytes().contains(&0))
        {
            return Err(format!(
                "FFI: {} parameter '{}' contains an interior NUL",
                self.name, param.name
            ));
        }
        if let FfiType::Integer { bits, signed } = kind {
            if let Some(n) = integer_value(value) {
                return Err(format!(
                    "FFI: {} parameter '{}' value {n} is outside {}{} range",
                    self.name,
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
            Value::Str(s) if s.as_bytes().contains(&0) => Err(format!(
                "FFI: {} argument {} ('...') contains an interior NUL",
                self.name,
                index + 1
            )),
            Value::Int(_)
            | Value::Bool(_)
            | Value::Float(_)
            | Value::Str(_)
            | Value::CBuf(_)
            | Value::Nil => Ok(()),
            _ => Err(self.argument_error(index, "...", VARIADIC, value)),
        }
    }

    fn argument_error(&self, index: usize, param: &str, kind: &str, value: &Value) -> String {
        format!(
            "{}, got {}",
            expected(&self.name, index, param, kind),
            crate::interp::kind_name(value)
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
        FfiType::Integer { .. } => "an integer",
        FfiType::Float { .. } => "a number",
        FfiType::Pointer => "a pointer, cbuf, or nil",
        FfiType::CString { nullable: false } => "a NUL-free string",
        FfiType::CString { nullable: true } => "a NUL-free string or nil",
        FfiType::Struct(_) => "a matching repr(C) value, cbuf, or pointer",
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
            is_rest: false,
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
    fn variadic_calls_check_the_arguments_after_the_fixed_ones() {
        let mut variadic = function("f", vec![param("n", "i32")], Type::Nil);
        variadic.is_variadic = true;
        let variadic = ExternDescriptor::new("fixture", "C", &variadic).unwrap();
        let cabi = CLayout::default();
        let check = |args: &[Value]| variadic.validate_call(&cabi, args);
        assert!(check(&[Value::Int(1), Value::Float(2.5), Value::Nil]).is_ok());
        assert!(check(&[]).unwrap_err().contains("at least 1"));
        assert!(
            check(&[Value::Int(1), Value::Str(std::rc::Rc::new("a\0b".into()))])
                .unwrap_err()
                .contains("argument 2 ('...') contains an interior NUL")
        );
    }

    #[test]
    fn unsupported_declarations_fail_before_library_resolution() {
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
