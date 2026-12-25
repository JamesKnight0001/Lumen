//! The types of results in `@nogc` functions. `machine_numbers` follows the same
//! rules for the interpreters.

use super::*;

impl NativeTy {
    /// `n` cut to the width of this type.
    pub(crate) fn cut(&self, n: i64) -> i64 {
        match self {
            NativeTy::I8 => n as i8 as i64,
            NativeTy::I16 => n as i16 as i64,
            NativeTy::I32 => n as i32 as i64,
            NativeTy::U8 => n as u8 as i64,
            NativeTy::U16 => n as u16 as i64,
            NativeTy::U32 => n as u32 as i64,
            _ => n,
        }
    }

    /// The type that an operator computes with for operands `a` and `b`.
    pub(crate) fn promote(a: &NativeTy, b: &NativeTy) -> NativeTy {
        if a == b {
            return a.clone();
        }
        match (a, b) {
            (NativeTy::F64, _) | (_, NativeTy::F64) => NativeTy::F64,
            (NativeTy::F32, _) | (_, NativeTy::F32) => NativeTy::F32,
            (NativeTy::F16, NativeTy::Bf16) | (NativeTy::Bf16, NativeTy::F16) => NativeTy::F32,
            (NativeTy::F16, _) | (_, NativeTy::F16) => NativeTy::F16,
            (NativeTy::Bf16, _) | (_, NativeTy::Bf16) => NativeTy::Bf16,
            (NativeTy::Ptr(_), _) => a.clone(),
            (_, NativeTy::Ptr(_)) => b.clone(),
            (NativeTy::U128, _) | (_, NativeTy::U128) => NativeTy::U128,
            (NativeTy::I128, _) | (_, NativeTy::I128) => NativeTy::I128,
            (NativeTy::U64, _) | (_, NativeTy::U64) => NativeTy::U64,
            (NativeTy::I64, _) | (_, NativeTy::I64) => NativeTy::I64,
            (NativeTy::U32, _) | (_, NativeTy::U32) => NativeTy::U32,
            (NativeTy::I32, _) | (_, NativeTy::I32) => NativeTy::I32,
            (NativeTy::U16, _) | (_, NativeTy::U16) => NativeTy::U16,
            (NativeTy::I16, _) | (_, NativeTy::I16) => NativeTy::I16,
            _ => NativeTy::I64,
        }
    }

    /// The type of `then if condition else els`, wanted as `hint`. Two numbers
    /// have the type that an operator on them computes with.
    pub(crate) fn either(then: NativeTy, els: &NativeTy, hint: Option<&NativeTy>) -> NativeTy {
        let is_number = |t: &NativeTy| t.is_int() || t.is_float();
        match hint {
            _ if is_number(&then) && is_number(els) => Self::promote(&then, els),
            Some(t) if !matches!(t, NativeTy::Void) => t.clone(),
            _ => then,
        }
    }

    /// The type of `min` and `max` of values with these types.
    pub(crate) fn pick(types: &[NativeTy]) -> NativeTy {
        if types.iter().all(|t| matches!(t, NativeTy::F32)) {
            NativeTy::F32
        } else if types.iter().all(NativeTy::is_int) {
            types.iter().cloned().reduce(|a, b| Self::promote(&a, &b)).unwrap_or(NativeTy::I64)
        } else {
            NativeTy::F64
        }
    }
}

