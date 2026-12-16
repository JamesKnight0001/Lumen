//! AST optimizer for Lumen: small-function inlining, constant folding, dead-code
//! elimination, dead-SrcLine stripping, and a conservative common-subexpression
//! pass. Every transform must be semantics-preserving and produce the same
//! observable result under both backends, so folding mirrors interp's exact
//! arithmetic (48-bit wrap) and CSE only hoists provably side-effect-free atoms.

use crate::ast::*;

pub fn optimize_program(prog: &mut Program) {
    // Run the pass pipeline to a fixpoint: folds expose new inlines, inlines
    // expose new folds/const-prop/CSE/DCE. Each pass reports whether it mutated
    // the AST so convergence needs no O(AST) Debug-formatting snapshot.
    const MAX_ROUNDS: usize = 5;
    for _ in 0..MAX_ROUNDS {
        if !opt_round(prog) {
            break;
        }
    }
}

fn is_native_unboxed_fn(f: &FnDef) -> bool {
    f.has_attr("nogc") || f.has_attr("gpu") || f.has_attr("gpu_device") || f.abi.is_some()
}

fn opt_round(prog: &mut Program) -> bool {
    let mut changed = inline_program(prog);
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => {
                if const_prop_fn(f) {
                    changed = true;
                }
                if is_native_unboxed_fn(f) {
                    if opt_native_block(&mut f.body) {
                        changed = true;
                    }
                    if dce_block(&mut f.body) {
                        changed = true;
                    }
                    if strip_srclines_changed(&mut f.body) {
                        changed = true;
                    }
                    continue;
                }
                if opt_block(&mut f.body) {
                    changed = true;
                }
                if cse_function(f) {
                    changed = true;
                }
                if dce_block(&mut f.body) {
                    changed = true;
                }
                if strip_srclines_changed(&mut f.body) {
                    changed = true;
                }
            }
            Item::Struct(s) => {
                for m in s.methods.iter_mut() {
                    if const_prop_fn(m) {
                        changed = true;
                    }
                    if is_native_unboxed_fn(m) || s.repr_c {
                        if opt_native_block(&mut m.body) {
                            changed = true;
                        }
                        if dce_block(&mut m.body) {
                            changed = true;
                        }
                        if strip_srclines_changed(&mut m.body) {
                            changed = true;
                        }
                        continue;
                    }
                    if opt_block(&mut m.body) {
                        changed = true;
                    }
                    if cse_function(m) {
                        changed = true;
                    }
                    if dce_block(&mut m.body) {
                        changed = true;
                    }
                    if strip_srclines_changed(&mut m.body) {
                        changed = true;
                    }
                }
            }
            Item::Stmt(s) => {
                if opt_stmt(s) {
                    changed = true;
                }
            }
            Item::Const { .. }
            | Item::Static { .. }
            | Item::ExternBlock(_)
            | Item::Trait(_)
            | Item::Enum(_)
            | Item::TypeAlias { .. }
            | Item::Import(_) => {}
        }
    }

    let mut top: Vec<Stmt> = prog
        .iter()
        .filter_map(|it| {
            if let Item::Stmt(s) = it {
                Some(s.clone())
            } else {
                None
            }
        })
        .collect();
    if top.len() > 1 && dce_block(&mut top) {
        changed = true;

        // Rebuild the program instead of writing survivors back into the old
        // statement slots. The old loop left the slot count unchanged, so when
        // DCE removed a statement it duplicated the last survivor into every
        // trailing slot (LB-01: `let unused=42; print("A"); print("B")` -> A B B).
        let mut survivors = top.into_iter();
        let mut rebuilt = Vec::with_capacity(prog.len());
        for it in prog.drain(..) {
            match it {
                Item::Stmt(_) => {
                    if let Some(s) = survivors.next() {
                        rebuilt.push(Item::Stmt(s));
                    }
                }
                other => rebuilt.push(other),
            }
        }
        *prog = rebuilt;
    }

    if dce_functions(prog) {
        changed = true;
    }
    changed
}

struct Inlinable {
    params: Vec<String>,
    body: Expr,
}

