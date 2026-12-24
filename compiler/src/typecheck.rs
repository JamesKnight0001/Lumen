//! Type alias expansion, gradual static type checking, and enum lowering.
//!
//! Pipeline order in `lib.rs`:
//! 1. `expand_type_aliases` (after `imports::resolve_program`, before `mono`)
//! 2. `mono::monomorphize_program` + `dedupe_fns`
//! 3. `check_program` (gradual static checks on annotated bindings, params, returns, consts)
//! 4. `lower_enums` (lowers unit enums -> strings, tagged enums -> backing structs + `__eq__`)

use crate::ast::*;
use std::collections::{HashMap, HashSet};

struct AliasDef {
    type_params: Vec<TypeParam>,
    ty: Type,
}

// ---------------------------------------------------------------------------
// 1. Type alias expansion (`[pub] type Name[T...] = Target`)
// ---------------------------------------------------------------------------

pub fn expand_type_aliases(prog: &mut Program) -> Result<(), String> {
    let mut aliases: HashMap<String, AliasDef> = HashMap::new();
    for it in prog.iter() {
        if let Item::TypeAlias {
            name,
            type_params,
            ty,
            ..
        } = it
        {
            if aliases
                .insert(
                    name.clone(),
                    AliasDef {
                        type_params: type_params.clone(),
                        ty: ty.clone(),
                    },
                )
                .is_some()
            {
                return Err(format!("type alias '{name}' declared twice"));
            }
        }
    }
    if aliases.is_empty() {
        return Ok(());
    }

    for it in prog.iter_mut() {
        expand_item_aliases(it, &aliases)?;
    }
    prog.retain(|it| !matches!(it, Item::TypeAlias { .. }));
    Ok(())
}

fn resolve_alias_type(
    ty: &Type,
    aliases: &HashMap<String, AliasDef>,
    visiting: &mut Vec<String>,
) -> Result<Type, String> {
    match ty {
        Type::Named(n) => {
            if let Some(def) = aliases.get(n) {
                if !def.type_params.is_empty() {
                    return Err(format!(
                        "type alias '{n}' expects {} type argument(s)",
                        def.type_params.len()
                    ));
                }
                if visiting.contains(n) {
                    visiting.push(n.clone());
                    return Err(format!("cyclic type alias: {}", visiting.join(" -> ")));
                }
                visiting.push(n.clone());
                let res = resolve_alias_type(&def.ty, aliases, visiting);
                visiting.pop();
                res
            } else {
                Ok(Type::Named(n.clone()))
            }
        }
        Type::Generic(n, args) => {
            let mut resolved_args = Vec::with_capacity(args.len());
            for a in args {
                resolved_args.push(resolve_alias_type(a, aliases, visiting)?);
            }
            if let Some(def) = aliases.get(n) {
                if def.type_params.len() != resolved_args.len() {
                    return Err(format!(
                        "type alias '{n}' expects {} type argument(s), got {}",
                        def.type_params.len(),
                        resolved_args.len()
                    ));
                }
                if visiting.contains(n) {
                    visiting.push(n.clone());
                    return Err(format!("cyclic type alias: {}", visiting.join(" -> ")));
                }
                let env: HashMap<String, Type> = def
                    .type_params
                    .iter()
                    .zip(resolved_args.iter())
                    .map(|(tp, a)| (tp.name.clone(), a.clone()))
                    .collect();
                let substituted = subst_type_params(&def.ty, &env);
                visiting.push(n.clone());
                let res = resolve_alias_type(&substituted, aliases, visiting);
                visiting.pop();
                res
            } else {
                Ok(Type::Generic(n.clone(), resolved_args))
            }
        }
        Type::Ptr(inner) => Ok(Type::Ptr(Box::new(resolve_alias_type(
            inner, aliases, visiting,
        )?))),
        Type::Array(inner, len) => Ok(Type::Array(
            Box::new(resolve_alias_type(inner, aliases, visiting)?),
            len.clone(),
        )),
        Type::Slice(inner) => Ok(Type::Slice(Box::new(resolve_alias_type(
            inner, aliases, visiting,
        )?))),
        Type::Optional(inner) => Ok(Type::Optional(Box::new(resolve_alias_type(
            inner, aliases, visiting,
        )?))),
        Type::Tuple(elems) => {
            let mut out = Vec::with_capacity(elems.len());
            for el in elems {
                out.push(resolve_alias_type(el, aliases, visiting)?);
            }
            Ok(Type::Tuple(out))
        }
        Type::FnPtr { abi, params, ret } => {
            let mut p_out = Vec::with_capacity(params.len());
            for p in params {
                p_out.push(resolve_alias_type(p, aliases, visiting)?);
            }
            let r_out = resolve_alias_type(ret, aliases, visiting)?;
            Ok(Type::FnPtr {
                abi: abi.clone(),
                params: p_out,
                ret: Box::new(r_out),
            })
        }
        Type::Dynamic | Type::Nil | Type::Unknown => Ok(ty.clone()),
    }
}

fn subst_type_params(ty: &Type, env: &HashMap<String, Type>) -> Type {
    match ty {
        Type::Named(n) => env.get(n).cloned().unwrap_or_else(|| ty.clone()),
        Type::Generic(n, args) => Type::Generic(
            n.clone(),
            args.iter().map(|a| subst_type_params(a, env)).collect(),
        ),
        Type::Ptr(inner) => Type::Ptr(Box::new(subst_type_params(inner, env))),
        Type::Array(inner, len) => Type::Array(Box::new(subst_type_params(inner, env)), len.clone()),
        Type::Slice(inner) => Type::Slice(Box::new(subst_type_params(inner, env))),
        Type::Optional(inner) => Type::Optional(Box::new(subst_type_params(inner, env))),
        Type::Tuple(elems) => Type::Tuple(elems.iter().map(|e| subst_type_params(e, env)).collect()),
        Type::FnPtr { abi, params, ret } => Type::FnPtr {
            abi: abi.clone(),
            params: params.iter().map(|p| subst_type_params(p, env)).collect(),
            ret: Box::new(subst_type_params(ret, env)),
        },
        Type::Dynamic | Type::Nil | Type::Unknown => ty.clone(),
    }
}

fn expand_ty(ty: &mut Type, aliases: &HashMap<String, AliasDef>) -> Result<(), String> {
    let mut visiting = Vec::new();
    *ty = resolve_alias_type(ty, aliases, &mut visiting)?;
    Ok(())
}

fn expand_item_aliases(it: &mut Item, aliases: &HashMap<String, AliasDef>) -> Result<(), String> {
    match it {
        Item::Fn(f) => {
            for p in &mut f.params {
                expand_ty(&mut p.ty, aliases)?;
                if let Some(d) = &mut p.default {
                    expand_expr_aliases(d, aliases)?;
                }
            }
            expand_ty(&mut f.ret, aliases)?;
            expand_block_aliases(&mut f.body, aliases)?;
        }
        Item::Struct(s) => {
            for ta in &mut s.target_type_args {
                expand_ty(ta, aliases)?;
            }
            for f in &mut s.fields {
                expand_ty(&mut f.ty, aliases)?;
            }
            for m in &mut s.methods {
                for p in &mut m.params {
                    expand_ty(&mut p.ty, aliases)?;
                    if let Some(d) = &mut p.default {
                        expand_expr_aliases(d, aliases)?;
                    }
                }
                expand_ty(&mut m.ret, aliases)?;
                expand_block_aliases(&mut m.body, aliases)?;
            }
        }
        Item::Enum(e) => {
            for v in &mut e.variants {
                for f in &mut v.fields {
                    expand_ty(&mut f.ty, aliases)?;
                }
            }
        }
        Item::Trait(t) => {
            for m in &mut t.methods {
                for p in &mut m.params {
                    expand_ty(&mut p.ty, aliases)?;
                    if let Some(d) = &mut p.default {
                        expand_expr_aliases(d, aliases)?;
                    }
                }
                expand_ty(&mut m.ret, aliases)?;
                if let Some(body) = &mut m.default_body {
                    expand_block_aliases(body, aliases)?;
                }
            }
        }
        Item::Const { ty, value, .. } | Item::Static { ty, value, .. } => {
            expand_ty(ty, aliases)?;
            expand_expr_aliases(value, aliases)?;
        }
        Item::ExternBlock(eb) => {
            for ef in &mut eb.fns {
                for p in &mut ef.params {
                    expand_ty(&mut p.ty, aliases)?;
                }
                expand_ty(&mut ef.ret, aliases)?;
            }
        }
        Item::Stmt(s) => expand_stmt_aliases(s, aliases)?,
        Item::TypeAlias { .. } | Item::Import(_) => {}
    }
    Ok(())
}

