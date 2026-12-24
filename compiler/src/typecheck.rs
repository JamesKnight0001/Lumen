//! Type alias expansion, gradual static type checking, and enum lowering.
//!
//! Pipeline order in `lib.rs`:
//! 1. `expand_type_aliases` (after `imports::resolve_program`, before `mono`)
//! 2. `mono::monomorphize_program` + `dedupe_fns`
//! 3. `check_program` (gradual static checks on annotated bindings, params, returns, consts)
//! 4. `lower_enums` (lowers unit enums -> strings, tagged enums -> backing structs + `__eq__`)

use crate::ast::*;
use std::collections::{HashMap, HashSet};

mod check;
pub(crate) mod contracts;

pub use check::check_program;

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
