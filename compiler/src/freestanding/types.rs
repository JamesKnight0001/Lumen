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

pub(super) fn fs_static_init(
    cabi: &CLayout,
    ty: &Type,
    val: &Expr,
    name: &str,
) -> Result<(String, usize, String), String> {
    if matches!(val, Expr::Zeroed) {
        if let Ok((llty, align)) = fs_scalar_llty(ty) {
            let init = if llty == "ptr" {
                "null"
            } else if llty == "float" || llty == "double" {
                "0.0"
            } else {
                "0"
            };
            return Ok((llty.to_string(), align, init.to_string()));
        }
        if let Ok(ct) = cabi.resolve_type(ty) {
            let sz = ct.size(cabi);
            let align = ct.align(cabi).max(1);
            return Ok((format!("[{sz} x i8]"), align, "zeroinitializer".into()));
        }
        return Err(format!("freestanding static '{name}': unsupported zeroed() type {ty:?}"));
    }
    if let (Type::Array(elem, ArrayLen::Lit(n)), Expr::List(items)) = (ty, val) {
        if items.len() != *n {
            return Err(format!("freestanding static '{name}': array length mismatch"));
        }
        let elem_align = fs_scalar_llty(elem).map(|(_, a)| a).unwrap_or(8);
        let mut el_llty = String::new();
        let mut vals = Vec::with_capacity(*n);
        for item in items {
            let (lt, _, iv) = fs_static_init(cabi, elem, item, name)?;
            el_llty = lt.clone();
            vals.push(format!("{lt} {iv}"));
        }
        if el_llty.is_empty() {
            el_llty = fs_scalar_llty(elem)?.0.to_string();
        }
        return Ok((format!("[{n} x {el_llty}]"), elem_align, format!("[{}]", vals.join(", "))));
    }
    if let Type::Named(sname) = ty {
        if let Some(cst) = cabi.get(sname) {
            if cst.is_union {
                return Err(format!("freestanding static '{name}': non-zero union init not supported"));
            }
            let args: Vec<Expr> = match val {
                Expr::Call { callee, args } if matches!(&**callee, Expr::Ident(id) if id == sname) => args.clone(),
                Expr::NamedCall { callee, args } if matches!(&**callee, Expr::Ident(id) if id == sname) => {
                    cst.fields.iter().map(|cf| args.iter().find(|(k, _)| k == &cf.name).map(|(_, v)| v.clone()).unwrap_or(Expr::Zeroed)).collect()
                }
                _ => return Err(format!("freestanding static '{name}': expected zeroed() or {sname}(...)")),
            };
            if args.len() != cst.fields.len() {
                return Err(format!("freestanding static '{name}': struct field count mismatch"));
            }
            let mut ftys = Vec::new();
            let mut fvals = Vec::new();
            let mut off = 0usize;
            for (cf, fval) in cst.fields.iter().zip(args.iter()) {
                if cf.offset > off {
                    let pad = cf.offset - off;
                    ftys.push(format!("[{pad} x i8]"));
                    fvals.push(format!("[{pad} x i8] zeroinitializer"));
                }
                let f_ast = match &cf.ty {
                    CType::I8 => Type::Named("i8".into()),
                    CType::U8 => Type::Named("u8".into()),
                    CType::I16 => Type::Named("i16".into()),
                    CType::U16 => Type::Named("u16".into()),
                    CType::I32 => Type::Named("i32".into()),
                    CType::U32 => Type::Named("u32".into()),
                    CType::I64 => Type::Named("i64".into()),
                    CType::U64 => Type::Named("u64".into()),
                    CType::F32 => Type::Named("f32".into()),
                    CType::F64 => Type::Named("f64".into()),
                    CType::Bool => Type::Named("bool".into()),
                    _ => Type::Named("ptr".into()),
                };
                let (lt, _, iv) = fs_static_init(cabi, &f_ast, fval, name)?;
                ftys.push(lt.clone());
                fvals.push(format!("{lt} {iv}"));
                off = cf.offset + cf.ty.size(cabi);
            }
            if cst.size > off {
                let pad = cst.size - off;
                ftys.push(format!("[{pad} x i8]"));
                fvals.push(format!("[{pad} x i8] zeroinitializer"));
            }
            return Ok((
                format!("<{{ {} }}>", ftys.join(", ")),
                cst.align.max(1),
                format!("<{{ {} }}>", fvals.join(", ")),
            ));
        }
    }
    let (llty, align) = fs_scalar_llty(ty)?;
    let init = match val {
        Expr::Int(n) => {
            if llty == "ptr" {
                if *n == 0 {
                    "null".into()
                } else {
                    format!("inttoptr (i64 {n} to ptr)")
                }
            } else {
                n.to_string()
            }
        }
        Expr::Unary { op: UnOp::Neg, expr } => match &**expr {
            Expr::Int(n) => (-n).to_string(),
            Expr::Float(f) => format!("{:?}", -f),
            _ => return Err(format!("freestanding static '{name}': non-constant unary initializer")),
        },
        Expr::Float(f) => format!("{f:?}"),
        Expr::Bool(b) => if *b { "1" } else { "0" }.into(),
        Expr::Nil => {
            if llty == "ptr" {
                "null".into()
            } else {
                "0".into()
            }
        }
        _ => {
            return Err(format!(
                "freestanding static '{name}': initializer must be a constant scalar or zeroed()"
            ))
        }
    };
    Ok((llty.to_string(), align, init))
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