fn expand_block_aliases(body: &mut [Stmt], aliases: &HashMap<String, AliasDef>) -> Result<(), String> {
    for s in body.iter_mut() {
        expand_stmt_aliases(s, aliases)?;
    }
    Ok(())
}

fn expand_stmt_aliases(s: &mut Stmt, aliases: &HashMap<String, AliasDef>) -> Result<(), String> {
    match s {
        Stmt::Let { ty, value, .. } => {
            expand_ty(ty, aliases)?;
            expand_expr_aliases(value, aliases)?;
        }
        Stmt::Assign { target, value } | Stmt::DerefAssign { ptr: target, value } => {
            expand_expr_aliases(target, aliases)?;
            expand_expr_aliases(value, aliases)?;
        }
        Stmt::ExprStmt(e) | Stmt::Raise(e) | Stmt::Return(Some(e)) | Stmt::Yield(Some(e)) => {
            expand_expr_aliases(e, aliases)?;
        }
        Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            expand_expr_aliases(cond, aliases)?;
            expand_block_aliases(then, aliases)?;
            for (c, b) in elifs.iter_mut() {
                expand_expr_aliases(c, aliases)?;
                expand_block_aliases(b, aliases)?;
            }
            if let Some(b) = els {
                expand_block_aliases(b, aliases)?;
            }
        }
        Stmt::While { cond, body } => {
            expand_expr_aliases(cond, aliases)?;
            expand_block_aliases(body, aliases)?;
        }
        Stmt::For { iter, body, .. } => {
            expand_expr_aliases(iter, aliases)?;
            expand_block_aliases(body, aliases)?;
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            expand_block_aliases(body, aliases)?;
            expand_block_aliases(catch_body, aliases)?;
        }
        Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => expand_block_aliases(b, aliases)?,
    }
    Ok(())
}

fn expand_expr_aliases(e: &mut Expr, aliases: &HashMap<String, AliasDef>) -> Result<(), String> {
    match e {
        Expr::Cast { expr, ty } => {
            expand_expr_aliases(expr, aliases)?;
            expand_ty(ty, aliases)?;
        }
        Expr::SizeOf(ty) | Expr::AlignOf(ty) => expand_ty(ty, aliases)?,
        Expr::OffsetOf { ty, .. } => {
            if aliases.contains_key(ty) {
                let resolved = resolve_alias_type(&Type::Named(ty.clone()), aliases, &mut Vec::new())?;
                if let Type::Named(n) = resolved {
                    *ty = n;
                }
            }
        }
        Expr::TypeApp { callee, type_args } => {
            expand_expr_aliases(callee, aliases)?;
            for ta in type_args.iter_mut() {
                expand_ty(ta, aliases)?;
            }
        }
        Expr::Unary { expr, .. } | Expr::Deref(expr) | Expr::AddrOf(expr) | Expr::Await(expr) => {
            expand_expr_aliases(expr, aliases)?;
        }
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs {
                expand_expr_aliases(a, aliases)?;
            }
        }
        Expr::Binary { lhs, rhs, .. } | Expr::Range { lo: lhs, hi: rhs } => {
            expand_expr_aliases(lhs, aliases)?;
            expand_expr_aliases(rhs, aliases)?;
        }
        Expr::Call { callee, args } => {
            if let Expr::Ident(n) = callee.as_ref() {
                if let Some(def) = aliases.get(n) {
                    if def.type_params.is_empty() {
                        if let Type::Named(target) =
                            resolve_alias_type(&def.ty, aliases, &mut Vec::new())?
                        {
                            **callee = Expr::Ident(target);
                        }
                    }
                }
            }
            expand_expr_aliases(callee, aliases)?;
            for a in args {
                expand_expr_aliases(a, aliases)?;
            }
        }
        Expr::NamedCall { callee, args } => {
            if let Expr::Ident(n) = callee.as_ref() {
                if let Some(def) = aliases.get(n) {
                    if def.type_params.is_empty() {
                        if let Type::Named(target) =
                            resolve_alias_type(&def.ty, aliases, &mut Vec::new())?
                        {
                            **callee = Expr::Ident(target);
                        }
                    }
                }
            }
            expand_expr_aliases(callee, aliases)?;
            for (_, a) in args {
                expand_expr_aliases(a, aliases)?;
            }
        }
        Expr::Method { obj, args, .. } => {
            if let Expr::Ident(n) = obj.as_ref() {
                if let Some(def) = aliases.get(n) {
                    if def.type_params.is_empty() {
                        if let Type::Named(target) =
                            resolve_alias_type(&def.ty, aliases, &mut Vec::new())?
                        {
                            **obj = Expr::Ident(target);
                        }
                    }
                }
            }
            expand_expr_aliases(obj, aliases)?;
            for a in args {
                expand_expr_aliases(a, aliases)?;
            }
        }
        Expr::Field { obj, .. } => {
            if let Expr::Ident(n) = obj.as_ref() {
                if let Some(def) = aliases.get(n) {
                    if def.type_params.is_empty() {
                        if let Type::Named(target) =
                            resolve_alias_type(&def.ty, aliases, &mut Vec::new())?
                        {
                            **obj = Expr::Ident(target);
                        }
                    }
                }
            }
            expand_expr_aliases(obj, aliases)?;
        }
        Expr::Index { obj, index } => {
            expand_expr_aliases(obj, aliases)?;
            expand_expr_aliases(index, aliases)?;
        }
        Expr::Slice { obj, lo, hi } => {
            expand_expr_aliases(obj, aliases)?;
            if let Some(l) = lo {
                expand_expr_aliases(l, aliases)?;
            }
            if let Some(h) = hi {
                expand_expr_aliases(h, aliases)?;
            }
        }
        Expr::List(xs) => {
            for x in xs {
                expand_expr_aliases(x, aliases)?;
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                expand_expr_aliases(k, aliases)?;
                expand_expr_aliases(v, aliases)?;
            }
        }
        Expr::IfElse { cond, then, els } => {
            expand_expr_aliases(cond, aliases)?;
            expand_expr_aliases(then, aliases)?;
            expand_expr_aliases(els, aliases)?;
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            expand_expr_aliases(elem, aliases)?;
            expand_expr_aliases(iter, aliases)?;
            if let Some(c) = cond {
                expand_expr_aliases(c, aliases)?;
            }
        }
        Expr::Lambda { body, .. } => expand_block_aliases(body, aliases)?,
        Expr::Closure { captures, .. } => {
            for c in captures {
                expand_expr_aliases(c, aliases)?;
            }
        }
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(pe) = p {
                    expand_expr_aliases(pe, aliases)?;
                }
            }
        }
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Str(_)
        | Expr::ByteStr(_)
        | Expr::Utf16Str(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Zeroed
        | Expr::Ident(_)
        | Expr::SelfExpr => {}
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. Gradual static type checker
// ---------------------------------------------------------------------------

struct TcCtx<'a> {
    fns: HashMap<String, (Vec<Type>, Type)>,
    structs: HashMap<String, &'a StructDef>,
    enums: HashMap<String, &'a EnumDef>,
    consts: HashSet<String>,
    globals: HashMap<String, Type>,
}

fn is_int_name(n: &str) -> bool {
    matches!(
        n,
        "int"
            | "i8"
            | "u8"
            | "i16"
            | "u16"
            | "i32"
            | "u32"
            | "i64"
            | "u64"
            | "i128"
            | "u128"
            | "isize"
            | "usize"
            // C-width aliases for extern declarations (docs/lumen/ffi.md).
            | "c_char"
            | "c_schar"
            | "c_uchar"
            | "c_short"
            | "c_ushort"
            | "c_int"
            | "c_uint"
            | "c_long"
            | "c_ulong"
            | "size_t"
            | "ssize_t"
            | "c_size_t"
            | "c_ssize_t"
    )
}