fn inline_program(prog: &mut Program) -> bool {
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
                if expr_calls(e, &f.name) {
                    continue;
                }
                let params: Vec<String> = f.params.iter().map(|p| p.name.clone()).collect();
                let inl = Inlinable {
                    params,
                    body: e.clone(),
                };
                if f.has_attr("nogc") && f.has_attr("inline") && f.abi.is_none() {
                    native_cands.insert(f.name.clone(), inl);
                } else if !is_native_unboxed_fn(f) {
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

fn expr_calls(e: &Expr, name: &str) -> bool {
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

fn pure_arg(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Str(_) | Expr::Nil | Expr::Ident(_)
    )
}

fn inline_stmt(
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

fn inline_expr(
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

fn mentions_ident(e: &Expr, name: &str) -> bool {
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

fn subst_params(e: &mut Expr, map: &HashMap<&str, &Expr>, alpha: &mut usize) {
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

fn walk_expr(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    match e {
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Cast { expr, .. } => walk_expr(expr, f),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs {
                walk_expr(a, f);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            walk_expr(lhs, f);
            walk_expr(rhs, f);
        }
        Expr::Call { callee, args } => {
            walk_expr(callee, f);
            for a in args {
                walk_expr(a, f);
            }
        }
        Expr::NamedCall { callee, args } => {
            walk_expr(callee, f);
            for (_, a) in args {
                walk_expr(a, f);
            }
        }
        Expr::Method { obj, args, .. } => {
            walk_expr(obj, f);
            for a in args {
                walk_expr(a, f);
            }
        }
        Expr::Field { obj, .. } => walk_expr(obj, f),
        Expr::Index { obj, index } => {
            walk_expr(obj, f);
            walk_expr(index, f);
        }
        Expr::IfElse { cond, then, els } => {
            walk_expr(cond, f);
            walk_expr(then, f);
            walk_expr(els, f);
        }
        Expr::List(xs) | Expr::Closure { captures: xs, .. } => {
            for x in xs {
                walk_expr(x, f);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                walk_expr(k, f);
                walk_expr(v, f);
            }
        }
        Expr::Range { lo, hi } => {
            walk_expr(lo, f);
            walk_expr(hi, f);
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            walk_expr(iter, f);
            walk_expr(elem, f);
            if let Some(c) = cond {
                walk_expr(c, f);
            }
        }
        Expr::Slice { obj, lo, hi } => {
            walk_expr(obj, f);
            if let Some(lo) = lo {
                walk_expr(lo, f);
            }
            if let Some(hi) = hi {
                walk_expr(hi, f);
            }
        }
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(pe) = p {
                    walk_expr(pe, f);
                }
            }
        }
        _ => {}
    }
}

fn opt_block(body: &mut Vec<Stmt>) -> bool {
    let mut changed = false;
    let mut out: Vec<Stmt> = Vec::with_capacity(body.len());
    for mut s in body.drain(..) {
        if opt_stmt(&mut s) {
            changed = true;
        }
        match s {
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => match resolve_if(&cond, &elifs) {
                IfPick::Block(which) => {
                    let chosen = pick_block(which, then, elifs, els);
                    out.extend(chosen);
                    changed = true;
                }

                IfPick::Unknown => out.push(Stmt::If {
                    cond,
                    then,
                    elifs,
                    els,
                }),
            },
            Stmt::While { cond, body } => {
                if matches!(cond, Expr::Bool(false)) {
                    changed = true;
                } else {
                    out.push(Stmt::While { cond, body });
                }
            }
            other => out.push(other),
        }
    }
    *body = out;
    changed
}

// Track the line number of the first SrcLine in a block, for hoisting
// out of loops. Returns Some(n) if a SrcLine is found before any other
// statement; None if the block is empty or starts with a non-SrcLine stmt.
fn first_srcline(body: &[Stmt]) -> Option<u32> {
    if let Some(Stmt::SrcLine(n)) = body.first() {
        Some(*n)
    } else {
        None
    }
}

pub fn strip_srclines(body: &mut Vec<Stmt>) {
    strip_srclines_changed(body);
}

fn strip_srclines_changed(body: &mut Vec<Stmt>) -> bool {
    let mut changed = false;
    // Phase 1: recursively process nested blocks.
    // For loops, capture the first SrcLine before stripping, strip, remove
    // all SrcLines from the loop body, then schedule a hoist insert.
    let mut loop_hoists: Vec<(usize, u32)> = Vec::new();

    for (idx, s) in body.iter_mut().enumerate() {
        match s {
            Stmt::If {
                then, elifs, els, ..
            } => {
                if strip_srclines_changed(then) {
                    changed = true;
                }
                for (_, b) in elifs.iter_mut() {
                    if strip_srclines_changed(b) {
                        changed = true;
                    }
                }
                if let Some(b) = els {
                    if strip_srclines_changed(b) {
                        changed = true;
                    }
                }
            }
            // For loops: hoist the loop body's FIRST SrcLine out to before
            // the loop. This eliminates per-iteration SrcLine writes while
            // preserving fault attribution (the hoisted line is reported
            // for any fault inside the loop body).
            Stmt::While { body: loop_body, .. } | Stmt::For { body: loop_body, .. } => {
                let hoisted = first_srcline(loop_body);
                if strip_srclines_changed(loop_body) {
                    changed = true;
                }
                let before_len = loop_body.len();
                // Remove ALL SrcLines from the loop body.
                loop_body.retain(|s| !matches!(s, Stmt::SrcLine(_)));
                if loop_body.len() != before_len {
                    changed = true;
                }
                if let Some(n) = hoisted {
                    loop_hoists.push((idx, n));
                    changed = true;
                }
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                if strip_srclines_changed(body) {
                    changed = true;
                }
                if strip_srclines_changed(catch_body) {
                    changed = true;
                }
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                if strip_srclines_changed(body) {
                    changed = true;
                }
            }
            _ => {}
        }
    }

    // Phase 1b: insert hoisted SrcLines before loops (reverse order to
    // keep insert positions stable).
    for (idx, n) in loop_hoists.into_iter().rev() {
        body.insert(idx, Stmt::SrcLine(n));
    }

    // Phase 2: drop dead SrcLine markers (those before non-faulting stmts).
    let mut out: Vec<Stmt> = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if let Stmt::SrcLine(_) = &body[i] {
            if i + 1 < body.len() && !can_fault(&body[i + 1]) {
                i += 1;
                changed = true;
                continue;
            }
        }
        out.push(body[i].clone());
        i += 1;
    }
    // Dedup consecutive identical SrcLines (hoist may create duplicates).
    let mut deduped: Vec<Stmt> = Vec::with_capacity(out.len());
    for s in out {
        if let Stmt::SrcLine(n) = &s {
            if let Some(Stmt::SrcLine(m)) = deduped.last() {
                if m == n {
                    changed = true;
                    continue;
                }
            }
        }
        deduped.push(s);
    }
    *body = deduped;
    changed
}

fn can_fault(s: &Stmt) -> bool {
    match s {
        Stmt::Let { value, .. } => may_fault(value),
        Stmt::Assign { target, value } => may_fault(target) || may_fault(value),
        Stmt::DerefAssign { .. } => true,
        Stmt::ExprStmt(e) => may_fault(e),
        Stmt::Return(opt) => opt.as_ref().map(may_fault).unwrap_or(false),

        Stmt::If { cond, then, elifs, els, .. } => {
            may_fault(cond)
                || elifs.iter().any(|(c, _)| may_fault(c))
                || block_can_fault(then)
                || elifs.iter().any(|(_, b)| block_can_fault(b))
                || els.as_ref().map(|b| block_can_fault(b)).unwrap_or(false)
        }
        // A loop can fault if its condition/iterator can fault OR any statement
        // in its body can fault. The body check is critical because the loop
        // may contain index operations, division, or other faulting expressions
        // - the SrcLine before the loop must be kept to attribute those faults.
        Stmt::While { cond, body, .. } => may_fault(cond) || block_can_fault(body),
        Stmt::For { iter, body, .. } => may_fault(iter) || block_can_fault(body),

        Stmt::Try { body, catch_body, .. } => block_can_fault(body) || block_can_fault(catch_body),
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => block_can_fault(body),
        Stmt::Raise(_) | Stmt::Yield(_) => true,
        Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => false,
    }
}

// Check if any statement in a block can fault (transitively). This is used
// by can_fault for loop/if bodies to ensure SrcLine markers before enclosing
// constructs are kept when inner statements could fault.
fn block_can_fault(body: &[Stmt]) -> bool {
    // Skip SrcLine markers - they don't fault and we don't want to follow them
    // recursively (a SrcLine before a faultable statement doesn't make the
    // SrcLine itself faultable).
    body.iter()
        .filter(|s| !matches!(s, Stmt::SrcLine(_)))
        .any(can_fault)
}

fn may_fault(e: &Expr) -> bool {
    match e {
        Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Nil | Expr::Str(_) => false,

        // Identifiers CAN fault: an undefined variable raises at runtime, and
        // we don't do name resolution in the optimizer, so treat every Ident
        // read as potentially faulting. This is conservative (keeps more
        // SrcLine markers) but correct - a dropped marker means the runtime
        // error would report the wrong (stale) source line or no line at all.
        Expr::Ident(_) | Expr::SelfExpr => true,
        Expr::Unary { op, expr } => match op {
            UnOp::Neg | UnOp::Not => may_fault(expr),
            UnOp::BitNot => true,
        },
        Expr::Deref(_) => true,
        // Every binary operator can fault: Div/Mod on zero, Add/Sub/Mul/etc.
        // on type mismatch ("unsupported operands"). We don't do static type
        // analysis in the optimizer, so conservatively return true. This
        // ensures SrcLine markers are kept for all binary expressions, so
        // runtime errors always report the correct source line.
        Expr::Binary { op: _, lhs: _, rhs: _ } => true,
        Expr::Range { lo, hi } => may_fault(lo) || may_fault(hi),
        Expr::IfElse { cond, then, els } => may_fault(cond) || may_fault(then) || may_fault(els),

        _ => true,
    }
}

enum IfWhich {
    Then,
    Elif(usize),
    Else,
}
enum IfPick {
    Block(IfWhich),
    Unknown,
}

fn resolve_if(cond: &Expr, elifs: &[(Expr, Vec<Stmt>)]) -> IfPick {
    match cond {
        Expr::Bool(true) => return IfPick::Block(IfWhich::Then),
        Expr::Bool(false) => {}
        _ => return IfPick::Unknown,
    }
    for (i, (c, _)) in elifs.iter().enumerate() {
        match c {
            Expr::Bool(true) => return IfPick::Block(IfWhich::Elif(i)),
            Expr::Bool(false) => continue,
            _ => return IfPick::Unknown,
        }
    }
    IfPick::Block(IfWhich::Else)
}

fn pick_block(
    which: IfWhich,
    then: Vec<Stmt>,
    elifs: Vec<(Expr, Vec<Stmt>)>,
    els: Option<Vec<Stmt>>,
) -> Vec<Stmt> {
    match which {
        IfWhich::Then => then,
        IfWhich::Elif(i) => elifs.into_iter().nth(i).unwrap().1,
        IfWhich::Else => els.unwrap_or_default(),
    }
}

fn opt_stmt(s: &mut Stmt) -> bool {
    match s {
        Stmt::Let { value, .. } => fold_here(value),
        Stmt::Assign { target, value } => fold_here(target) | fold_here(value),
        Stmt::DerefAssign { ptr, value } => fold_here(ptr) | fold_here(value),
        Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Raise(e) | Stmt::Yield(Some(e)) => {
            fold_here(e)
        }
        Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {
            false
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            let mut changed = fold_here(cond);
            if opt_block(then) {
                changed = true;
            }
            for (c, b) in elifs.iter_mut() {
                if fold_here(c) {
                    changed = true;
                }
                if opt_block(b) {
                    changed = true;
                }
            }
            if let Some(b) = els {
                if opt_block(b) {
                    changed = true;
                }
            }
            changed
        }
        Stmt::While { cond, body } => fold_here(cond) | opt_block(body),
        Stmt::For { iter, body, .. } => fold_here(iter) | opt_block(body),
        Stmt::Try {
            body, catch_body, ..
        } => opt_block(body) | opt_block(catch_body),
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => opt_block(body),
    }
}

fn fold_here(e: &mut Expr) -> bool {
    let mut changed = false;
    match e {
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Cast { expr, .. } => changed = fold_here(expr),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs.iter_mut() {
                changed |= fold_here(a);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            changed |= fold_here(lhs);
            changed |= fold_here(rhs);
        }
        Expr::Call { callee, args } => {
            changed |= fold_here(callee);
            for a in args.iter_mut() {
                changed |= fold_here(a);
            }
        }
        Expr::NamedCall { callee, args } => {
            changed |= fold_here(callee);
            for (_, a) in args.iter_mut() {
                changed |= fold_here(a);
            }
        }
        Expr::Method { obj, args, .. } => {
            changed |= fold_here(obj);
            for a in args.iter_mut() {
                changed |= fold_here(a);
            }
        }
        Expr::Field { obj, .. } => changed = fold_here(obj),
        Expr::Index { obj, index } => {
            changed |= fold_here(obj);
            changed |= fold_here(index);
        }
        Expr::List(xs) => {
            for x in xs.iter_mut() {
                changed |= fold_here(x);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs.iter_mut() {
                changed |= fold_here(k);
                changed |= fold_here(v);
            }
        }
        Expr::Range { lo, hi } => {
            changed |= fold_here(lo);
            changed |= fold_here(hi);
        }
        Expr::FStr(parts) => {
            for p in parts.iter_mut() {
                if let FStrPart::Expr(pe) = p {
                    changed |= fold_here(pe);
                }
            }
        }
        _ => {}
    }

    if let Some(folded) = try_fold(e) {
        *e = folded;
        changed = true;
    }
    changed
}

fn try_fold(e: &Expr) -> Option<Expr> {
    let folded = match e {
        Expr::Unary { op, expr } => match (op, &**expr) {
            (UnOp::Neg, Expr::Int(n)) => Some(Expr::Int(n.wrapping_neg())),
            (UnOp::Neg, Expr::Float(x)) => Some(Expr::Float(-x)),
            (UnOp::Not, Expr::Bool(b)) => Some(Expr::Bool(!b)),
            (UnOp::BitNot, Expr::Int(n)) => Some(Expr::Int(!*n)),
            _ => None,
        },
        Expr::Binary { op, lhs, rhs } => fold_binary(*op, lhs, rhs),
        _ => None,
    }?;
    // A host FPU can produce a signed NaN whose bits overlap a boxed pointer.
    // Fold to the same NaN that the native backends use for runtime results.
    if let Expr::Float(x) = &folded {
        if x.is_nan() {
            return Some(Expr::Float(f64::from_bits(LUMEN_CANON_NAN_BITS)));
        }
    }
    Some(folded)
}

fn fold_binary(op: BinOp, lhs: &Expr, rhs: &Expr) -> Option<Expr> {
    use BinOp::*;
    use Expr::*;

    let as_floats = |a: &Expr, b: &Expr| -> Option<(f64, f64)> {
        match (a, b) {
            (Float(x), Float(y)) => Some((*x, *y)),
            (Int(x), Float(y)) => Some((*x as f64, *y)),
            (Float(x), Int(y)) => Some((*x, *y as f64)),
            _ => None,
        }
    };

    match (op, lhs, rhs) {
        (Add, Int(a), Int(b)) => Some(Int(a.wrapping_add(*b))),
        (Sub, Int(a), Int(b)) => Some(Int(a.wrapping_sub(*b))),
        (Mul, Int(a), Int(b)) => Some(Int(a.wrapping_mul(*b))),
        (Div, Int(a), Int(b)) => {
            if *b == 0 {
                None
            } else {
                Some(Int(a.wrapping_div(*b)))
            }
        }
        (Mod, Int(a), Int(b)) => {
            if *b == 0 {
                None
            } else {
                Some(Int(a.wrapping_rem(*b)))
            }
        }
        (BitAnd, Int(a), Int(b)) => Some(Int(a & b)),
        (BitOr, Int(a), Int(b)) => Some(Int(a | b)),
        (BitXor, Int(a), Int(b)) => Some(Int(a ^ b)),
        (Shl, Int(a), Int(b)) => {
            if *b < 0 {
                None
            } else if *b >= 64 {
                Some(Int(0))
            } else {
                Some(Int(((*a as u64) << (*b as u32)) as i64))
            }
        }
        (Shr, Int(a), Int(b)) => {
            if *b < 0 {
                None
            } else if *b >= 64 {
                Some(Int(if *a < 0 { -1 } else { 0 }))
            } else {
                Some(Int(a >> (*b as u32)))
            }
        }

        (Pow, Int(a), Int(b)) => {
            if *b >= 0 {
                if *b > (1 << 20) {
                    // folding a huge exponent would hang the compiler; let the
                    // runtime loop instead
                    None
                } else {
                    let mut acc: i64 = 1;
                    let mut i: i64 = 0;
                    while i < *b {
                        acc = acc.wrapping_mul(*a);
                        i += 1;
                    }
                    Some(Int(acc))
                }
            } else {
                Some(Float((*a as f64).powf(*b as f64)))
            }
        }
        (Pow, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Float(a.powf(b)))
        }

        (Add, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Float(a + b))
        }
        (Sub, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Float(a - b))
        }
        (Mul, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Float(a * b))
        }
        (Div, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Float(a / b))
        }
        (Mod, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Float(a % b))
        }

        (Add, Str(a), Str(b)) => Some(Str(std::rc::Rc::new(format!("{}{}", a, b)))),

        (Eq, _, _) => lit_eq(lhs, rhs).map(Bool),
        (Ne, _, _) => lit_eq(lhs, rhs).map(|b| Bool(!b)),

        (Lt, Int(a), Int(b)) => Some(Bool(a < b)),
        (Le, Int(a), Int(b)) => Some(Bool(a <= b)),
        (Gt, Int(a), Int(b)) => Some(Bool(a > b)),
        (Ge, Int(a), Int(b)) => Some(Bool(a >= b)),

        (Lt, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Bool(a < b))
        }
        (Le, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Bool(a <= b))
        }
        (Gt, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Bool(a > b))
        }
        (Ge, _, _) if as_floats(lhs, rhs).is_some() => {
            let (a, b) = as_floats(lhs, rhs).unwrap();
            Some(Bool(a >= b))
        }

        (Lt, Str(a), Str(b)) => Some(Bool(a < b)),
        (Le, Str(a), Str(b)) => Some(Bool(a <= b)),
        (Gt, Str(a), Str(b)) => Some(Bool(a > b)),
        (Ge, Str(a), Str(b)) => Some(Bool(a >= b)),

        (And, Bool(a), Bool(b)) => Some(Bool(*a && *b)),
        (Or, Bool(a), Bool(b)) => Some(Bool(*a || *b)),
        (Coalesce, Nil, _) => Some(rhs.clone()),
        (Coalesce, Int(_), _)
        | (Coalesce, Float(_), _)
        | (Coalesce, Str(_), _)
        | (Coalesce, Bool(_), _) => Some(lhs.clone()),

        _ => None,
    }
}

