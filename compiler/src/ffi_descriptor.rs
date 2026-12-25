//! The rule for the arguments of a C function, for every engine: a number that
//! loses bits is refused, one that only changes its sign at the same width is
//! not, and an address, a buffer or `nil` can go wherever C has a word. The
//! interpreter and the VM check with `ExternDescriptor`, native code with the
//! runtime function that `argument_converter` names, and the compiler with
//! `accepts_type`.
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

    /// The word of an argument that `validate_call` accepts, as C extends one
    /// of this type: 200 is -56 for an `i8`, and -1 is 255 for a `u8`.
    pub fn argument_word(&self, word: i64) -> i64 {
        match *self {
            Self::Integer { bits, signed } if bits < 64 => {
                let shift = 64 - bits;
                if signed {
                    (word << shift) >> shift
                } else {
                    ((word as u64) << shift >> shift) as i64
                }
            }
            _ => word,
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

/// The runtime function that checks and converts a word argument in native
/// code: `lumen_ffi_<this>_of` in `runtime/lumen_rt/calls.c`.
pub fn argument_converter(ty: &Type) -> &'static str {
    match FfiType::from_type(ty) {
        Ok(FfiType::Bool) => "argbool",
        Ok(FfiType::Integer { bits: 8, .. }) => "argi8",
        Ok(FfiType::Integer { bits: 16, .. }) => "argi16",
        Ok(FfiType::Integer { bits: 32, .. }) => "argi32",
        Ok(FfiType::Pointer | FfiType::CString { .. }) => "argptr",
        _ => "argi64",
    }
}

/// Whether a value of type `actual` can be an argument for a parameter of type
/// `param`. The width of a number is known only at run time.
pub fn accepts_type(param: &Type, actual: &Type) -> bool {
    let is_int = matches!(FfiType::from_type(actual), Ok(FfiType::Integer { .. }));
    let is = |names: &[&str]| matches!(actual, Type::Named(n) if names.contains(&n.as_str()));
    let is_address = is_int
        || is(&["ptr", "cbuf"])
        || matches!(actual, Type::Nil | Type::Ptr(_) | Type::FnPtr { .. });
    match FfiType::from_type(param) {
        _ if matches!(actual, Type::Unknown | Type::Dynamic) => true,
        Ok(FfiType::Integer { bits: 64, .. }) => is_address || is(&["bool"]),
        Ok(FfiType::Integer { .. } | FfiType::Bool) => is_int || is(&["bool"]),
        Ok(FfiType::Pointer | FfiType::CString { .. }) => is_address || is(&["str"]),
        _ => false,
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
        let got = match (kind, value) {
            (FfiType::Bool, Value::Bool(_) | Value::Int(0 | 1)) => return Ok(()),
            (FfiType::Bool, Value::Int(n)) => format!("{n}; compare it, as in x != 0"),
            (FfiType::Bool, Value::Float(_)) => "f64; compare it, as in x != 0".into(),
            (FfiType::Integer { .. }, Value::Bool(_)) => return Ok(()),
            (FfiType::Integer { bits, .. }, Value::Int(n)) => {
                if integer_fits(*n, *bits) {
                    return Ok(());
                }
                let mask = (1u64 << bits) - 1;
                format!("{n}; for its low {bits} bits, write n & {mask:#x}")
            }
            (FfiType::Integer { bits: 64, .. }, Value::CBuf(_) | Value::Nil) => return Ok(()),
            (FfiType::Integer { .. }, Value::Float(_) | Value::Str(_)) => {
                format!(
                    "{}; convert it with int(x)",
                    crate::interp::kind_name(value)
                )
            }
            (FfiType::Float { .. }, Value::Float(_) | Value::Int(_) | Value::Bool(_)) => {
                return Ok(())
            }
            (
                FfiType::Pointer | FfiType::CString { .. },
                Value::Int(_) | Value::CBuf(_) | Value::Nil | Value::Str(_),
            ) => return Ok(()),
            (FfiType::Struct(name), _) => {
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
                    Value::Struct { name: actual, .. } if **actual == *name => return Ok(()),
                    Value::CBuf(_) | Value::Int(_) => return Ok(()),
                    _ => crate::interp::kind_name(value).to_string(),
                }
            }
            _ => crate::interp::kind_name(value).to_string(),
        };
        Err(format!(
            "{}, got {got}",
            expected(&self.name, index, &param.name, kind_name(kind))
        ))
    }

    fn validate_variadic_value(&self, value: &Value, index: usize) -> Result<(), String> {
        match value {
            Value::Int(_)
            | Value::Bool(_)
            | Value::Float(_)
            | Value::Str(_)
            | Value::CBuf(_)
            | Value::Nil => Ok(()),
            _ => Err(format!(
                "{}, got {}",
                expected(&self.name, index, "...", VARIADIC),
                crate::interp::kind_name(value)
            )),
        }
    }
}

/// Whether `n` keeps its bits in an integer of this width, signed or not.
fn integer_fits(n: i64, bits: u8) -> bool {
    bits >= 64 || (n >= -(1i64 << (bits - 1)) && n < (1i64 << bits))
}

fn kind_name(kind: &FfiType) -> &'static str {
    match kind {
        FfiType::Void => "void",
        FfiType::Bool => "a bool",
        FfiType::Integer { bits: 8, .. } => "an integer from -128 to 255",
        FfiType::Integer { bits: 16, .. } => "an integer from -32768 to 65535",
        FfiType::Integer { bits: 32, .. } => "an integer from -2147483648 to 4294967295",
        FfiType::Integer { .. } => "an integer, address, cbuf, or nil",
        FfiType::Float { .. } => "a number",
        FfiType::Pointer => "a pointer, cbuf, str, or nil",
        FfiType::CString { .. } => "a str, cbuf, address, or nil",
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
            local: name.into(),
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
        assert!(integer_fits(255, 8) && integer_fits(-128, 8));
        assert!(!integer_fits(256, 8) && !integer_fits(-129, 8));
        assert!(integer_fits(u32::MAX as i64, 32) && !integer_fits(1 << 32, 32));
        assert!(integer_fits(i64::MIN, 64));
        let cabi = CLayout::default();
        assert!(desc.validate_call(&cabi, &[Value::Int(255)]).is_ok());
        assert_eq!(
            desc.validate_call(&cabi, &[Value::Int(300)]).unwrap_err(),
            "FFI: fixture!f argument 1 ('n') expected an integer from -128 to 255, got 300; \
             for its low 8 bits, write n & 0xff"
        );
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
        assert!(check(&[Value::Int(1), Value::Str(std::rc::Rc::new("a\0b".into()))]).is_ok());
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
        assert!(integer_fits(-1, 64) && integer_fits(i64::MAX, 64));
        assert_eq!(signed_byte.argument_word(200), -56);
        assert_eq!(unsigned_byte.argument_word(-1), 255);
        assert_eq!(unsigned.argument_word(-1), -1);
    }
}