fn is_float_name(n: &str) -> bool {
    matches!(n, "float" | "f16" | "bf16" | "f32" | "f64" | "c_float" | "c_double")
}

fn is_ptr_name(n: &str) -> bool {
    matches!(n, "ptr" | "usize" | "u64" | "i64" | "int")
}

fn fmt_ty(ty: &Type) -> String {
    match ty {
        Type::Named(s) => s.clone(),
        Type::Generic(n, args) => {
            let ps: Vec<String> = args.iter().map(fmt_ty).collect();
            format!("{n}[{}]", ps.join(", "))
        }
        Type::Ptr(t) => format!("*{}", fmt_ty(t)),
        Type::Array(t, ArrayLen::Lit(n)) => format!("[{}; {n}]", fmt_ty(t)),
        Type::Array(t, ArrayLen::Const(c)) => format!("[{}; {c}]", fmt_ty(t)),
        Type::Slice(t) => format!("[]{}", fmt_ty(t)),
        Type::Optional(t) => format!("{}?", fmt_ty(t)),
        Type::Tuple(elems) => {
            let ps: Vec<String> = elems.iter().map(fmt_ty).collect();
            format!("({})", ps.join(", "))
        }
        Type::FnPtr { .. } => "fn(...)".into(),
        Type::Dynamic => "dynamic".into(),
        Type::Nil => "nil".into(),
        Type::Unknown => "unknown".into(),
    }
}

fn types_compatible(expected: &Type, actual: &Type) -> bool {
    if matches!(
        expected,
        Type::Unknown | Type::Dynamic
    ) || matches!(actual, Type::Unknown | Type::Dynamic)
    {
        return true;
    }
    match (expected, actual) {
        // A DLL `handle` is an opaque token for any managed value: an export
        // declared `-> handle` returns a struct, list or map, and the runtime
        // registers it (docs/lumen/dlls.md).
        (Type::Named(e), _) if e == "handle" => true,
        (Type::Optional(inner), Type::Nil) => {
            let _ = inner;
            true
        }
        (Type::Optional(e_inner), Type::Optional(a_inner)) => types_compatible(e_inner, a_inner),
        (Type::Optional(e_inner), a) => types_compatible(e_inner, a),
        (Type::Nil, Type::Nil) => true,
        // NULL is a valid pointer, including "no callback".
        (Type::Ptr(_) | Type::FnPtr { .. }, Type::Nil) => true,
        (Type::Ptr(_), Type::Ptr(_)) => true,
        (Type::Ptr(_), Type::Named(n)) | (Type::Named(n), Type::Ptr(_)) if is_ptr_name(n) => true,
        (Type::Named(e), Type::Nil) => e == "ptr",
        (Type::Named(e), Type::Named(a)) => {
            if e == a {
                return true;
            }
            if is_int_name(e) && is_int_name(a) {
                return true;
            }
            // Addresses from `cffi.addr`, `cffi.callback` and C calls are
            // integers, and C APIs such as Win32 `AppendMenuW` take handles in
            // integer slots. The runtime passes both as machine words
            // (`lumen_ffi_argint`), so `ptr` and integer types interconvert.
            if (e == "ptr" && is_int_name(a)) || (is_int_name(e) && a == "ptr") {
                return true;
            }
            if is_float_name(e) && (is_float_name(a) || is_int_name(a)) {
                return true;
            }
            false
        }
        (Type::Named(e), Type::FnPtr { .. }) if e == "ptr" => true,
        (Type::FnPtr { .. }, Type::Named(a)) if a == "ptr" || is_int_name(a) => true,
        (Type::FnPtr { .. }, Type::FnPtr { .. }) => true,
        // `&function` has no element type.
        (Type::FnPtr { .. }, Type::Ptr(p)) if matches!(**p, Type::Unknown) => true,
        (Type::Array(e, _), Type::Array(a, _))
        | (Type::Slice(e), Type::Slice(a))
        | (Type::Slice(e), Type::Array(a, _))
        | (Type::Array(e, _), Type::Slice(a)) => types_compatible(e, a),
        (Type::Slice(_), Type::Named(a)) | (Type::Array(_, _), Type::Named(a)) if a == "list" => {
            true
        }
        (Type::Named(e), Type::Slice(_)) | (Type::Named(e), Type::Array(_, _)) if e == "list" => {
            true
        }
        (Type::Tuple(es), Type::Tuple(as_)) => {
            es.len() == as_.len()
                && es
                    .iter()
                    .zip(as_.iter())
                    .all(|(e, a)| types_compatible(e, a))
        }
        (Type::Tuple(_), Type::Named(a)) | (Type::Named(a), Type::Tuple(_)) if a == "list" => true,
        // An untyped `list` (a literal, or one built by `push`) passes where
        // `list[T]` is expected, and back, when `T` is a struct or another
        // non-numeric type: element types there document intent and every
        // engine stores the elements boxed. Numeric element types stay
        // strict, because native code may keep `list[f64]` elements raw.
        (Type::Generic(g, args), Type::Named(a)) | (Type::Named(a), Type::Generic(g, args))
            if g == "list" && a == "list" =>
        {
            args.iter().all(|t| !matches!(t, Type::Named(n) if is_int_name(n) || is_float_name(n)))
        }
        _ => expected == actual,
    }
}