fn lit_eq(a: &Expr, b: &Expr) -> Option<bool> {
    use Expr::*;
    match (a, b) {
        (Int(x), Int(y)) => Some(x == y),
        (Float(x), Float(y)) => Some(x == y),
        (Str(x), Str(y)) => Some(x == y),
        (Bool(x), Bool(y)) => Some(x == y),
        (Nil, Nil) => Some(true),

        // Mixed int/float equality must COERCE, matching the interpreter
        // (values_eq) and the runtime (lumen_rt.c vals_eq): 1 == 1.0 is true.
        // Folding it to false changed program semantics (see plan/ISSUES.md OPT-1).
        (Int(x), Float(y)) => Some((*x as f64) == *y),
        (Float(x), Int(y)) => Some(*x == (*y as f64)),
        (
            Int(_) | Float(_) | Str(_) | Bool(_) | Nil,
            Int(_) | Float(_) | Str(_) | Bool(_) | Nil,
        ) => Some(false),
        _ => None,
    }
}

fn dce_block(body: &mut Vec<Stmt>) -> bool {
    // All statement blocks share a function frame. A declaration in a branch
    // can be read or assigned after that branch, or on the next iteration.
    let mut used = HashSet::new();
    collect_used(body, &mut used);
    remove_unused(body, &used)
}

fn remove_unused(body: &mut Vec<Stmt>, used: &HashSet<String>) -> bool {
    let mut changed = false;
    for s in body.iter_mut() {
        match s {
            Stmt::If {
                then, elifs, els, ..
            } => {
                changed |= remove_unused(then, used);
                for (_, b) in elifs.iter_mut() {
                    changed |= remove_unused(b, used);
                }
                if let Some(b) = els {
                    changed |= remove_unused(b, used);
                }
            }
            Stmt::While { body, .. } | Stmt::For { body, .. } => {
                changed |= remove_unused(body, used);
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                changed |= remove_unused(body, used);
                changed |= remove_unused(catch_body, used);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                changed |= remove_unused(body, used);
            }
            _ => {}
        }
    }

    let before = body.len();
    body.retain(|s| !matches!(s, Stmt::Let { name, value, .. } if !used.contains(name) && is_removable(value)));
    changed || body.len() != before
}