/// What the function `name` of the module `m` gives, if low-level code knows it.
pub(crate) fn module_result(m: &str, name: &str) -> Option<NativeTy> {
    if m == "mem" {
        return Some(match name {
            "alloc" | "realloc" | "alloc_aligned" | "virtual_alloc" | "null" | "read_ptr" | "ptr_add" => NativeTy::Ptr(None),
            "protect" => NativeTy::Bool,
            "read_f32" => NativeTy::F32,
            "read_f64" => NativeTy::F64,
            "read_i8" => NativeTy::I8,
            "read_u8" | "vread_u8" => NativeTy::U8,
            "read_i16" => NativeTy::I16,
            "read_u16" | "vread_u16" => NativeTy::U16,
            "read_i32" | "vread_i32" => NativeTy::I32,
            "read_u32" | "vread_u32" => NativeTy::U32,
            "read_u64" | "vread_u64" => NativeTy::U64,
            "mmap_ro" | "mmap_rw" => NativeTy::Ptr(None),
            "munmap" | "free" | "free_aligned" | "virtual_free" | "copy" | "set"
            | "zero" | "fence" => NativeTy::Void,
            _ if name.starts_with("write_") || name.starts_with("vwrite_") => NativeTy::Void,
            _ => NativeTy::I64,
        });
    }
    if m == "arena" {
        return Some(match name {
            "new" | "alloc" => NativeTy::Ptr(None),
            "reset" | "free" => NativeTy::Void,
            _ => NativeTy::I64,
        });
    }
    if m == "bits" {
        return Some(match name {
            "u64_to_f64" | "f64_from_parts" => NativeTy::F64,
            "u32_to_f32" | "f16_to_f32" | "bf16_to_f32" => NativeTy::F32,
            "f64_to_u64" => NativeTy::U64,
            "f32_to_u32" | "f64_hi32" | "f64_lo32" | "popcount" | "clz32"
            | "ctz32" | "rotl32" | "rotr32" | "bswap32" => NativeTy::U32,
            "f32_to_f16" | "f32_to_bf16" => NativeTy::U16,
            "get" => NativeTy::Bool,
            _ => NativeTy::I64,
        });
    }
    if m == "atomic" {
        if name.starts_with("cas_") {
            return Some(NativeTy::Bool);
        }
        if name.starts_with("store_") || name.starts_with("fence") {
            return Some(NativeTy::Void);
        }
        return Some(LlvmGen::ng_atomic_width_from_name(name));
    }
    if m == "thread" {
        return Some(match name {
            "yield" | "sleep_ms" => NativeTy::Void,
            _ => NativeTy::I64,
        });
    }
    if m == "parallel" {
        return Some(match name {
            "for_range" => NativeTy::Void,
            _ => NativeTy::I64,
        });
    }
    if m == "sync" {
        return Some(match name {
            "mutex_new" | "spinlock_new" | "barrier_new" => NativeTy::Ptr(None),
            "channel_send" => NativeTy::Bool,
            "mutex_lock" | "mutex_unlock" | "mutex_free" | "spinlock_lock"
            | "spinlock_unlock" | "spinlock_free" | "barrier_wait"
            | "barrier_free" | "channel_close" | "channel_free" => NativeTy::Void,
            _ => NativeTy::I64,
        });
    }
    if m == "simd" {
        if let Some(vt) = LlvmGen::ng_simd_vec_ret(name) {
            return Some(vt);
        }
        return Some(match name {
            "dot_f32" | "dot_f64" | "sum_f32" => NativeTy::F64,
            _ => NativeTy::Void,
        });
    }
    if m == "gpu" {
        return Some(match name {
            "available" | "init" | "set_device" | "copy_h2d" | "copy_d2h"
            | "copy_h2d_async" | "copy_d2h_async" | "copy_d2d_async" | "memset"
            | "launch" | "sync" | "stream_sync" | "event_record" | "event_sync"
            | "graph_begin" | "graph_launch" => NativeTy::Bool,
            "device_count" | "alloc" | "alloc_managed" | "buf_ptr"
            | "stream_create" | "load_ptx" | "event_create" | "graph_end" => {
                NativeTy::I64
            }
            "event_elapsed_ms" => NativeTy::F64,
            "device_name" | "alloc_pinned" | "last_error" => NativeTy::Ptr(None),
            _ => NativeTy::Void,
        });
    }
    None
}

/// What `math.name` of `args` gives. `infer` has the type of an argument.
pub(crate) fn math_result(name: &str, args: &[Expr], infer: impl Fn(&Expr) -> Option<NativeTy>) -> Option<NativeTy> {
    let types = args.iter().map(&infer).collect::<Option<Vec<_>>>()?;
    let is_f32 = |i: usize| types[i] == NativeTy::F32 || (i > 0 && matches!(args[i], Expr::Float(_)));
    Some(match (name, types.as_slice()) {
        ("isfinite" | "isnan" | "isinf", _) => NativeTy::Bool,
        ("abs", [ty]) if ty.is_int() && !ty.is_unsigned() => ty.clone(),
        ("min" | "max", _) => NativeTy::pick(&types),
        (_, []) => NativeTy::F64,
        // The function of `f32`, which a written number takes part in.
        _ if (0..types.len()).all(is_f32) => NativeTy::F32,
        _ => NativeTy::F64,
    })
}