pub fn check_program(prog: &Program) -> Result<(), String> {
    let mut ctx = TcCtx {
        fns: HashMap::new(),
        structs: HashMap::new(),
        enums: HashMap::new(),
        consts: HashSet::new(),
        globals: HashMap::new(),
    };

    for item in prog {
        match item {
            Item::Fn(f) => {
                ctx.fns.insert(
                    f.name.clone(),
                    (f.params.iter().map(|p| p.ty.clone()).collect(), f.ret.clone()),
                );
            }
            Item::ExternBlock(eb) => {
                for ef in &eb.fns {
                    ctx.fns.insert(
                        ef.name.clone(),
                        (
                            ef.params.iter().map(|p| p.ty.clone()).collect(),
                            ef.ret.clone(),
                        ),
                    );
                }
            }
            Item::Struct(s) => {
                if !s.fields.is_empty() {
                    ctx.structs.insert(s.name.clone(), s);
                }
            }
            Item::Enum(e) => {
                ctx.enums.insert(e.name.clone(), e);
            }
            Item::Const { name, ty, .. } => {
                ctx.consts.insert(name.clone());
                ctx.globals.insert(name.clone(), ty.clone());
            }
            Item::Static { name, ty, mutable, .. } => {
                if !mutable {
                    ctx.consts.insert(name.clone());
                }
                ctx.globals.insert(name.clone(), ty.clone());
            }
            _ => {}
        }
    }

    let mut top_env = ctx.globals.clone();
    let mut top_explicit: HashSet<String> = ctx
        .globals
        .iter()
        .filter(|(_, ty)| !matches!(ty, Type::Unknown))
        .map(|(k, _)| k.clone())
        .collect();
    let mut top_shadowed = HashSet::new();

    for item in prog {
        match item {
            Item::Fn(f) => {
                let mut env = ctx.globals.clone();
                let mut explicit = top_explicit.clone();
                let mut shadowed = HashSet::new();
                for p in &f.params {
                    env.insert(p.name.clone(), p.ty.clone());
                    if !matches!(p.ty, Type::Unknown) {
                        explicit.insert(p.name.clone());
                    } else {
                        explicit.remove(&p.name);
                    }
                    shadowed.insert(p.name.clone());
                }
                check_block(
                    &ctx,
                    &f.body,
                    &mut env,
                    &mut explicit,
                    &mut shadowed,
                    Some(&f.ret),
                    &f.name,
                )?;
            }
            Item::Struct(s) => {
                for m in &s.methods {
                    let mut env = ctx.globals.clone();
                    let mut explicit = top_explicit.clone();
                    let mut shadowed = HashSet::new();
                    for p in &m.params {
                        let pty = if p.name == "self"
                            && matches!(p.ty, Type::Named(ref n) if n == "Self")
                        {
                            Type::Named(s.name.clone())
                        } else {
                            p.ty.clone()
                        };
                        env.insert(p.name.clone(), pty.clone());
                        if !matches!(pty, Type::Unknown) {
                            explicit.insert(p.name.clone());
                        } else {
                            explicit.remove(&p.name);
                        }
                        shadowed.insert(p.name.clone());
                    }
                    let mret = if matches!(m.ret, Type::Named(ref n) if n == "Self") {
                        Type::Named(s.name.clone())
                    } else {
                        m.ret.clone()
                    };
                    check_block(
                        &ctx,
                        &m.body,
                        &mut env,
                        &mut explicit,
                        &mut shadowed,
                        Some(&mret),
                        &format!("{}.{}", s.name, m.name),
                    )?;
                }
            }
            Item::Const { name, ty, value, .. } | Item::Static { name, ty, value, .. } => {
                check_expr_assign_compatibility(&ctx, ty, value, &top_env, name)?;
            }
            Item::Stmt(s) => {
                check_stmt(
                    &ctx,
                    s,
                    &mut top_env,
                    &mut top_explicit,
                    &mut top_shadowed,
                    None,
                    "<top>",
                )?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn check_expr_assign_compatibility(
    ctx: &TcCtx<'_>,
    expected: &Type,
    expr: &Expr,
    env: &HashMap<String, Type>,
    where_ctx: &str,
) -> Result<(), String> {
    if matches!(expected, Type::Unknown | Type::Dynamic) {
        return Ok(());
    }
    if let (Type::Tuple(elem_tys), Expr::List(xs)) = (expected, expr) {
        if elem_tys.len() != xs.len() {
            return Err(format!(
                "type error in {where_ctx}: tuple expects {} element(s), got {}",
                elem_tys.len(),
                xs.len()
            ));
        }
        for (et, item) in elem_tys.iter().zip(xs.iter()) {
            check_expr_assign_compatibility(ctx, et, item, env, where_ctx)?;
        }
        return Ok(());
    }
    if let (Type::Slice(elem_ty) | Type::Array(elem_ty, _), Expr::List(xs)) = (expected, expr) {
        for item in xs {
            check_expr_assign_compatibility(ctx, elem_ty, item, env, where_ctx)?;
        }
        return Ok(());
    }
    let actual = infer_tc_expr(ctx, expr, env)?;
    if !types_compatible(expected, &actual) {
        let (expected, actual) = (fmt_ty(expected), fmt_ty(&actual));
        let help = if actual == "nil" {
            format!("; write `{expected}?` for a value that may be nil")
        } else {
            String::new()
        };
        return Err(format!(
            "type error in {where_ctx}: expected '{expected}', found '{actual}'{help}"
        ));
    }
    Ok(())
}

fn check_block(
    ctx: &TcCtx<'_>,
    body: &[Stmt],
    env: &mut HashMap<String, Type>,
    explicit: &mut HashSet<String>,
    shadowed: &mut HashSet<String>,
    ret_ty: Option<&Type>,
    fn_name: &str,
) -> Result<(), String> {
    // The line of the statement being checked, from the parser's SrcLine
    // markers (srcmap-encoded, so an imported module's line names its file).
    let mut line = None;
    for s in body {
        if let Stmt::SrcLine(n) = s {
            line = Some(*n);
        }
        check_stmt(ctx, s, env, explicit, shadowed, ret_ty, fn_name)
            .map_err(|e| locate_type_error(e, line))?;
    }
    Ok(())
}

/// Give a type error the line of the statement that caused it (innermost
/// block wins: an error that already ends in a location is left alone), and
/// show imported functions by the name the user wrote, not the internal
/// module prefix.
fn locate_type_error(msg: String, line: Option<u32>) -> String {
    let msg = crate::imports::demangle_message(&msg);
    let located = msg.ends_with(')') && msg.contains(" (line ");
    match line {
        Some(n) if !located => format!("{msg} (line {n})"),
        _ => msg,
    }
}

fn check_stmt(
    ctx: &TcCtx<'_>,
    s: &Stmt,
    env: &mut HashMap<String, Type>,
    explicit: &mut HashSet<String>,
    shadowed: &mut HashSet<String>,
    ret_ty: Option<&Type>,
    fn_name: &str,
) -> Result<(), String> {
    match s {
        Stmt::Let {
            name, ty, value, ..
        } => {
            infer_tc_expr(ctx, value, env)?;
            check_expr_assign_compatibility(ctx, ty, value, env, &format!("'{name}' in {fn_name}"))?;
            if matches!(ty, Type::Unknown) {
                explicit.remove(name);
                let eff = infer_tc_expr(ctx, value, env)?;
                env.insert(name.clone(), eff);
            } else {
                explicit.insert(name.clone());
                env.insert(name.clone(), ty.clone());
            }
            shadowed.insert(name.clone());
        }
        Stmt::Assign { target, value } => {
            if let Expr::Ident(name) = target {
                if ctx.consts.contains(name) && !shadowed.contains(name) {
                    return Err(format!("cannot assign to const '{name}'"));
                }
                if explicit.contains(name) {
                    if let Some(expected) = env.get(name) {
                        check_expr_assign_compatibility(
                            ctx,
                            expected,
                            value,
                            env,
                            &format!("assignment to '{name}' in {fn_name}"),
                        )?;
                        return Ok(());
                    }
                } else {
                    // Unannotated dynamic local reassigned: drop prior inferred narrowing.
                    infer_tc_expr(ctx, value, env)?;
                    env.insert(name.clone(), Type::Unknown);
                    return Ok(());
                }
            }
            // `p.x = v` on a value of known struct type: check `v` against
            // the field's declared type, as the constructor already does.
            if let Expr::Field { obj, name: fname } = target {
                if let Type::Named(sname) = infer_tc_expr(ctx, obj, env)? {
                    if let Some(sd) = ctx.structs.get(&sname) {
                        if let Some(fd) = sd.fields.iter().find(|f| &f.name == fname) {
                            check_expr_assign_compatibility(
                                ctx,
                                &fd.ty,
                                value,
                                env,
                                &format!("assignment to '{sname}.{fname}' in {fn_name}"),
                            )?;
                            return Ok(());
                        }
                    }
                }
            }
            infer_tc_expr(ctx, target, env)?;
            infer_tc_expr(ctx, value, env)?;
        }
        Stmt::DerefAssign { ptr, value } => {
            infer_tc_expr(ctx, ptr, env)?;
            infer_tc_expr(ctx, value, env)?;
        }
        Stmt::ExprStmt(e) | Stmt::Raise(e) => {
            infer_tc_expr(ctx, e, env)?;
        }
        Stmt::Return(Some(e)) => {
            infer_tc_expr(ctx, e, env)?;
            if let Some(rt) = ret_ty {
                if !matches!(rt, Type::Unknown) {
                    check_expr_assign_compatibility(
                        ctx,
                        rt,
                        e,
                        env,
                        &format!("return from '{fn_name}'"),
                    )?;
                }
            }
        }
        Stmt::Return(None) => {
            if let Some(rt) = ret_ty {
                // A bare `return` ends a `-> void` function (common in
                // freestanding interrupt handlers and early exits).
                let is_void = matches!(rt, Type::Named(n) if n == "void");
                if !matches!(rt, Type::Unknown | Type::Dynamic | Type::Nil)
                    && !matches!(rt, Type::Optional(_))
                    && !is_void
                {
                    return Err(format!(
                        "type error in return from '{fn_name}': expected '{}', found 'nil'",
                        fmt_ty(rt)
                    ));
                }
            }
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            infer_tc_expr(ctx, cond, env)?;
            let mut b_env = env.clone();
            let mut b_exp = explicit.clone();
            let mut b_shad = shadowed.clone();
            check_block(ctx, then, &mut b_env, &mut b_exp, &mut b_shad, ret_ty, fn_name)?;
            for (c, b) in elifs {
                infer_tc_expr(ctx, c, env)?;
                let mut e_env = env.clone();
                let mut e_exp = explicit.clone();
                let mut e_shad = shadowed.clone();
                check_block(ctx, b, &mut e_env, &mut e_exp, &mut e_shad, ret_ty, fn_name)?;
            }
            if let Some(b) = els {
                let mut el_env = env.clone();
                let mut el_exp = explicit.clone();
                let mut el_shad = shadowed.clone();
                check_block(ctx, b, &mut el_env, &mut el_exp, &mut el_shad, ret_ty, fn_name)?;
            }
        }
        Stmt::While { cond, body } => {
            infer_tc_expr(ctx, cond, env)?;
            let mut w_env = env.clone();
            let mut w_exp = explicit.clone();
            let mut w_shad = shadowed.clone();
            check_block(ctx, body, &mut w_env, &mut w_exp, &mut w_shad, ret_ty, fn_name)?;
        }
        Stmt::For { var, iter, body } => {
            infer_tc_expr(ctx, iter, env)?;
            // `for i in lo..hi` over two i64 bounds yields i64 values; any
            // other iterable leaves the variable unchecked.
            let i64_ty = Type::Named("i64".into());
            let var_ty = match iter {
                Expr::Range { lo, hi }
                    if infer_tc_expr(ctx, lo, env)? == i64_ty
                        && infer_tc_expr(ctx, hi, env)? == i64_ty =>
                {
                    i64_ty
                }
                _ => Type::Unknown,
            };
            let mut f_env = env.clone();
            f_env.insert(var.clone(), var_ty);
            let mut f_exp = explicit.clone();
            f_exp.remove(var);
            let mut f_shad = shadowed.clone();
            f_shad.insert(var.clone());
            check_block(ctx, body, &mut f_env, &mut f_exp, &mut f_shad, ret_ty, fn_name)?;
        }
        Stmt::Try {
            body,
            catch_var,
            catch_body,
        } => {
            let mut t_env = env.clone();
            let mut t_exp = explicit.clone();
            let mut t_shad = shadowed.clone();
            check_block(ctx, body, &mut t_env, &mut t_exp, &mut t_shad, ret_ty, fn_name)?;
            let mut c_env = env.clone();
            c_env.insert(catch_var.clone(), Type::Unknown);
            let mut c_exp = explicit.clone();
            c_exp.remove(catch_var);
            let mut c_shad = shadowed.clone();
            c_shad.insert(catch_var.clone());
            check_block(ctx, catch_body, &mut c_env, &mut c_exp, &mut c_shad, ret_ty, fn_name)?;
        }
        Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => {
            check_block(ctx, b, env, explicit, shadowed, ret_ty, fn_name)?;
        }
        Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) | Stmt::Yield(None) => {}
        Stmt::Yield(Some(e)) => {
            infer_tc_expr(ctx, e, env)?;
        }
    }
    Ok(())
}

fn infer_tc_expr(ctx: &TcCtx<'_>, e: &Expr, env: &HashMap<String, Type>) -> Result<Type, String> {
    match e {
        Expr::Int(_) => Ok(Type::Named("i64".into())),
        Expr::Float(_) => Ok(Type::Named("f64".into())),
        Expr::Str(_) | Expr::FStr(_) => Ok(Type::Named("str".into())),
        Expr::Bool(_) => Ok(Type::Named("bool".into())),
        Expr::Nil => Ok(Type::Nil),
        Expr::Zeroed => Ok(Type::Unknown),
        Expr::ByteStr(_) | Expr::Utf16Str(_) => Ok(Type::Ptr(Box::new(Type::Named("u8".into())))),
        Expr::Ident(name) => Ok(env.get(name).cloned().unwrap_or(Type::Unknown)),
        Expr::SelfExpr => Ok(env.get("self").cloned().unwrap_or(Type::Unknown)),
        Expr::Cast { expr, ty } => {
            infer_tc_expr(ctx, expr, env)?;
            Ok(ty.clone())
        }
        Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
            Ok(Type::Named("i64".into()))
        }
        Expr::Unary { op, expr } => {
            let t = infer_tc_expr(ctx, expr, env)?;
            match op {
                UnOp::Not => Ok(Type::Named("bool".into())),
                UnOp::Neg | UnOp::BitNot => Ok(t),
            }
        }
        Expr::Await(inner) => {
            infer_tc_expr(ctx, inner, env)?;
            Ok(Type::Unknown)
        }
        Expr::Deref(ptr) => {
            let t = infer_tc_expr(ctx, ptr, env)?;
            match t {
                Type::Ptr(inner) => Ok(*inner),
                _ => Ok(Type::Unknown),
            }
        }
        Expr::AddrOf(inner) => {
            let t = infer_tc_expr(ctx, inner, env)?;
            if matches!(t, Type::Unknown) {
                Ok(Type::Ptr(Box::new(Type::Unknown)))
            } else {
                Ok(Type::Ptr(Box::new(t)))
            }
        }
        Expr::Binary { op, lhs, rhs } => {
            let lt = infer_tc_expr(ctx, lhs, env)?;
            let rt = infer_tc_expr(ctx, rhs, env)?;
            match op {
                BinOp::Eq
                | BinOp::Ne
                | BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::And
                | BinOp::Or
                | BinOp::In
                | BinOp::NotIn => Ok(Type::Named("bool".into())),
                BinOp::MatMul => Ok(Type::Unknown),
                BinOp::Coalesce => {
                    if let Type::Optional(inner) = lt {
                        if types_compatible(&inner, &rt) {
                            Ok(*inner)
                        } else {
                            Ok(Type::Unknown)
                        }
                    } else {
                        Ok(Type::Unknown)
                    }
                }
                BinOp::Add | BinOp::AddAssign => match (&lt, &rt) {
                    (Type::Named(a), Type::Named(b)) if a == "str" && b == "str" => {
                        Ok(Type::Named("str".into()))
                    }
                    (Type::Named(a), Type::Named(b)) if is_int_name(a) && is_int_name(b) => {
                        Ok(Type::Named("i64".into()))
                    }
                    (Type::Named(a), Type::Named(b))
                        if (is_float_name(a) || is_int_name(a))
                            && (is_float_name(b) || is_int_name(b))
                            && (is_float_name(a) || is_float_name(b)) =>
                    {
                        Ok(Type::Named("f64".into()))
                    }
                    _ => Ok(Type::Unknown),
                },
                BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::FloorDiv | BinOp::Mod | BinOp::Pow => match (&lt, &rt) {
                    (Type::Named(a), Type::Named(b)) if is_int_name(a) && is_int_name(b) => {
                        Ok(Type::Named("i64".into()))
                    }
                    (Type::Named(a), Type::Named(b))
                        if (is_float_name(a) || is_int_name(a))
                            && (is_float_name(b) || is_int_name(b))
                            && (is_float_name(a) || is_float_name(b)) =>
                    {
                        Ok(Type::Named("f64".into()))
                    }
                    _ => Ok(Type::Unknown),
                },
                BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                    Ok(Type::Named("i64".into()))
                }
            }
        }
        Expr::Field { obj, name } => {
            if let Expr::Ident(en) = obj.as_ref() {
                if ctx.enums.contains_key(en) {
                    return Ok(Type::Named(en.clone()));
                }
            }
            let ot = infer_tc_expr(ctx, obj, env)?;
            if let Type::Named(sn) = ot {
                if let Some(sd) = ctx.structs.get(&sn) {
                    if let Some(f) = sd.fields.iter().find(|f| &f.name == name) {
                        return Ok(f.ty.clone());
                    }
                }
            }
            Ok(Type::Unknown)
        }
        Expr::Method { obj, name, args } => {
            if let Expr::Ident(en) = obj.as_ref() {
                if let Some(ed) = ctx.enums.get(en) {
                    let v = ed
                        .variants
                        .iter()
                        .find(|v| &v.name == name)
                        .ok_or_else(|| format!("{en} has no variant {name}"))?;
                    if v.fields.len() != args.len() {
                        return Err(format!(
                            "{en}.{name} expects {} payload argument(s), got {}",
                            v.fields.len(),
                            args.len()
                        ));
                    }
                    for (field, arg) in v.fields.iter().zip(args.iter()) {
                        check_expr_assign_compatibility(
                            ctx,
                            &field.ty,
                            arg,
                            env,
                            &format!("{en}.{name}"),
                        )?;
                    }
                    return Ok(Type::Named(en.clone()));
                }
            }
            infer_tc_expr(ctx, obj, env)?;
            for a in args {
                infer_tc_expr(ctx, a, env)?;
            }
            Ok(Type::Unknown)
        }
        Expr::Call { callee, args } => {
            if matches!(callee.as_ref(), Expr::Ident(s) if s == "#enum_is") {
                if let Some(subj) = args.first() {
                    infer_tc_expr(ctx, subj, env)?;
                }
                return Ok(Type::Named("bool".into()));
            }
            if let Expr::Ident(cname) = callee.as_ref() {
                if let Some(sd) = ctx.structs.get(cname) {
                    for (f, a) in sd.fields.iter().zip(args.iter()) {
                        check_expr_assign_compatibility(
                            ctx,
                            &f.ty,
                            a,
                            env,
                            &format!("constructor '{cname}'"),
                        )?;
                    }
                    return Ok(Type::Named(cname.clone()));
                }
                if let Some((ptys, rty)) = ctx.fns.get(cname) {
                    for (idx, a) in args.iter().enumerate() {
                        if let Some(pt) = ptys.get(idx) {
                            check_expr_assign_compatibility(
                                ctx,
                                pt,
                                a,
                                env,
                                &format!("call to '{cname}'"),
                            )?;
                        } else {
                            infer_tc_expr(ctx, a, env)?;
                        }
                    }
                    return Ok(rty.clone());
                }
            }
            infer_tc_expr(ctx, callee, env)?;
            for a in args {
                infer_tc_expr(ctx, a, env)?;
            }
            Ok(Type::Unknown)
        }
        Expr::NamedCall { callee, args } => {
            if let Expr::Ident(cname) = callee.as_ref() {
                if let Some(sd) = ctx.structs.get(cname) {
                    for (fname, a) in args {
                        if let Some(f) = sd.fields.iter().find(|f| &f.name == fname) {
                            check_expr_assign_compatibility(
                                ctx,
                                &f.ty,
                                a,
                                env,
                                &format!("{cname}.{fname}"),
                            )?;
                        } else {
                            infer_tc_expr(ctx, a, env)?;
                        }
                    }
                    return Ok(Type::Named(cname.clone()));
                }
            }
            infer_tc_expr(ctx, callee, env)?;
            for (_, a) in args {
                infer_tc_expr(ctx, a, env)?;
            }
            Ok(Type::Unknown)
        }
        Expr::List(xs) => {
            for x in xs {
                infer_tc_expr(ctx, x, env)?;
            }
            Ok(Type::Named("list".into()))
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                infer_tc_expr(ctx, k, env)?;
                infer_tc_expr(ctx, v, env)?;
            }
            Ok(Type::Named("map".into()))
        }
        Expr::IfElse { cond, then, els } => {
            infer_tc_expr(ctx, cond, env)?;
            let tt = infer_tc_expr(ctx, then, env)?;
            let et = infer_tc_expr(ctx, els, env)?;
            if tt == et {
                Ok(tt)
            } else {
                Ok(Type::Unknown)
            }
        }
        Expr::Index { obj, index } => {
            infer_tc_expr(ctx, obj, env)?;
            infer_tc_expr(ctx, index, env)?;
            Ok(Type::Unknown)
        }
        Expr::Slice { obj, lo, hi } => {
            let ot = infer_tc_expr(ctx, obj, env)?;
            if let Some(l) = lo {
                infer_tc_expr(ctx, l, env)?;
            }
            if let Some(h) = hi {
                infer_tc_expr(ctx, h, env)?;
            }
            match ot {
                Type::Named(ref s) if s == "str" => Ok(Type::Named("str".into())),
                Type::Named(ref s) if s == "list" => Ok(Type::Named("list".into())),
                Type::Slice(el) | Type::Array(el, _) => Ok(Type::Slice(el)),
                _ => Ok(Type::Unknown),
            }
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            infer_tc_expr(ctx, iter, env)?;
            infer_tc_expr(ctx, elem, env)?;
            if let Some(c) = cond {
                infer_tc_expr(ctx, c, env)?;
            }
            Ok(Type::Named("list".into()))
        }
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs {
                infer_tc_expr(ctx, a, env)?;
            }
            Ok(Type::Unknown)
        }
        Expr::Lambda { .. } => Ok(Type::Unknown),
        Expr::Closure { captures, .. } => {
            for c in captures {
                infer_tc_expr(ctx, c, env)?;
            }
            Ok(Type::Unknown)
        }
        Expr::Range { lo, hi } => {
            infer_tc_expr(ctx, lo, env)?;
            infer_tc_expr(ctx, hi, env)?;
            Ok(Type::Unknown)
        }
        Expr::TypeApp { callee, .. } => infer_tc_expr(ctx, callee, env),
    }
}