fn is_removable(e: &Expr) -> bool {
    match e {
        Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Nil => true,

        // Identifier reads can fail (undefined names and `self` outside a method),
        // so DCE must preserve them even when their result is unused.
        Expr::Ident(_) | Expr::SelfExpr => false,
        Expr::List(xs) => xs.iter().all(is_removable),
        Expr::Map(kvs) => kvs.iter().all(|(k, v)| is_removable(k) && is_removable(v)),
        _ => false,
    }
}

fn collect_used(body: &[Stmt], used: &mut HashSet<String>) {
    fn expr(e: &Expr, used: &mut HashSet<String>) {
        walk_expr(e, &mut |part| {
            if let Expr::Ident(n) = part {
                used.insert(n.clone());
            }
        });
    }
    for s in body {
        match s {
            Stmt::Let { value, .. }
            | Stmt::ExprStmt(value)
            | Stmt::Return(Some(value))
            | Stmt::Raise(value)
            | Stmt::Yield(Some(value)) => expr(value, used),
            Stmt::Yield(None) => {}
            Stmt::Assign { target, value } | Stmt::DerefAssign { ptr: target, value } => {
                expr(target, used);
                expr(value, used);
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                expr(cond, used);
                collect_used(then, used);
                for (c, b) in elifs {
                    expr(c, used);
                    collect_used(b, used);
                }
                if let Some(b) = els {
                    collect_used(b, used);
                }
            }
            Stmt::While { cond, body }
            | Stmt::For {
                iter: cond, body, ..
            } => {
                expr(cond, used);
                collect_used(body, used);
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                collect_used(body, used);
                collect_used(catch_body, used);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                collect_used(body, used)
            }
            Stmt::Return(None) | Stmt::SrcLine(_) | Stmt::Break | Stmt::Continue => {}
        }
    }
}

use std::collections::HashMap;
use std::collections::HashSet;

fn backend_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn cse_function(f: &mut FnDef) -> bool {
    let mut used = HashSet::new();
    for p in &f.params {
        used.insert(backend_name(&p.name));
    }
    collect_backend_bindings(&f.body, &mut used);
    let mut counter = 0;
    cse_block(&mut f.body, &mut used, &mut counter)
}

fn collect_backend_bindings(body: &[Stmt], used: &mut HashSet<String>) {
    for s in body {
        match s {
            Stmt::Let { name, .. } => {
                used.insert(backend_name(name));
            }
            Stmt::Assign {
                target: Expr::Ident(name),
                ..
            } => {
                used.insert(backend_name(name));
            }
            Stmt::If {
                then, elifs, els, ..
            } => {
                collect_backend_bindings(then, used);
                for (_, b) in elifs {
                    collect_backend_bindings(b, used);
                }
                if let Some(b) = els {
                    collect_backend_bindings(b, used);
                }
            }
            Stmt::While { body, .. } | Stmt::For { body, .. } => {
                if let Stmt::For { var, .. } = s {
                    used.insert(backend_name(var));
                }
                collect_backend_bindings(body, used);
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                used.insert(backend_name(catch_var));
                collect_backend_bindings(body, used);
                collect_backend_bindings(catch_body, used);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                collect_backend_bindings(body, used)
            }
            _ => {}
        }
    }
}

fn cse_block(body: &mut Vec<Stmt>, used: &mut HashSet<String>, counter: &mut u32) -> bool {
    let mut changed = false;
    for s in body.iter_mut() {
        match s {
            Stmt::If {
                then, elifs, els, ..
            } => {
                changed |= cse_block(then, used, counter);
                for (_, b) in elifs.iter_mut() {
                    changed |= cse_block(b, used, counter);
                }
                if let Some(b) = els {
                    changed |= cse_block(b, used, counter);
                }
            }
            Stmt::While { body, .. } | Stmt::For { body, .. } => {
                changed |= cse_block(body, used, counter);
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                changed |= cse_block(body, used, counter);
                changed |= cse_block(catch_body, used, counter);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                changed |= cse_block(body, used, counter);
            }
            _ => {}
        }
    }

    let mut assigned: HashSet<String> = HashSet::new();
    for s in body.iter() {
        collect_assigns(s, &mut assigned);
    }

    let mut out: Vec<Stmt> = Vec::with_capacity(body.len());
    for mut s in std::mem::take(body) {
        let hoists = cse_stmt(&mut s, &assigned, used, counter);
        if !hoists.is_empty() {
            changed = true;
        }
        out.extend(hoists);
        out.push(s);
    }
    *body = out;
    changed
}

fn cse_stmt(
    s: &mut Stmt,
    assigned: &HashSet<String>,
    used: &mut HashSet<String>,
    counter: &mut u32,
) -> Vec<Stmt> {
    let mut counts: HashMap<String, (Expr, usize)> = HashMap::new();
    each_expr(s, &mut |e| collect_cse(e, assigned, &mut counts));

    let mut hoistable: Vec<(String, Expr)> = counts
        .into_iter()
        .filter(|(_, (_, n))| *n >= 2)
        .map(|(k, (e, _))| (k, e))
        .collect();
    hoistable.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));

    let mut hoists = Vec::new();
    for (key, expr) in hoistable {
        let mut occ = 0usize;
        each_expr(s, &mut |e| occ += count_occurrences(e, &key));
        if occ < 2 {
            continue;
        }
        let name = loop {
            let candidate = format!("#cse_{}", *counter);
            *counter += 1;
            if used.insert(backend_name(&candidate)) {
                break candidate;
            }
        };
        each_expr(s, &mut |e| replace_occurrences(e, &key, &name));
        hoists.push(Stmt::Let {
            name,
            mutable: false,
            ty: Type::Unknown,
            value: expr,
        });
    }
    hoists
}

fn cse_key(e: &Expr, assigned: &HashSet<String>) -> Option<String> {
    // CSE is only safe for pure, deterministic atoms, so we build keys ONLY from
    // int/float literals, never-reassigned idents (`!assigned`), and +/-/* over
    // those. Anything that could fault, call, or read a mutable binding returns
    // None and is never hoisted. Reassigned variables are excluded because their
    // value can differ between the two occurrences.
    fn atom_key(e: &Expr, assigned: &HashSet<String>) -> Option<String> {
        match e {
            Expr::Int(n) => Some(format!("i{}", n)),
            Expr::Float(x) => Some(format!("f{}", x.to_bits())),
            Expr::Ident(n) if !assigned.contains(n) => Some(format!("v{}", n)),
            Expr::Unary {
                op: UnOp::Neg,
                expr,
            } => atom_key(expr, assigned).map(|k| format!("(neg {})", k)),
            Expr::Binary { op, lhs, rhs } if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) => {
                let l = atom_key(lhs, assigned)?;
                let r = atom_key(rhs, assigned)?;
                Some(format!("({:?} {} {})", op, l, r))
            }
            _ => None,
        }
    }
    match e {
        Expr::Binary {
            op: BinOp::Add | BinOp::Sub | BinOp::Mul,
            ..
        } => atom_key(e, assigned),
        Expr::Unary { op: UnOp::Neg, .. } => atom_key(e, assigned),
        _ => None,
    }
}

fn collect_cse(e: &Expr, assigned: &HashSet<String>, counts: &mut HashMap<String, (Expr, usize)>) {
    if let Some(k) = cse_key(e, assigned) {
        let entry = counts.entry(k).or_insert_with(|| (e.clone(), 0));
        entry.1 += 1;
    }
    walk_kids(e, &mut |c| collect_cse(c, assigned, counts));
}

fn count_occurrences(e: &Expr, key: &str) -> usize {
    if expr_match(e, key) {
        return 1;
    }
    let mut n = 0;
    walk_kids(e, &mut |c| n += count_occurrences(c, key));
    n
}

fn replace_occurrences(e: &mut Expr, key: &str, name: &str) {
    if expr_match(e, key) {
        *e = Expr::Ident(name.to_string());
        return;
    }
    walk_kidsm(e, &mut |c| replace_occurrences(c, key, name));
}

fn expr_match(e: &Expr, key: &str) -> bool {
    structural_key(e).as_deref() == Some(key)
}

fn structural_key(e: &Expr) -> Option<String> {
    match e {
        Expr::Int(n) => Some(format!("i{}", n)),
        Expr::Float(x) => Some(format!("f{}", x.to_bits())),
        Expr::Ident(n) => Some(format!("v{}", n)),
        Expr::Unary {
            op: UnOp::Neg,
            expr,
        } => structural_key(expr).map(|k| format!("(neg {})", k)),
        Expr::Binary { op, lhs, rhs } if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) => {
            let l = structural_key(lhs)?;
            let r = structural_key(rhs)?;
            Some(format!("({:?} {} {})", op, l, r))
        }
        _ => None,
    }
}

