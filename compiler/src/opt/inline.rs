//! Inlining small functions.

use super::*;

pub(super) struct Inlinable {
    pub(super) params: Vec<String>,
    pub(super) body: Expr,
}

/// Whether a parameter or the result has a type that changes what an operator
/// means, such as `u64`. Substituting an argument for the parameter would drop
/// that type, and `/`, `%`, `>>` and `<` would become signed.
fn signature_has_width(f: &FnDef) -> bool {
    f.params.iter().map(|p| &p.ty).chain([&f.ret]).any(|ty| {
        matches!(ty, Type::Named(t) if matches!(
            t.as_str(),
            "u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16" | "i32" | "f32"
        ))
    })
}

/// Whether evaluating `e` can never report an error. An inlined body has no
/// line and no stack frame of its own, so a fault in it would be reported at
/// the caller. `params` are the only names that are known to exist here.
fn cannot_fault(e: &Expr, params: &[String]) -> bool {
    match e {
        Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Nil => true,
        Expr::Ident(n) => params.contains(n),
        Expr::Unary { op: UnOp::Not, expr } => cannot_fault(expr, params),
        Expr::Binary { op: BinOp::And | BinOp::Or, lhs, rhs } => {
            cannot_fault(lhs, params) && cannot_fault(rhs, params)
        }
        Expr::IfElse { cond, then, els } => [cond, then, els].into_iter().all(|x| cannot_fault(x, params)),
        Expr::List(xs) => xs.iter().all(|x| cannot_fault(x, params)),
        _ => false,
    }
}

pub(super) fn inline_program(prog: &mut Program) -> bool {
    let mut boxed_cands: HashMap<String, Inlinable> = HashMap::new();
    let mut native_cands: HashMap<String, Inlinable> = HashMap::new();
    for item in prog.iter() {
        if let Item::Fn(f) = item {
            if f.is_method {
                continue;
            }
            let code: Vec<&Stmt> = f
                .body
                .iter()
                .filter(|s| !matches!(s, Stmt::SrcLine(_)))
                .collect();
            if let [Stmt::Return(Some(e))] = code.as_slice() {
                if expr_calls(e, &f.name) || signature_has_width(f) {
                    continue;
                }
                let params: Vec<String> = f.params.iter().map(|p| p.name.clone()).collect();
                let inl = Inlinable {
                    params,
                    body: e.clone(),
                };
                if f.has_attr("nogc") && f.has_attr("inline") && f.abi.is_none() {
                    native_cands.insert(f.name.clone(), inl);
                } else if !is_native_unboxed_fn(f) && (f.has_attr("inline") || cannot_fault(&inl.body, &inl.params)) {
                    boxed_cands.insert(f.name.clone(), inl);
                }
            }
        }
    }
    if boxed_cands.is_empty() && native_cands.is_empty() {
        return false;
    }

    // Per-round expansion cap passed explicitly rather than via global atomics.
    let mut budget = 512usize;
    let mut alpha = 0usize;
    let mut any_changed = false;
    for _ in 0..5 {
        let mut changed = false;
        for item in prog.iter_mut() {
            match item {
                Item::Fn(f) => {
                    let cands = if f.has_attr("nogc") {
                        &native_cands
                    } else if is_native_unboxed_fn(f) {
                        continue;
                    } else {
                        &boxed_cands
                    };
                    if cands.is_empty() {
                        continue;
                    }
                    for s in f.body.iter_mut() {
                        inline_stmt(s, cands, &mut changed, &mut budget, &mut alpha);
                    }
                }
                Item::Struct(s) => {
                    for m in s.methods.iter_mut() {
                        let cands = if m.has_attr("nogc") {
                            &native_cands
                        } else if is_native_unboxed_fn(m) || s.repr_c {
                            continue;
                        } else {
                            &boxed_cands
                        };
                        if cands.is_empty() {
                            continue;
                        }
                        for st in m.body.iter_mut() {
                            inline_stmt(st, cands, &mut changed, &mut budget, &mut alpha);
                        }
                    }
                }
                Item::Stmt(s) if !boxed_cands.is_empty() => {
                    inline_stmt(s, &boxed_cands, &mut changed, &mut budget, &mut alpha);
                }
                _ => {}
            }
        }
        if !changed {
            break;
        }
        any_changed = true;
    }
    any_changed
}