// ---------------------------------------------------------------------------
// 3. Enum lowering (post-imports, post-mono, post-typecheck)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct LoweredEnumInfo {
    def: EnumDef,
    has_payload: bool,
    max_arity: usize,
}

pub fn lower_enums(prog: &mut Program) -> Result<(), String> {
    let mut enums: HashMap<String, LoweredEnumInfo> = HashMap::new();
    for it in prog.iter() {
        if let Item::Enum(ed) = it {
            if !ed.type_params.is_empty() {
                return Err(format!(
                    "generic enum '{}' was not monomorphized before lowering",
                    ed.name
                ));
            }
            let has_payload = ed.variants.iter().any(|v| !v.fields.is_empty());
            let max_arity = ed.variants.iter().map(|v| v.fields.len()).max().unwrap_or(0);
            if enums
                .insert(
                    ed.name.clone(),
                    LoweredEnumInfo {
                        def: ed.clone(),
                        has_payload,
                        max_arity,
                    },
                )
                .is_some()
            {
                return Err(format!("enum '{}' declared twice", ed.name));
            }
        }
    }

    // Rewrite every expression and `#enum_is` check across all items.
    for it in prog.iter_mut() {
        lower_item_enums(it, &enums)?;
    }

    // Replace `Item::Enum` with either nothing (unit enum) or backing `Item::Struct` (tagged).
    let mut out = Vec::with_capacity(prog.len());
    for it in prog.drain(..) {
        match it {
            Item::Enum(ed) => {
                if let Some(info) = enums.get(&ed.name) {
                    if info.has_payload {
                        out.push(Item::Struct(build_tagged_enum_struct(
                            &ed,
                            info.max_arity,
                        )));
                    }
                }
            }
            other => out.push(other),
        }
    }
    *prog = out;
    Ok(())
}