fn walk_kids(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    match e {
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Cast { expr, .. } => f(expr),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs {
                f(a);
            }
        }
        Expr::Binary { op, lhs, rhs } => {
            f(lhs);
            if !matches!(op, BinOp::And | BinOp::Or | BinOp::Coalesce) {
                f(rhs);
            }
        }
        Expr::Call { callee, args } => {
            f(callee);
            for a in args {
                f(a);
            }
        }
        Expr::NamedCall { callee, args } => {
            f(callee);
            for (_, a) in args {
                f(a);
            }
        }
        Expr::Method { obj, args, .. } => {
            f(obj);
            for a in args {
                f(a);
            }
        }
        Expr::Field { obj, .. } => f(obj),
        Expr::Index { obj, index } => {
            f(obj);
            f(index);
        }
        Expr::List(xs) => {
            for x in xs {
                f(x);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                f(k);
                f(v);
            }
        }
        Expr::Range { lo, hi } => {
            f(lo);
            f(hi);
        }
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(pe) = p {
                    f(pe);
                }
            }
        }
        Expr::Closure { captures, .. } => {
            for c in captures {
                f(c);
            }
        }
        _ => {}
    }
}

fn walk_kidsm(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    match e {
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Cast { expr, .. } => f(expr),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs {
                f(a);
            }
        }
        Expr::Binary { op, lhs, rhs } => {
            let short = matches!(op, BinOp::And | BinOp::Or | BinOp::Coalesce);
            f(lhs);
            if !short {
                f(rhs);
            }
        }
        Expr::Call { callee, args } => {
            f(callee);
            for a in args {
                f(a);
            }
        }
        Expr::NamedCall { callee, args } => {
            f(callee);
            for (_, a) in args {
                f(a);
            }
        }
        Expr::Method { obj, args, .. } => {
            f(obj);
            for a in args {
                f(a);
            }
        }
        Expr::Field { obj, .. } => f(obj),
        Expr::Index { obj, index } => {
            f(obj);
            f(index);
        }
        Expr::List(xs) => {
            for x in xs {
                f(x);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                f(k);
                f(v);
            }
        }
        Expr::Range { lo, hi } => {
            f(lo);
            f(hi);
        }
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(pe) = p {
                    f(pe);
                }
            }
        }
        Expr::Closure { captures, .. } => {
            for c in captures {
                f(c);
            }
        }
        _ => {}
    }
}

fn each_expr(s: &mut Stmt, f: &mut dyn FnMut(&mut Expr)) {
    match s {
        Stmt::Let { value, .. } => f(value),
        Stmt::Assign { target, value } => {
            f(target);
            f(value);
        }
        Stmt::DerefAssign { ptr, value } => {
            f(ptr);
            f(value);
        }
        Stmt::ExprStmt(e) => f(e),
        Stmt::Return(Some(e)) => f(e),
        Stmt::If { cond, .. } => f(cond),
        Stmt::While { cond, .. } => f(cond),
        Stmt::For { iter, .. } => f(iter),
        _ => {}
    }
}

fn collect_assigns(s: &Stmt, out: &mut HashSet<String>) {
    match s {
        Stmt::Assign {
            target: Expr::Ident(n),
            ..
        } => {
            out.insert(n.clone());
        }
        Stmt::If {
            then, elifs, els, ..
        } => {
            for s in then {
                collect_assigns(s, out);
            }
            for (_, b) in elifs {
                for s in b {
                    collect_assigns(s, out);
                }
            }
            if let Some(b) = els {
                for s in b {
                    collect_assigns(s, out);
                }
            }
        }
        Stmt::While { body, .. } | Stmt::For { body, .. } => {
            for s in body {
                collect_assigns(s, out);
            }
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            for s in body {
                collect_assigns(s, out);
            }
            for s in catch_body {
                collect_assigns(s, out);
            }
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            for s in body {
                collect_assigns(s, out);
            }
        }
        _ => {}
    }
}

fn opt_native_block(body: &mut Vec<Stmt>) -> bool {
    let mut changed = false;
    for s in body.iter_mut() {
        changed |= opt_native_stmt(s);
    }
    let mut i = 0;
    while i < body.len() {
        let replacement = match &mut body[i] {
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => match cond {
                Expr::Bool(true) => Some(std::mem::take(then)),
                Expr::Bool(false) => {
                    let mut chosen: Option<Vec<Stmt>> = None;
                    let mut rest_elifs = Vec::new();
                    for (ec, eb) in std::mem::take(elifs) {
                        if chosen.is_none() {
                            if let Expr::Bool(true) = ec {
                                chosen = Some(eb);
                                continue;
                            } else if matches!(ec, Expr::Bool(false)) {
                                continue;
                            }
                        }
                        rest_elifs.push((ec, eb));
                    }
                    if let Some(c) = chosen {
                        Some(c)
                    } else if !rest_elifs.is_empty() {
                        let (nc, nt) = rest_elifs.remove(0);
                        *cond = nc;
                        *then = nt;
                        *elifs = rest_elifs;
                        changed = true;
                        None
                    } else {
                        Some(els.take().unwrap_or_default())
                    }
                }
                _ => {
                    let before_len = elifs.len();
                    elifs.retain(|(ec, _)| !matches!(ec, Expr::Bool(false)));
                    if elifs.len() != before_len {
                        changed = true;
                    }
                    None
                }
            },
            _ => None,
        };
        if let Some(mut rep) = replacement {
            changed = true;
            opt_native_block(&mut rep);
            let n = rep.len();
            body.splice(i..=i, rep);
            i += n;
        } else {
            i += 1;
        }
    }
    let mut keep_until = body.len();
    for (idx, s) in body.iter().enumerate() {
        if matches!(s, Stmt::Return(_) | Stmt::Break | Stmt::Continue) {
            keep_until = idx + 1;
            break;
        }
    }
    if keep_until < body.len() {
        body.truncate(keep_until);
        changed = true;
    }
    changed
}

fn opt_native_stmt(s: &mut Stmt) -> bool {
    match s {
        Stmt::Let { value, .. }
        | Stmt::ExprStmt(value)
        | Stmt::Return(Some(value))
        | Stmt::Raise(value)
        | Stmt::Yield(Some(value)) => opt_native_expr(value),
        Stmt::Assign { target, value } | Stmt::DerefAssign { ptr: target, value } => {
            opt_native_expr(target) | opt_native_expr(value)
        }
        Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {
            false
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            let mut changed = opt_native_expr(cond);
            changed |= opt_native_block(then);
            for (c, b) in elifs.iter_mut() {
                changed |= opt_native_expr(c);
                changed |= opt_native_block(b);
            }
            if let Some(b) = els {
                changed |= opt_native_block(b);
            }
            changed
        }
        Stmt::While { cond, body } => opt_native_expr(cond) | opt_native_block(body),
        Stmt::For { iter, body, .. } => opt_native_expr(iter) | opt_native_block(body),
        Stmt::Try {
            body, catch_body, ..
        } => opt_native_block(body) | opt_native_block(catch_body),
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => opt_native_block(body),
    }
}

fn is_pure_native_atom(e: &Expr) -> bool {
    matches!(e, Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Ident(_))
}