pub(super) fn expr_calls(e: &Expr, name: &str) -> bool {
    let mut found = false;
    walk_expr(e, &mut |x| {
        if let Expr::Call { callee, .. } = x {
            if matches!(&**callee, Expr::Ident(n) if n == name) {
                found = true;
            }
        }
    });
    found
}

pub(super) fn pure_arg(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Str(_) | Expr::Nil | Expr::Ident(_)
    )
}

pub(super) fn inline_stmt(
    s: &mut Stmt,
    cands: &HashMap<String, Inlinable>,
    changed: &mut bool,
    budget: &mut usize,
    alpha: &mut usize,
) {
    match s {
        Stmt::Let { value, .. } | Stmt::ExprStmt(value) | Stmt::Return(Some(value)) => {
            inline_expr(value, cands, changed, budget, alpha)
        }
        Stmt::Assign { target, value } => {
            inline_expr(target, cands, changed, budget, alpha);
            inline_expr(value, cands, changed, budget, alpha);
        }
        Stmt::DerefAssign { ptr, value } => {
            inline_expr(ptr, cands, changed, budget, alpha);
            inline_expr(value, cands, changed, budget, alpha);
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            inline_expr(cond, cands, changed, budget, alpha);
            for st in then.iter_mut() {
                inline_stmt(st, cands, changed, budget, alpha);
            }
            for (c, b) in elifs.iter_mut() {
                inline_expr(c, cands, changed, budget, alpha);
                for st in b.iter_mut() {
                    inline_stmt(st, cands, changed, budget, alpha);
                }
            }
            if let Some(b) = els {
                for st in b.iter_mut() {
                    inline_stmt(st, cands, changed, budget, alpha);
                }
            }
        }
        Stmt::While { cond, body } => {
            inline_expr(cond, cands, changed, budget, alpha);
            for st in body.iter_mut() {
                inline_stmt(st, cands, changed, budget, alpha);
            }
        }
        Stmt::For { iter, body, .. } => {
            inline_expr(iter, cands, changed, budget, alpha);
            for st in body.iter_mut() {
                inline_stmt(st, cands, changed, budget, alpha);
            }
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            for st in body.iter_mut() {
                inline_stmt(st, cands, changed, budget, alpha);
            }
        }
        _ => {}
    }
}