fn build_tagged_enum_struct(ed: &EnumDef, max_arity: usize) -> StructDef {
    let mut fields = Vec::with_capacity(1 + max_arity);
    fields.push(Field {
        name: "_tag".into(),
        ty: Type::Named("str".into()),
        is_volatile: false,
        bit_width: None,
        default: None,
    });
    for i in 0..max_arity {
        fields.push(Field {
            name: format!("_{i}"),
            ty: Type::Dynamic,
            is_volatile: false,
            bit_width: None,
            default: None,
        });
    }
    let mut eq_body = vec![
        Stmt::If {
            cond: Expr::Binary {
                op: BinOp::Ne,
                lhs: Box::new(Expr::Call {
                    callee: Box::new(Expr::Ident("type".into())),
                    args: vec![Expr::Ident("other".into())],
                }),
                rhs: Box::new(Expr::Str(std::sync::Arc::new("struct".into()))),
            },
            then: vec![Stmt::Return(Some(Expr::Bool(false)))],
            elifs: Vec::new(),
            els: None,
        },
        Stmt::Let {
            name: "#enum_eq_ok".into(),
            mutable: true,
            ty: Type::Unknown,
            value: Expr::Bool(false),
        },
    ];
    let mut try_body = vec![Stmt::If {
        cond: Expr::Binary {
            op: BinOp::Eq,
            lhs: Box::new(Expr::Field {
                obj: Box::new(Expr::SelfExpr),
                name: "_tag".into(),
            }),
            rhs: Box::new(Expr::Field {
                obj: Box::new(Expr::Ident("other".into())),
                name: "_tag".into(),
            }),
        },
        then: {
            let mut inner = Vec::new();
            let mut cur_then = vec![Stmt::Assign {
                target: Expr::Ident("#enum_eq_ok".into()),
                value: Expr::Bool(true),
            }];
            for i in (0..max_arity).rev() {
                let fname = format!("_{i}");
                cur_then = vec![Stmt::If {
                    cond: Expr::Binary {
                        op: BinOp::Eq,
                        lhs: Box::new(Expr::Field {
                            obj: Box::new(Expr::SelfExpr),
                            name: fname.clone(),
                        }),
                        rhs: Box::new(Expr::Field {
                            obj: Box::new(Expr::Ident("other".into())),
                            name: fname,
                        }),
                    },
                    then: cur_then,
                    elifs: Vec::new(),
                    els: None,
                }];
            }
            inner.extend(cur_then);
            inner
        },
        elifs: Vec::new(),
        els: None,
    }];
    eq_body.push(Stmt::Try {
        body: std::mem::take(&mut try_body),
        catch_var: "#enum_eq_err".into(),
        catch_body: vec![Stmt::Assign {
            target: Expr::Ident("#enum_eq_ok".into()),
            value: Expr::Bool(false),
        }],
    });
    eq_body.push(Stmt::Return(Some(Expr::Ident("#enum_eq_ok".into()))));
    let eq_fn = FnDef {
        name: "__eq__".into(),
        type_params: Vec::new(),
        params: vec![
            Param {
                name: "self".into(),
                ty: Type::Named("Self".into()),
                default: None,
                is_restrict: false,
                is_rest: false,
            },
            Param {
                name: "other".into(),
                ty: Type::Dynamic,
                default: None,
                is_restrict: false,
                is_rest: false,
            },
        ],
        ret: Type::Named("bool".into()),
        body: eq_body,
        exported: false,
        is_pub: ed.is_pub,
        is_method: true,
        is_unsafe: false,
        fallible: false,
        attrs: Vec::new(),
        abi: None,
        is_async: false,
        line: 0,
    };
    StructDef {
        name: ed.name.clone(),
        type_params: Vec::new(),
        trait_name: None,
        target_type_args: Vec::new(),
        fields,
        methods: vec![eq_fn],
        is_pub: ed.is_pub,
        repr_c: false,
        packed: false,
        align: None,
        is_union: false,
        attrs: Vec::new(),
    }
}