fn opt_native_expr(e: &mut Expr) -> bool {
    let mut changed = false;
    match e {
        Expr::Unary { expr, .. } | Expr::Deref(expr) | Expr::AddrOf(expr) => {
            changed |= opt_native_expr(expr);
        }
        Expr::Cast { expr, .. } => changed |= opt_native_expr(expr),
        Expr::Binary { lhs, rhs, .. } | Expr::Range { lo: lhs, hi: rhs } => {
            changed |= opt_native_expr(lhs);
            changed |= opt_native_expr(rhs);
        }
        Expr::Call { callee, args } => {
            changed |= opt_native_expr(callee);
            for a in args {
                changed |= opt_native_expr(a);
            }
        }
        Expr::NamedCall { callee, args } => {
            changed |= opt_native_expr(callee);
            for (_, a) in args {
                changed |= opt_native_expr(a);
            }
        }
        Expr::Method { obj, args, .. } => {
            changed |= opt_native_expr(obj);
            for a in args {
                changed |= opt_native_expr(a);
            }
        }
        Expr::Field { obj, .. } => changed |= opt_native_expr(obj),
        Expr::Index { obj, index } => {
            changed |= opt_native_expr(obj);
            changed |= opt_native_expr(index);
        }
        Expr::IfElse { cond, then, els } => {
            changed |= opt_native_expr(cond);
            changed |= opt_native_expr(then);
            changed |= opt_native_expr(els);
            if let Expr::Bool(true) = **cond {
                *e = std::mem::replace(then.as_mut(), Expr::Nil);
                return true;
            } else if let Expr::Bool(false) = **cond {
                *e = std::mem::replace(els.as_mut(), Expr::Nil);
                return true;
            }
        }
        _ => {}
    }

    if let Some(folded) = try_fold_native(e) {
        *e = folded;
        return true;
    }

    if let Expr::Binary { op, lhs, rhs } = e {
        match (op, lhs.as_ref(), rhs.as_ref()) {
            (BinOp::Add, _, Expr::Int(0)) => {
                *e = (**lhs).clone();
                changed = true;
            }
            (BinOp::Add, Expr::Int(0), _) => {
                *e = (**rhs).clone();
                changed = true;
            }
            (BinOp::Sub, _, Expr::Int(0)) => {
                *e = (**lhs).clone();
                changed = true;
            }
            (BinOp::Mul, _, Expr::Int(1)) => {
                *e = (**lhs).clone();
                changed = true;
            }
            (BinOp::Mul, Expr::Int(1), _) => {
                *e = (**rhs).clone();
                changed = true;
            }
            (BinOp::Mul, a, Expr::Int(0)) if is_pure_native_atom(a) => {
                *e = Expr::Int(0);
                changed = true;
            }
            (BinOp::Mul, Expr::Int(0), b) if is_pure_native_atom(b) => {
                *e = Expr::Int(0);
                changed = true;
            }
            (BinOp::And, Expr::Bool(true), _) => {
                *e = (**rhs).clone();
                changed = true;
            }
            (BinOp::And, _, Expr::Bool(true)) => {
                *e = (**lhs).clone();
                changed = true;
            }
            (BinOp::And, Expr::Bool(false), b) if is_pure_native_atom(b) => {
                *e = Expr::Bool(false);
                changed = true;
            }
            (BinOp::And, a, Expr::Bool(false)) if is_pure_native_atom(a) => {
                *e = Expr::Bool(false);
                changed = true;
            }
            (BinOp::Or, Expr::Bool(false), _) => {
                *e = (**rhs).clone();
                changed = true;
            }
            (BinOp::Or, _, Expr::Bool(false)) => {
                *e = (**lhs).clone();
                changed = true;
            }
            (BinOp::Or, Expr::Bool(true), b) if is_pure_native_atom(b) => {
                *e = Expr::Bool(true);
                changed = true;
            }
            (BinOp::Or, a, Expr::Bool(true)) if is_pure_native_atom(a) => {
                *e = Expr::Bool(true);
                changed = true;
            }
            _ => {}
        }
    }
    changed
}

fn const_prop_fn(f: &mut FnDef) -> bool {
    let mut let_counts: HashMap<String, usize> = HashMap::new();
    let mut excluded: HashSet<String> = HashSet::new();
    let mut param_set: HashSet<String> = HashSet::new();
    for p in &f.params {
        param_set.insert(p.name.clone());
    }

    fn scan_expr_addrs(e: &Expr, excluded: &mut HashSet<String>) {
        walk_expr(e, &mut |sub| {
            if let Expr::AddrOf(inner) = sub {
                if let Expr::Ident(n) = &**inner {
                    excluded.insert(n.clone());
                }
            }
        });
    }

    fn scan_stmts(
        stmts: &[Stmt],
        let_counts: &mut HashMap<String, usize>,
        excluded: &mut HashSet<String>,
    ) {
        for s in stmts {
            collect_assigns(s, excluded);
            match s {
                Stmt::Let { name, mutable, value, .. } => {
                    *let_counts.entry(name.clone()).or_insert(0) += 1;
                    if *mutable {
                        excluded.insert(name.clone());
                    }
                    scan_expr_addrs(value, excluded);
                }
                Stmt::Assign { target, value } => {
                    if let Expr::Ident(n) = target {
                        excluded.insert(n.clone());
                    } else {
                        scan_expr_addrs(target, excluded);
                    }
                    scan_expr_addrs(value, excluded);
                }
                Stmt::DerefAssign { ptr, value } => {
                    scan_expr_addrs(ptr, excluded);
                    scan_expr_addrs(value, excluded);
                }
                Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Raise(e) | Stmt::Yield(Some(e)) => {
                    scan_expr_addrs(e, excluded);
                }
                Stmt::If { cond, then, elifs, els } => {
                    scan_expr_addrs(cond, excluded);
                    scan_stmts(then, let_counts, excluded);
                    for (c, b) in elifs {
                        scan_expr_addrs(c, excluded);
                        scan_stmts(b, let_counts, excluded);
                    }
                    if let Some(b) = els {
                        scan_stmts(b, let_counts, excluded);
                    }
                }
                Stmt::While { cond, body } => {
                    scan_expr_addrs(cond, excluded);
                    scan_stmts(body, let_counts, excluded);
                }
                Stmt::For { var, iter, body } => {
                    excluded.insert(var.clone());
                    scan_expr_addrs(iter, excluded);
                    scan_stmts(body, let_counts, excluded);
                }
                Stmt::Try { body, catch_var, catch_body } => {
                    excluded.insert(catch_var.clone());
                    scan_stmts(body, let_counts, excluded);
                    scan_stmts(catch_body, let_counts, excluded);
                }
                Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => {
                    scan_stmts(b, let_counts, excluded);
                }
                Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
            }
        }
    }

    scan_stmts(&f.body, &mut let_counts, &mut excluded);
    for (name, &cnt) in &let_counts {
        if cnt > 1 || param_set.contains(name) {
            excluded.insert(name.clone());
        }
    }
    let mut immutable: HashSet<String> = HashSet::new();
    for name in let_counts.keys() {
        if !excluded.contains(name) {
            immutable.insert(name.clone());
        }
    }
    for p in &param_set {
        if !excluded.contains(p) {
            immutable.insert(p.clone());
        }
    }
    if immutable.is_empty() {
        return false;
    }

    let mut changed = false;
    let init_env: HashMap<String, Expr> = HashMap::new();
    let init_def: HashSet<String> = param_set
        .into_iter()
        .filter(|p| immutable.contains(p))
        .collect();
    const_prop_block(&mut f.body, &immutable, &init_env, &init_def, &mut changed);
    changed
}

fn is_const_prop_value(e: &Expr, immutable: &HashSet<String>, defined: &HashSet<String>) -> bool {
    match e {
        Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Nil | Expr::Str(_) => true,
        Expr::Ident(n) => immutable.contains(n) && defined.contains(n),
        _ => false,
    }
}

fn subst_env_expr(e: &mut Expr, env: &HashMap<String, Expr>, changed: &mut bool) {
    if env.is_empty() {
        return;
    }
    match e {
        Expr::Ident(n) => {
            if let Some(repl) = env.get(n) {
                if matches!(repl, Expr::Ident(rn) if rn == n) {
                    return;
                }
                *e = repl.clone();
                *changed = true;
            }
        }
        Expr::Unary { expr, .. } | Expr::Deref(expr) | Expr::Cast { expr, .. } => {
            subst_env_expr(expr, env, changed);
        }
        Expr::AddrOf(_) => {}
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs.iter_mut() {
                subst_env_expr(a, env, changed);
            }
        }
        Expr::Binary { lhs, rhs, .. } | Expr::Range { lo: lhs, hi: rhs } => {
            subst_env_expr(lhs, env, changed);
            subst_env_expr(rhs, env, changed);
        }
        Expr::Call { callee, args } => {
            subst_env_expr(callee, env, changed);
            for a in args.iter_mut() {
                subst_env_expr(a, env, changed);
            }
        }
        Expr::NamedCall { callee, args } => {
            subst_env_expr(callee, env, changed);
            for (_, a) in args.iter_mut() {
                subst_env_expr(a, env, changed);
            }
        }
        Expr::Method { obj, args, .. } => {
            subst_env_expr(obj, env, changed);
            for a in args.iter_mut() {
                subst_env_expr(a, env, changed);
            }
        }
        Expr::Field { obj, .. } => subst_env_expr(obj, env, changed),
        Expr::Index { obj, index } => {
            subst_env_expr(obj, env, changed);
            subst_env_expr(index, env, changed);
        }
        Expr::IfElse { cond, then, els } => {
            subst_env_expr(cond, env, changed);
            subst_env_expr(then, env, changed);
            subst_env_expr(els, env, changed);
        }
        Expr::List(xs) => {
            for x in xs.iter_mut() {
                subst_env_expr(x, env, changed);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs.iter_mut() {
                subst_env_expr(k, env, changed);
                subst_env_expr(v, env, changed);
            }
        }
        Expr::Slice { obj, lo, hi } => {
            subst_env_expr(obj, env, changed);
            if let Some(lo) = lo {
                subst_env_expr(lo, env, changed);
            }
            if let Some(hi) = hi {
                subst_env_expr(hi, env, changed);
            }
        }
        Expr::FStr(parts) => {
            for p in parts.iter_mut() {
                if let FStrPart::Expr(pe) = p {
                    subst_env_expr(pe, env, changed);
                }
            }
        }
        Expr::ListComp { elem, var, iter, cond } => {
            subst_env_expr(iter, env, changed);
            let mut sub = env.clone();
            sub.remove(var);
            subst_env_expr(elem, &sub, changed);
            if let Some(c) = cond {
                subst_env_expr(c, &sub, changed);
            }
        }
        Expr::Closure { captures, .. } => {
            for c in captures.iter_mut() {
                subst_env_expr(c, env, changed);
            }
        }
        _ => {}
    }
}