pub(super) fn inline_expr(
    e: &mut Expr,
    cands: &HashMap<String, Inlinable>,
    changed: &mut bool,
    budget: &mut usize,
    alpha: &mut usize,
) {
    if *budget == 0 {
        return;
    }
    match e {
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Cast { expr, .. } => inline_expr(expr, cands, changed, budget, alpha),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs.iter_mut() {
                inline_expr(a, cands, changed, budget, alpha);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            inline_expr(lhs, cands, changed, budget, alpha);
            inline_expr(rhs, cands, changed, budget, alpha);
        }
        Expr::Call { callee, args } => {
            inline_expr(callee, cands, changed, budget, alpha);
            for a in args.iter_mut() {
                inline_expr(a, cands, changed, budget, alpha);
            }
        }
        Expr::NamedCall { callee, args } => {
            inline_expr(callee, cands, changed, budget, alpha);
            for (_, a) in args.iter_mut() {
                inline_expr(a, cands, changed, budget, alpha);
            }
        }
        Expr::Method { obj, args, .. } => {
            inline_expr(obj, cands, changed, budget, alpha);
            for a in args.iter_mut() {
                inline_expr(a, cands, changed, budget, alpha);
            }
        }
        Expr::Field { obj, .. } => inline_expr(obj, cands, changed, budget, alpha),
        Expr::Index { obj, index } => {
            inline_expr(obj, cands, changed, budget, alpha);
            inline_expr(index, cands, changed, budget, alpha);
        }
        Expr::IfElse { cond, then, els } => {
            inline_expr(cond, cands, changed, budget, alpha);
            inline_expr(then, cands, changed, budget, alpha);
            inline_expr(els, cands, changed, budget, alpha);
        }
        Expr::List(xs) => {
            for x in xs.iter_mut() {
                inline_expr(x, cands, changed, budget, alpha);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs.iter_mut() {
                inline_expr(k, cands, changed, budget, alpha);
                inline_expr(v, cands, changed, budget, alpha);
            }
        }
        Expr::Range { lo, hi } => {
            inline_expr(lo, cands, changed, budget, alpha);
            inline_expr(hi, cands, changed, budget, alpha);
        }
        Expr::Slice { obj, lo, hi } => {
            inline_expr(obj, cands, changed, budget, alpha);
            if let Some(lo) = lo {
                inline_expr(lo, cands, changed, budget, alpha);
            }
            if let Some(hi) = hi {
                inline_expr(hi, cands, changed, budget, alpha);
            }
        }
        Expr::FStr(parts) => {
            for p in parts.iter_mut() {
                if let FStrPart::Expr(pe) = p {
                    inline_expr(pe, cands, changed, budget, alpha);
                }
            }
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            inline_expr(elem, cands, changed, budget, alpha);
            inline_expr(iter, cands, changed, budget, alpha);
            if let Some(c) = cond {
                inline_expr(c, cands, changed, budget, alpha);
            }
        }
        _ => {}
    }

    if let Expr::Call { callee, args } = e {
        if let Expr::Ident(name) = &**callee {
            if let Some(c) = cands.get(name) {
                if c.params.len() == args.len() && args.iter().all(pure_arg) {
                    let map: HashMap<&str, &Expr> = c
                        .params
                        .iter()
                        .map(|p| p.as_str())
                        .zip(args.iter())
                        .collect();
                    let mut inlined = c.body.clone();
                    subst_params(&mut inlined, &map, alpha);
                    *e = inlined;
                    *changed = true;
                    *budget = budget.saturating_sub(1);
                }
            }
        }
    }
}

pub(super) fn mentions_ident(e: &Expr, name: &str) -> bool {
    let mut found = false;
    walk_expr(e, &mut |x| {
        if matches!(x, Expr::Ident(n) if n == name) {
            found = true;
        }
    });
    found
}

/// Rename occurrences of a comprehension binder inside its element/condition,
/// stopping at a nested comprehension that rebinds the same name.
pub(crate) fn rename_binder(e: &mut Expr, from: &str, to: &str) {
    match e {
        Expr::Ident(n) => {
            if n == from {
                *n = to.to_string();
            }
        }
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Cast { expr, .. } => rename_binder(expr, from, to),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs {
                rename_binder(a, from, to);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            rename_binder(lhs, from, to);
            rename_binder(rhs, from, to);
        }
        Expr::Call { callee, args } => {
            rename_binder(callee, from, to);
            for a in args {
                rename_binder(a, from, to);
            }
        }
        Expr::NamedCall { callee, args } => {
            rename_binder(callee, from, to);
            for (_, a) in args {
                rename_binder(a, from, to);
            }
        }
        Expr::Method { obj, args, .. } => {
            rename_binder(obj, from, to);
            for a in args {
                rename_binder(a, from, to);
            }
        }
        Expr::Field { obj, .. } => rename_binder(obj, from, to),
        Expr::Index { obj, index } => {
            rename_binder(obj, from, to);
            rename_binder(index, from, to);
        }
        Expr::Slice { obj, lo, hi } => {
            rename_binder(obj, from, to);
            if let Some(x) = lo {
                rename_binder(x, from, to);
            }
            if let Some(x) = hi {
                rename_binder(x, from, to);
            }
        }
        Expr::IfElse { cond, then, els } => {
            rename_binder(cond, from, to);
            rename_binder(then, from, to);
            rename_binder(els, from, to);
        }
        Expr::List(xs) | Expr::Closure { captures: xs, .. } => {
            for x in xs {
                rename_binder(x, from, to);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                rename_binder(k, from, to);
                rename_binder(v, from, to);
            }
        }
        Expr::Range { lo, hi } => {
            rename_binder(lo, from, to);
            rename_binder(hi, from, to);
        }
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(pe) = p {
                    rename_binder(pe, from, to);
                }
            }
        }
        Expr::ListComp {
            elem,
            var,
            iter,
            cond,
        } => {
            rename_binder(iter, from, to);
            // A nested binder of the same name shadows `from` in elem/cond.
            if var != from {
                rename_binder(elem, from, to);
                if let Some(c) = cond {
                    rename_binder(c, from, to);
                }
            }
        }
        _ => {}
    }
}