fn collect_enum_is_variants(e: &Expr, out: &mut Vec<(String, String)>, mixed: &mut bool) {
    match e {
        Expr::Call { callee, args }
            if matches!(callee.as_ref(), Expr::Ident(s) if s == "#enum_is") && args.len() == 3 =>
        {
            if let (Expr::Ident(en), Expr::Str(vn)) = (&args[1], &args[2]) {
                out.push((en.clone(), vn.text().into_owned()));
            } else {
                *mixed = true;
            }
        }
        Expr::Binary {
            op: BinOp::Or,
            lhs,
            rhs,
        } => {
            collect_enum_is_variants(lhs, out, mixed);
            collect_enum_is_variants(rhs, out, mixed);
        }
        _ => *mixed = true,
    }
}

fn collect_match_chain(
    stmt: &Stmt,
    pairs: &mut Vec<(String, String)>,
    mixed: &mut bool,
    saw_default: &mut bool,
) {
    let Stmt::If {
        cond,
        then,
        elifs,
        els,
    } = stmt
    else {
        return;
    };
    if matches!(cond, Expr::Bool(true))
        && elifs.is_empty()
        && els.is_none()
        && then.len() == 1
        && matches!(&then[0], Stmt::If { .. })
    {
        collect_match_chain(&then[0], pairs, mixed, saw_default);
        return;
    }
    let mut c_pairs = Vec::new();
    let mut c_mixed = false;
    collect_enum_is_variants(cond, &mut c_pairs, &mut c_mixed);
    // Check if `then` is a guarded arm emitted by `lower_match_chain` (`let ...; if guard { ... } else { next }`).
    let is_guarded_arm = then
        .last()
        .is_some_and(|s| matches!(s, Stmt::If { els: Some(eb), .. } if eb.len() == 1 && has_enum_is_stmt(&eb[0])));
    if !is_guarded_arm {
        pairs.extend(c_pairs);
        *mixed |= c_mixed;
    } else if let Some(Stmt::If { els: Some(eb), .. }) = then.last() {
        collect_match_chain(&eb[0], pairs, mixed, saw_default);
    }
    for (c, _) in elifs {
        collect_enum_is_variants(c, pairs, mixed);
    }
    if let Some(eb) = els {
        if eb.len() == 1 && has_enum_is_stmt(&eb[0]) {
            collect_match_chain(&eb[0], pairs, mixed, saw_default);
        } else {
            *saw_default = true;
        }
    }
}

fn has_enum_is_stmt(s: &Stmt) -> bool {
    match s {
        Stmt::If { cond, then, .. } => {
            let mut pairs = Vec::new();
            let mut mixed = false;
            collect_enum_is_variants(cond, &mut pairs, &mut mixed);
            !pairs.is_empty()
                || (matches!(cond, Expr::Bool(true))
                    && then.len() == 1
                    && has_enum_is_stmt(&then[0]))
        }
        _ => false,
    }
}

fn check_match_exhaustiveness(
    stmt: &Stmt,
    enums: &HashMap<String, LoweredEnumInfo>,
) -> Result<(), String> {
    let mut pairs = Vec::new();
    let mut mixed = false;
    let mut saw_default = false;
    collect_match_chain(stmt, &mut pairs, &mut mixed, &mut saw_default);
    if saw_default || mixed || pairs.is_empty() {
        return Ok(());
    }
    let first_en = &pairs[0].0;
    if pairs.iter().any(|(en, _)| en != first_en) {
        return Ok(());
    }
    if let Some(info) = enums.get(first_en) {
        let covered: HashSet<&str> = pairs.iter().map(|(_, vn)| vn.as_str()).collect();
        let missing: Vec<&str> = info
            .def
            .variants
            .iter()
            .filter(|v| !covered.contains(v.name.as_str()))
            .map(|v| v.name.as_str())
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "non-exhaustive match on enum {}: missing variant(s) {}",
                first_en,
                missing.join(", ")
            ));
        }
    }
    Ok(())
}

fn lower_item_enums(it: &mut Item, enums: &HashMap<String, LoweredEnumInfo>) -> Result<(), String> {
    match it {
        Item::Fn(f) => {
            for p in &mut f.params {
                if let Some(d) = &mut p.default {
                    lower_expr_enums(d, enums)?;
                }
            }
            lower_block_enums(&mut f.body, enums)?;
        }
        Item::Struct(s) => {
            for m in &mut s.methods {
                for p in &mut m.params {
                    if let Some(d) = &mut p.default {
                        lower_expr_enums(d, enums)?;
                    }
                }
                lower_block_enums(&mut m.body, enums)?;
            }
        }
        Item::Trait(t) => {
            for m in &mut t.methods {
                if let Some(d) = &mut m.default_body {
                    lower_block_enums(d, enums)?;
                }
            }
        }
        Item::Const { value, .. } | Item::Static { value, .. } => {
            lower_expr_enums(value, enums)?;
        }
        Item::Stmt(s) => lower_stmt_enums(s, enums, true)?,
        Item::Enum(_) | Item::TypeAlias { .. } | Item::ExternBlock(_) | Item::Import(_) => {}
    }
    Ok(())
}

fn lower_block_enums(
    body: &mut [Stmt],
    enums: &HashMap<String, LoweredEnumInfo>,
) -> Result<(), String> {
    for s in body.iter_mut() {
        lower_stmt_enums(s, enums, true)?;
    }
    Ok(())
}