fn const_prop_block(
    body: &mut [Stmt],
    immutable: &HashSet<String>,
    env_in: &HashMap<String, Expr>,
    defined_in: &HashSet<String>,
    changed: &mut bool,
) {
    let mut env = env_in.clone();
    let mut defined = defined_in.clone();
    for s in body.iter_mut() {
        match s {
            Stmt::Let { name, ty, value, .. } => {
                subst_env_expr(value, &env, changed);
                if immutable.contains(name) {
                    if matches!(ty, Type::Unknown)
                        && is_const_prop_value(value, immutable, &defined)
                    {
                        env.insert(name.clone(), value.clone());
                    }
                    defined.insert(name.clone());
                }
            }
            Stmt::Assign { target, value } => {
                subst_env_expr(value, &env, changed);
                match target {
                    Expr::Index { obj, index } => {
                        subst_env_expr(obj, &env, changed);
                        subst_env_expr(index, &env, changed);
                    }
                    Expr::Field { obj, .. } => subst_env_expr(obj, &env, changed),
                    Expr::Deref(p) => subst_env_expr(p, &env, changed),
                    _ => {}
                }
            }
            Stmt::DerefAssign { ptr, value } => {
                subst_env_expr(ptr, &env, changed);
                subst_env_expr(value, &env, changed);
            }
            Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Raise(e) | Stmt::Yield(Some(e)) => {
                subst_env_expr(e, &env, changed);
            }
            Stmt::If { cond, then, elifs, els } => {
                subst_env_expr(cond, &env, changed);
                const_prop_block(then, immutable, &env, &defined, changed);
                for (c, b) in elifs.iter_mut() {
                    subst_env_expr(c, &env, changed);
                    const_prop_block(b, immutable, &env, &defined, changed);
                }
                if let Some(b) = els {
                    const_prop_block(b, immutable, &env, &defined, changed);
                }
            }
            Stmt::While { cond, body } => {
                subst_env_expr(cond, &env, changed);
                const_prop_block(body, immutable, &env, &defined, changed);
            }
            Stmt::For { iter, body, .. } => {
                subst_env_expr(iter, &env, changed);
                const_prop_block(body, immutable, &env, &defined, changed);
            }
            Stmt::Try { body, catch_body, .. } => {
                const_prop_block(body, immutable, &env, &defined, changed);
                const_prop_block(catch_body, immutable, &env, &defined, changed);
            }
            Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => {
                const_prop_block(b, immutable, &env, &defined, changed);
            }
            Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
        }
    }
}

fn dce_functions(prog: &mut Program) -> bool {
    let has_main = prog
        .iter()
        .any(|it| matches!(it, Item::Fn(f) if f.name == "main"));
    if !has_main {
        return false;
    }

    fn collect_expr_fn_refs(e: &Expr, out: &mut Vec<String>) {
        walk_expr(e, &mut |part| match part {
            Expr::Ident(n) => out.push(n.clone()),
            Expr::Closure { fn_name, .. } => out.push(fn_name.clone()),
            _ => {}
        });
    }

    fn collect_stmt_fn_refs(stmts: &[Stmt], out: &mut Vec<String>) {
        for s in stmts {
            match s {
                Stmt::Let { value, .. }
                | Stmt::ExprStmt(value)
                | Stmt::Return(Some(value))
                | Stmt::Raise(value)
                | Stmt::Yield(Some(value)) => collect_expr_fn_refs(value, out),
                Stmt::Assign { target, value } | Stmt::DerefAssign { ptr: target, value } => {
                    collect_expr_fn_refs(target, out);
                    collect_expr_fn_refs(value, out);
                }
                Stmt::If { cond, then, elifs, els } => {
                    collect_expr_fn_refs(cond, out);
                    collect_stmt_fn_refs(then, out);
                    for (c, b) in elifs {
                        collect_expr_fn_refs(c, out);
                        collect_stmt_fn_refs(b, out);
                    }
                    if let Some(b) = els {
                        collect_stmt_fn_refs(b, out);
                    }
                }
                Stmt::While { cond, body } => {
                    collect_expr_fn_refs(cond, out);
                    collect_stmt_fn_refs(body, out);
                }
                Stmt::For { iter, body, .. } => {
                    collect_expr_fn_refs(iter, out);
                    collect_stmt_fn_refs(body, out);
                }
                Stmt::Try { body, catch_body, .. } => {
                    collect_stmt_fn_refs(body, out);
                    collect_stmt_fn_refs(catch_body, out);
                }
                Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => {
                    collect_stmt_fn_refs(b, out);
                }
                Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
            }
        }
    }

    let mut fns_by_name: HashMap<String, usize> = HashMap::new();
    for (idx, it) in prog.iter().enumerate() {
        if let Item::Fn(f) = it {
            fns_by_name.insert(f.name.clone(), idx);
        }
    }

    let mut worklist: Vec<String> = Vec::new();
    let mut reachable: HashSet<String> = HashSet::new();

    for it in prog.iter() {
        match it {
            Item::Fn(f) => {
                if (f.name == "main"
                    || f.is_pub
                    || f.is_method
                    || f.abi.is_some()
                    || f.has_attr("export")
                    || f.has_attr("gpu")
                    || f.has_attr("gpu_device")
                    || f.has_attr("kernel")
                    || f.has_attr("interrupt")
                    || f.has_attr("naked")
                    || f.has_attr("test"))
                    && reachable.insert(f.name.clone())
                {
                    worklist.push(f.name.clone());
                }
            }
            Item::Struct(s) => {
                for m in &s.methods {
                    for p in &m.params {
                        if let Some(def) = &p.default {
                            collect_expr_fn_refs(def, &mut worklist);
                        }
                    }
                    collect_stmt_fn_refs(&m.body, &mut worklist);
                }
            }
            Item::Stmt(s) => collect_stmt_fn_refs(std::slice::from_ref(s), &mut worklist),
            Item::Const { value, .. } => collect_expr_fn_refs(value, &mut worklist),
            Item::Static { value, .. } => collect_expr_fn_refs(value, &mut worklist),
            Item::ExternBlock(_)
            | Item::Trait(_)
            | Item::Enum(_)
            | Item::TypeAlias { .. }
            | Item::Import(_) => {}
        }
    }

    while let Some(name) = worklist.pop() {
        let Some(&idx) = fns_by_name.get(&name) else {
            continue;
        };
        let Item::Fn(ref f) = prog[idx] else {
            continue;
        };
        reachable.insert(f.name.clone());
        let mut refs = Vec::new();
        for p in &f.params {
            if let Some(def) = &p.default {
                collect_expr_fn_refs(def, &mut refs);
            }
        }
        collect_stmt_fn_refs(&f.body, &mut refs);
        for r in refs {
            if fns_by_name.contains_key(&r) && reachable.insert(r.clone()) {
                worklist.push(r);
            }
        }
    }

    let before = prog.len();
    prog.retain(|it| match it {
        Item::Fn(f) => reachable.contains(&f.name),
        _ => true,
    });
    prog.len() != before
}

