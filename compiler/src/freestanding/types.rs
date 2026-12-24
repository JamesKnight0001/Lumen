//! Types a freestanding program can use.

use super::*;

pub(super) fn fs_scalar_llty(ty: &Type) -> Result<(&'static str, usize), String> {
    match ty {
        Type::Named(n) => match n.as_str() {
            "i8" | "u8" => Ok(("i8", 1)),
            "bool" => Ok(("i8", 1)),
            "i16" | "u16" => Ok(("i16", 2)),
            "i32" | "u32" => Ok(("i32", 4)),
            "f32" => Ok(("float", 4)),
            "f64" | "float" => Ok(("double", 8)),
            "i64" | "u64" | "int" | "usize" | "isize" => Ok(("i64", 8)),
            "ptr" => Ok(("ptr", 8)),
            _ => Err(format!("freestanding static: unsupported scalar type '{n}'")),
        },
        Type::Ptr(_) | Type::FnPtr { .. } => Ok(("ptr", 8)),
        other => Err(format!("freestanding static: unsupported type {other:?}")),
    }
}

pub(super) fn require_fs_type(ty: &Type, cabi: &CLayout, what: &str) -> Result<(), String> {
    if is_allowed_fs_type(ty, cabi) {
        Ok(())
    } else {
        Err(format!(
            "freestanding subset: {what} must be `i64` or a pointer/fixed-width integer (found {ty:?})"
        ))
    }
}

pub(super) fn is_allowed_fs_type(ty: &Type, cabi: &CLayout) -> bool {
    match ty {
        Type::Unknown | Type::Nil => true,
        Type::Named(n) => {
            matches!(
                n.as_str(),
                "i64"
                    | "u64"
                    | "i32"
                    | "u32"
                    | "i16"
                    | "u16"
                    | "i8"
                    | "u8"
                    | "int"
                    | "bool"
                    | "ptr"
                    | "f32"
                    | "f64"
                    | "float"
                    | "usize"
                    | "isize"
                    | "void"
            ) || cabi.get(n).is_some()
        }
        Type::Ptr(inner) => cabi.resolve_type(inner).is_ok() || is_allowed_ptr_target(inner),
        Type::Array(elem, ArrayLen::Lit(_)) => cabi.resolve_type(elem).is_ok() || is_allowed_fs_type(elem, cabi),
        Type::Slice(elem) => is_allowed_fs_type(elem, cabi),
        Type::FnPtr { .. } => true,
        Type::Array(_, _)
        | Type::Dynamic
        | Type::Generic(_, _)
        | Type::Optional(_)
        | Type::Tuple(_) => false,
    }
}

pub(super) fn is_allowed_ptr_target(ty: &Type) -> bool {
    match ty {
        Type::Named(n) => matches!(
            n.as_str(),
            "i64"
                | "u64"
                | "i32"
                | "u32"
                | "i16"
                | "u16"
                | "i8"
                | "u8"
                | "int"
                | "bool"
                | "ptr"
                | "f32"
                | "f64"
                | "float"
                | "usize"
                | "isize"
        ),
        Type::Ptr(inner) => is_allowed_ptr_target(inner),
        _ => false,
    }
}

pub(super) fn c_abi_llty(ty: &Type) -> &'static str {
    match ty {
        Type::Nil => "void",
        Type::Named(n) if n == "void" => "void",
        Type::Named(n) if matches!(n.as_str(), "i8" | "u8" | "bool") => "i8",
        Type::Named(n) if matches!(n.as_str(), "i16" | "u16") => "i16",
        Type::Named(n) if matches!(n.as_str(), "i32" | "u32") => "i32",
        Type::Named(n) if n == "f32" => "float",
        Type::Named(n) if matches!(n.as_str(), "f64" | "float") => "double",
        Type::Ptr(_) | Type::FnPtr { .. } => "ptr",
        Type::Named(n) if n == "ptr" => "ptr",
        _ => "i64",
    }
}

pub(super) fn infer_fs_array_type(e: &Expr, ctx: &Ctx) -> Option<(Type, usize)> {
    match e {
        Expr::Ident(n) => match ctx.var_types.get(n) {
            Some(Type::Array(el, ArrayLen::Lit(k))) => Some((*el.clone(), *k)),
            _ => None,
        },
        Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_) => {
            cabi::resolve_access(e, ctx.cabi, &ctx.var_types)
                .ok()
                .flatten()
                .and_then(|acc| match acc.ty {
                    CType::Array(el, k) => Some((ctype_to_ast(&el), k)),
                    _ => None,
                })
        }
        _ => None,
    }
}

pub(super) fn infer_fs_slice_elem(e: &Expr, ctx: &Ctx) -> Option<Type> {
    match e {
        Expr::Ident(n) => match ctx.var_types.get(n) {
            Some(Type::Slice(el)) => Some(*el.clone()),
            _ => None,
        },
        Expr::Cast { ty: Type::Slice(el), .. } => Some(*el.clone()),
        Expr::Slice { obj, .. } => infer_fs_array_type(obj, ctx)
            .map(|(el, _)| el)
            .or_else(|| infer_fs_slice_elem(obj, ctx)),
        Expr::Call { callee, args } if matches!(&**callee, Expr::Ident(id) if id == "slice") && args.len() == 2 => {
            match &args[0] {
                Expr::Ident(p) => match ctx.var_types.get(p) {
                    Some(Type::Ptr(el)) => Some(*el.clone()),
                    _ => Some(Type::Named("u8".into())),
                },
                Expr::Cast { ty: Type::Ptr(el), .. } => Some(*el.clone()),
                _ => Some(Type::Named("u8".into())),
            }
        }
        Expr::Call { callee, .. } => {
            if let Expr::Ident(name) = &**callee {
                if let Some(f) = ctx.fns.get(name) {
                    if let Type::Slice(el) = &f.ret {
                        return Some(*el.clone());
                    }
                }
            }
            None
        }
        Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_) => {
            cabi::resolve_access(e, ctx.cabi, &ctx.var_types)
                .ok()
                .flatten()
                .and_then(|acc| match acc.ty {
                    CType::Slice(el) => Some(ctype_to_ast(&el)),
                    _ => None,
                })
        }
        _ => None,
    }
}

pub(super) fn fs_elem_llty_size_align(elem: &Type, cabi: &CLayout) -> Result<(&'static str, usize, usize), String> {
    if let Ok((llty, al)) = fs_scalar_llty(elem) {
        let sz = match llty {
            "i8" => 1,
            "i16" => 2,
            "i32" | "float" => 4,
            _ => 8,
        };
        return Ok((llty, sz, al));
    }
    let ct = cabi.resolve_type(elem)?;
    Ok(("i8", ct.size(cabi).max(1), ct.align(cabi).max(1)))
}

pub(super) fn is_aggregate_type(ty: &Type, cabi: &CLayout) -> Option<(usize, usize)> {
    match ty {
        Type::Named(s) if cabi.get(s).is_some() => {
            let ct = cabi.resolve_type(ty).ok()?;
            Some((ct.size(cabi), ct.align(cabi).max(1)))
        }
        Type::Array(_, ArrayLen::Lit(_)) => {
            let ct = cabi.resolve_type(ty).ok()?;
            Some((ct.size(cabi), ct.align(cabi).max(1)))
        }
        _ => None,
    }
}