fn lower_stmt_enums(
    s: &mut Stmt,
    enums: &HashMap<String, LoweredEnumInfo>,
    check_exhaust: bool,
) -> Result<(), String> {
    if check_exhaust && has_enum_is_stmt(s) {
        check_match_exhaustiveness(s, enums)?;
    }
    let is_chain_root = has_enum_is_stmt(s);
    match s {
        Stmt::Let { value, .. } => lower_expr_enums(value, enums)?,
        Stmt::Assign { target, value } | Stmt::DerefAssign { ptr: target, value } => {
            lower_expr_enums(target, enums)?;
            lower_expr_enums(value, enums)?;
        }
        Stmt::ExprStmt(e) | Stmt::Raise(e) | Stmt::Return(Some(e)) | Stmt::Yield(Some(e)) => {
            lower_expr_enums(e, enums)?;
        }
        Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            let is_wrapped_chain = matches!(cond, Expr::Bool(true))
                && elifs.is_empty()
                && els.is_none()
                && then.len() == 1
                && has_enum_is_stmt(&then[0]);
            lower_expr_enums(cond, enums)?;
            if is_wrapped_chain {
                lower_stmt_enums(&mut then[0], enums, false)?;
            } else {
                let is_guarded_arm = is_chain_root
                    && then.last().is_some_and(|st| matches!(st, Stmt::If { els: Some(eb), .. } if eb.len() == 1 && has_enum_is_stmt(&eb[0])));
                let tlen = then.len();
                for (idx, st) in then.iter_mut().enumerate() {
                    if is_guarded_arm && idx + 1 == tlen {
                        if let Stmt::If {
                            cond: gc,
                            then: gt,
                            elifs: ge,
                            els: Some(gb),
                        } = st
                        {
                            lower_expr_enums(gc, enums)?;
                            lower_block_enums(gt, enums)?;
                            for (c, b) in ge.iter_mut() {
                                lower_expr_enums(c, enums)?;
                                lower_block_enums(b, enums)?;
                            }
                            if gb.len() == 1 && has_enum_is_stmt(&gb[0]) {
                                lower_stmt_enums(&mut gb[0], enums, false)?;
                            } else {
                                lower_block_enums(gb, enums)?;
                            }
                            continue;
                        }
                    }
                    lower_stmt_enums(st, enums, true)?;
                }
            }
            for (c, b) in elifs.iter_mut() {
                lower_expr_enums(c, enums)?;
                lower_block_enums(b, enums)?;
            }
            if let Some(b) = els {
                if is_chain_root && b.len() == 1 && has_enum_is_stmt(&b[0]) {
                    lower_stmt_enums(&mut b[0], enums, false)?;
                } else {
                    lower_block_enums(b, enums)?;
                }
            }
        }
        Stmt::While { cond, body } => {
            lower_expr_enums(cond, enums)?;
            lower_block_enums(body, enums)?;
        }
        Stmt::For { iter, body, .. } => {
            lower_expr_enums(iter, enums)?;
            lower_block_enums(body, enums)?;
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            lower_block_enums(body, enums)?;
            lower_block_enums(catch_body, enums)?;
        }
        Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => lower_block_enums(b, enums)?,
    }
    Ok(())
}

fn lower_expr_enums(e: &mut Expr, enums: &HashMap<String, LoweredEnumInfo>) -> Result<(), String> {
    if let Expr::Call { callee, args } = e {
        if matches!(callee.as_ref(), Expr::Ident(s) if s == "#enum_is") && args.len() == 3 {
            let mut subj = args[0].clone();
            lower_expr_enums(&mut subj, enums)?;
            let Expr::Ident(en) = &args[1] else {
                return Err("invalid enum pattern target".into());
            };
            let Expr::Str(vn) = &args[2] else {
                return Err("invalid enum variant pattern".into());
            };
            let info = enums
                .get(en)
                .ok_or_else(|| format!("unknown enum '{en}'"))?;
            if !info.def.variants.iter().any(|v| **vn == *v.name) {
                return Err(format!("{en} has no variant {vn}"));
            }
            let tag_str = Expr::Str(std::sync::Arc::new(format!("{en}.{vn}").into()));
            *e = if info.has_payload {
                Expr::Binary {
                    op: BinOp::Eq,
                    lhs: Box::new(Expr::Field {
                        obj: Box::new(subj),
                        name: "_tag".into(),
                    }),
                    rhs: Box::new(tag_str),
                }
            } else {
                Expr::Binary {
                    op: BinOp::Eq,
                    lhs: Box::new(subj),
                    rhs: Box::new(tag_str),
                }
            };
            return Ok(());
        }
    }

    if let Expr::Method { obj, name, args } = e {
        if let Expr::Ident(en) = obj.as_ref() {
            if let Some(info) = enums.get(en).cloned() {
                for a in args.iter_mut() {
                    lower_expr_enums(a, enums)?;
                }
                let v = info
                    .def
                    .variants
                    .iter()
                    .find(|v| v.name == *name)
                    .ok_or_else(|| format!("{en} has no variant {name}"))?;
                if !info.has_payload {
                    return Err(format!("enum variant {en}.{name} takes no payload arguments"));
                }
                if args.len() != v.fields.len() {
                    return Err(format!(
                        "{en}.{name} expects {} payload argument(s), got {}",
                        v.fields.len(),
                        args.len()
                    ));
                }
                let mut full_args = Vec::with_capacity(1 + info.max_arity);
                full_args.push(Expr::Str(std::sync::Arc::new(format!("{en}.{name}").into())));
                full_args.append(args);
                while full_args.len() < 1 + info.max_arity {
                    full_args.push(Expr::Nil);
                }
                *e = Expr::Call {
                    callee: Box::new(Expr::Ident(en.clone())),
                    args: full_args,
                };
                return Ok(());
            }
        }
    }

    if let Expr::Field { obj, name } = e {
        if let Expr::Ident(en) = obj.as_ref() {
            if let Some(info) = enums.get(en) {
                let v = info
                    .def
                    .variants
                    .iter()
                    .find(|v| v.name == *name)
                    .ok_or_else(|| format!("{en} has no variant {name}"))?;
                if !info.has_payload {
                    *e = Expr::Str(std::sync::Arc::new(format!("{en}.{name}").into()));
                    return Ok(());
                }
                if !v.fields.is_empty() {
                    return Err(format!(
                        "{en}.{name} requires {} payload argument(s)",
                        v.fields.len()
                    ));
                }
                let mut full_args = Vec::with_capacity(1 + info.max_arity);
                full_args.push(Expr::Str(std::sync::Arc::new(format!("{en}.{name}").into())));
                while full_args.len() < 1 + info.max_arity {
                    full_args.push(Expr::Nil);
                }
                *e = Expr::Call {
                    callee: Box::new(Expr::Ident(en.clone())),
                    args: full_args,
                };
                return Ok(());
            }
        }
    }

    match e {
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Await(expr)
        | Expr::Cast { expr, .. }
        | Expr::TypeApp { callee: expr, .. } => lower_expr_enums(expr, enums)?,
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs {
                lower_expr_enums(a, enums)?;
            }
        }
        Expr::Binary { lhs, rhs, .. } | Expr::Range { lo: lhs, hi: rhs } => {
            lower_expr_enums(lhs, enums)?;
            lower_expr_enums(rhs, enums)?;
        }
        Expr::Call { callee, args } => {
            lower_expr_enums(callee, enums)?;
            for a in args {
                lower_expr_enums(a, enums)?;
            }
        }
        Expr::NamedCall { callee, args } => {
            lower_expr_enums(callee, enums)?;
            for (_, a) in args {
                lower_expr_enums(a, enums)?;
            }
        }
        Expr::Method { obj, args, .. } => {
            lower_expr_enums(obj, enums)?;
            for a in args {
                lower_expr_enums(a, enums)?;
            }
        }
        Expr::Field { obj, .. } => lower_expr_enums(obj, enums)?,
        Expr::Index { obj, index } => {
            lower_expr_enums(obj, enums)?;
            lower_expr_enums(index, enums)?;
        }
        Expr::Slice { obj, lo, hi } => {
            lower_expr_enums(obj, enums)?;
            if let Some(l) = lo {
                lower_expr_enums(l, enums)?;
            }
            if let Some(h) = hi {
                lower_expr_enums(h, enums)?;
            }
        }
        Expr::List(xs) => {
            for x in xs {
                lower_expr_enums(x, enums)?;
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                lower_expr_enums(k, enums)?;
                lower_expr_enums(v, enums)?;
            }
        }
        Expr::IfElse { cond, then, els } => {
            lower_expr_enums(cond, enums)?;
            lower_expr_enums(then, enums)?;
            lower_expr_enums(els, enums)?;
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            lower_expr_enums(elem, enums)?;
            lower_expr_enums(iter, enums)?;
            if let Some(c) = cond {
                lower_expr_enums(c, enums)?;
            }
        }
        Expr::Lambda { body, .. } => lower_block_enums(body, enums)?,
        Expr::Closure { captures, .. } => {
            for c in captures {
                lower_expr_enums(c, enums)?;
            }
        }
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(pe) = p {
                    lower_expr_enums(pe, enums)?;
                }
            }
        }
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Str(_)
        | Expr::ByteStr(_)
        | Expr::Utf16Str(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Zeroed
        | Expr::Ident(_)
        | Expr::SelfExpr
        | Expr::SizeOf(_)
        | Expr::AlignOf(_)
        | Expr::OffsetOf { .. } => {}
    }
    Ok(())
}