fn try_fold_native(e: &Expr) -> Option<Expr> {
    match e {
        Expr::Unary { op, expr } => match (op, expr.as_ref()) {
            (UnOp::Neg, Expr::Int(n)) => n.checked_neg().map(Expr::Int),
            (UnOp::Neg, Expr::Float(x)) => Some(Expr::Float(-x)),
            (UnOp::Not, Expr::Bool(b)) => Some(Expr::Bool(!b)),
            (UnOp::BitNot, Expr::Int(n)) => Some(Expr::Int(!n)),
            _ => None,
        },
        Expr::Binary { op, lhs, rhs } => match (lhs.as_ref(), rhs.as_ref()) {
            (Expr::Int(a), Expr::Int(b)) => match op {
                BinOp::Add => Some(Expr::Int(a.wrapping_add(*b))),
                BinOp::Sub => Some(Expr::Int(a.wrapping_sub(*b))),
                BinOp::Mul => Some(Expr::Int(a.wrapping_mul(*b))),
                BinOp::Div if *b != 0 && !(*a == i64::MIN && *b == -1) => {
                    Some(Expr::Int(a.wrapping_div(*b)))
                }
                BinOp::FloorDiv if *b != 0 && !(*a == i64::MIN && *b == -1) => {
                    let q = a / b;
                    let r = a % b;
                    Some(Expr::Int(if r != 0 && ((a ^ b) < 0) { q - 1 } else { q }))
                }
                BinOp::Mod if *b != 0 && !(*a == i64::MIN && *b == -1) => {
                    Some(Expr::Int(a.wrapping_rem(*b)))
                }
                BinOp::BitAnd => Some(Expr::Int(a & b)),
                BinOp::BitOr => Some(Expr::Int(a | b)),
                BinOp::BitXor => Some(Expr::Int(a ^ b)),
                BinOp::Shl if (0..64).contains(b) => Some(Expr::Int(a.wrapping_shl(*b as u32))),
                BinOp::Shr if (0..64).contains(b) => Some(Expr::Int(a.wrapping_shr(*b as u32))),
                BinOp::Eq => Some(Expr::Bool(a == b)),
                BinOp::Ne => Some(Expr::Bool(a != b)),
                BinOp::Lt => Some(Expr::Bool(a < b)),
                BinOp::Le => Some(Expr::Bool(a <= b)),
                BinOp::Gt => Some(Expr::Bool(a > b)),
                BinOp::Ge => Some(Expr::Bool(a >= b)),
                _ => None,
            },
            (Expr::Float(a), Expr::Float(b)) => match op {
                BinOp::Add => Some(Expr::Float(a + b)),
                BinOp::Sub => Some(Expr::Float(a - b)),
                BinOp::Mul => Some(Expr::Float(a * b)),
                BinOp::Div if *b != 0.0 => Some(Expr::Float(a / b)),
                BinOp::FloorDiv if *b != 0.0 => Some(Expr::Float((a / b).floor())),
                _ => None,
            },
            (Expr::Bool(a), Expr::Bool(b)) => match op {
                BinOp::And => Some(Expr::Bool(*a && *b)),
                BinOp::Or => Some(Expr::Bool(*a || *b)),
                BinOp::Eq => Some(Expr::Bool(a == b)),
                BinOp::Ne => Some(Expr::Bool(a != b)),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend_name(name: &str) -> String {
        name.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }

    #[test]
    fn dce_keeps_identifier_and_self_initializers() {
        let mut body = vec![
            Stmt::Let {
                name: "unused_missing".into(),
                mutable: false,
                ty: Type::Unknown,
                value: Expr::Ident("missing".into()),
            },
            Stmt::Let {
                name: "unused_self".into(),
                mutable: false,
                ty: Type::Unknown,
                value: Expr::SelfExpr,
            },
        ];
        dce_block(&mut body);
        assert_eq!(body.len(), 2);
    }

    #[test]
    fn cse_name_cannot_shadow_source_binding() {
        let mut prog = crate::parse_program(
            "fn f(x):\n    let _cse_0 = x + 99\n    return (x + 1) + (x + 1) + _cse_0\n",
        )
        .unwrap();
        optimize_program(&mut prog);
        let f = prog
            .iter()
            .find_map(|item| match item {
                Item::Fn(f) if f.name == "f" => Some(f),
                _ => None,
            })
            .unwrap();
        let names: Vec<&str> = f
            .body
            .iter()
            .filter_map(|stmt| match stmt {
                Stmt::Let { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(names.iter().filter(|name| **name == "_cse_0").count(), 1);
        let generated = names
            .iter()
            .find(|name| name.starts_with("#cse_"))
            .expect("CSE should create a generated binding");
        assert_ne!(backend_name(generated), backend_name("_cse_0"));
    }

    #[test]
    fn constant_folding_uses_64bit_operands_and_keeps_zero_divisors() {
        let edge = 1i64 << 48;
        assert!(matches!(
            try_fold(&Expr::Binary {
                op: BinOp::Div,
                lhs: Box::new(Expr::Int(edge + 4)),
                rhs: Box::new(Expr::Int(2)),
            }),
            Some(Expr::Int(v)) if v == (1i64 << 47) + 2
        ));
        assert!(matches!(
            try_fold(&Expr::Binary {
                op: BinOp::Mod,
                lhs: Box::new(Expr::Int(edge + 4)),
                rhs: Box::new(Expr::Int(3)),
            }),
            Some(Expr::Int(v)) if v == (edge + 4) % 3
        ));
        assert!(matches!(
            try_fold(&Expr::Binary {
                op: BinOp::Div,
                lhs: Box::new(Expr::Int(1)),
                rhs: Box::new(Expr::Int(edge)),
            }),
            Some(Expr::Int(0))
        ));
        assert!(try_fold(&Expr::Binary {
            op: BinOp::Div,
            lhs: Box::new(Expr::Int(1)),
            rhs: Box::new(Expr::Int(0)),
        })
        .is_none());
        assert!(try_fold(&Expr::Binary {
            op: BinOp::Mod,
            lhs: Box::new(Expr::Int(1)),
            rhs: Box::new(Expr::Int(0)),
        })
        .is_none());
        assert!(matches!(
            try_fold(&Expr::Unary {
                op: UnOp::Neg,
                expr: Box::new(Expr::Int(1i64 << 47)),
            }),
            Some(Expr::Int(n)) if n == -(1i64 << 47)
        ));
    }

    #[test]
    fn mixed_int_float_equality_folds_with_coercion() {
        // OPT-1 regression: 1 == 1.0 must fold to true. The interpreter
        // (values_eq) and the runtime (lumen_rt.c vals_eq) both coerce, so the
        // old `Some(false)` fold changed program semantics under optimization.
        let fold_eq = |lhs: Expr, rhs: Expr| {
            try_fold(&Expr::Binary {
                op: BinOp::Eq,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            })
        };
        let fold_ne = |lhs: Expr, rhs: Expr| {
            try_fold(&Expr::Binary {
                op: BinOp::Ne,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            })
        };
        assert!(matches!(
            fold_eq(Expr::Int(1), Expr::Float(1.0)),
            Some(Expr::Bool(true))
        ));
        assert!(matches!(
            fold_eq(Expr::Float(1.0), Expr::Int(1)),
            Some(Expr::Bool(true))
        ));
        assert!(matches!(
            fold_eq(Expr::Int(1), Expr::Float(1.5)),
            Some(Expr::Bool(false))
        ));
        assert!(matches!(
            fold_eq(Expr::Float(2.5), Expr::Int(3)),
            Some(Expr::Bool(false))
        ));
        assert!(matches!(
            fold_ne(Expr::Int(1), Expr::Float(1.0)),
            Some(Expr::Bool(false))
        ));
        // Full 64-bit integers no longer wrap at 48 bits.
        let edge = 1i64 << 48;
        assert!(matches!(
            fold_eq(Expr::Int(edge), Expr::Float(0.0)),
            Some(Expr::Bool(false))
        ));
        assert!(matches!(
            fold_eq(Expr::Int(edge), Expr::Float(edge as f64)),
            Some(Expr::Bool(true))
        ));
    }

    #[test]
    fn native_opt_preserves_64bit_folds_prunes_dead_branch_and_inlines_nogc() {
        let big = 1i64 << 50; // exceeds 48-bit boxed range; @nogc keeps full 64-bit value
        let src = format!(
            "@nogc\n@inline\nfn sq_plus_one(x: i64) -> i64:\n    return x * x + 1\n\n\
             @nogc\nfn entry(v: i64) -> i64:\n    let k = {big} + 7\n    if false:\n        return 999\n    return sq_plus_one(v) + k * 1 + 0\n"
        );
        let mut prog = crate::parse_program(&src).unwrap();
        optimize_program(&mut prog);
        let dbg = format!("{prog:?}");
        assert!(dbg.contains(&format!("Int({})", big + 7)), "prog:\n{dbg}");
        assert!(!dbg.contains("Int(999)"), "prog still has Int(999):\n{dbg}");
        assert!(!dbg.contains("sq_plus_one(v)") && dbg.contains("Mul"), "prog:\n{dbg}");
    }
}