pub(super) fn subst_params(e: &mut Expr, map: &HashMap<&str, &Expr>, alpha: &mut usize) {
    match e {
        Expr::Ident(n) => {
            if let Some(replacement) = map.get(n.as_str()) {
                *e = (*replacement).clone();
            }
        }
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Cast { expr, .. } => subst_params(expr, map, alpha),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs.iter_mut() {
                subst_params(a, map, alpha);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            subst_params(lhs, map, alpha);
            subst_params(rhs, map, alpha);
        }
        Expr::Call { callee, args } => {
            subst_params(callee, map, alpha);
            for a in args.iter_mut() {
                subst_params(a, map, alpha);
            }
        }
        Expr::NamedCall { callee, args } => {
            subst_params(callee, map, alpha);
            for (_, a) in args.iter_mut() {
                subst_params(a, map, alpha);
            }
        }
        Expr::Method { obj, args, .. } => {
            subst_params(obj, map, alpha);
            for a in args.iter_mut() {
                subst_params(a, map, alpha);
            }
        }
        Expr::Field { obj, .. } => subst_params(obj, map, alpha),
        Expr::Index { obj, index } => {
            subst_params(obj, map, alpha);
            subst_params(index, map, alpha);
        }
        Expr::IfElse { cond, then, els } => {
            subst_params(cond, map, alpha);
            subst_params(then, map, alpha);
            subst_params(els, map, alpha);
        }
        Expr::List(xs) => {
            for x in xs.iter_mut() {
                subst_params(x, map, alpha);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs.iter_mut() {
                subst_params(k, map, alpha);
                subst_params(v, map, alpha);
            }
        }
        Expr::Range { lo, hi } => {
            subst_params(lo, map, alpha);
            subst_params(hi, map, alpha);
        }
        Expr::Slice { obj, lo, hi } => {
            subst_params(obj, map, alpha);
            if let Some(lo) = lo {
                subst_params(lo, map, alpha);
            }
            if let Some(hi) = hi {
                subst_params(hi, map, alpha);
            }
        }
        Expr::FStr(parts) => {
            for p in parts.iter_mut() {
                if let FStrPart::Expr(pe) = p {
                    subst_params(pe, map, alpha);
                }
            }
        }
        Expr::ListComp {
            elem,
            var,
            iter,
            cond,
        } => {
            // The iterable is outside the binder's scope.
            subst_params(iter, map, alpha);
            // A replacement atom whose name equals the binder would be captured
            // by the comprehension. Alpha-rename the binder first (the fresh
            // name starts with '#' so it is unspellable in source).
            let mut binder = var.clone();
            if map
                .values()
                .any(|repl| mentions_ident(repl, binder.as_str()))
            {
                let n = *alpha;
                *alpha += 1;
                let fresh = format!("#inl{n}");
                rename_binder(elem, binder.as_str(), &fresh);
                if let Some(c) = cond {
                    rename_binder(c, binder.as_str(), &fresh);
                }
                *var = fresh.clone();
                binder = fresh;
            }
            let mut sub = map.clone();
            sub.remove(binder.as_str());
            subst_params(elem, &sub, alpha);
            if let Some(c) = cond {
                subst_params(c, &sub, alpha);
            }
        }
        // Lambdas are removed by lift before opt; Closure captures are atoms.
        Expr::Closure { captures, .. } => {
            for c in captures.iter_mut() {
                subst_params(c, map, alpha);
            }
        }
        _ => {}
    }
}
