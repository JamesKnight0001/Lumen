//! Constants and dead code in native functions.

use super::*;

pub(super) fn opt_native_block(body: &mut Vec<Stmt>) -> bool {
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
                        if chosen.is_none() && rest_elifs.is_empty() {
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
                        let line = crate::ast::elif_line(&nt).0;
                        let rest = Stmt::If {
                            cond: nc,
                            then: nt,
                            elifs: rest_elifs,
                            els: els.take(),
                        };
                        Some(line.map(Stmt::SrcLine).into_iter().chain([rest]).collect())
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

pub(super) fn opt_native_stmt(s: &mut Stmt) -> bool {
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

pub(super) fn is_pure_native_atom(e: &Expr) -> bool {
    matches!(e, Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Ident(_))
}

pub(super) fn opt_native_expr(e: &mut Expr) -> bool {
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
            (BinOp::Add | BinOp::AddAssign, _, Expr::Int(0)) => {
                *e = (**lhs).clone();
                changed = true;
            }
            (BinOp::Add | BinOp::AddAssign, Expr::Int(0), _) => {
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

/// Puts constants, and the names of variables that never change, where they are
/// used. With `structs_are_values` a variable whose parts are used is not
/// replaced: `let b = a` makes a second struct, and `b.x = 1` leaves `a` alone.
pub(super) fn const_prop_fn(f: &mut FnDef, structs_are_values: bool) -> bool {
    let mut let_counts: HashMap<String, usize> = HashMap::new();
    let mut excluded: HashSet<String> = HashSet::new();
    let mut param_set: HashSet<String> = HashSet::new();
    for p in &f.params {
        param_set.insert(p.name.clone());
    }

    fn scan_expr_addrs(e: &Expr, excluded: &mut HashSet<String>, parts: bool) {
        walk_expr(e, &mut |sub| {
            let of = match sub {
                Expr::AddrOf(of) => of,
                Expr::Field { obj, .. } | Expr::Index { obj, .. } | Expr::Method { obj, .. } if parts => obj,
                _ => return,
            };
            if let Expr::Ident(n) = &**of {
                excluded.insert(n.clone());
            }
        });
    }

    fn scan_stmts(
        stmts: &[Stmt],
        let_counts: &mut HashMap<String, usize>,
        excluded: &mut HashSet<String>,
        parts: bool,
    ) {
        for s in stmts {
            collect_assigns(s, excluded);
            match s {
                Stmt::Let { name, mutable, value, .. } => {
                    *let_counts.entry(name.clone()).or_insert(0) += 1;
                    if *mutable {
                        excluded.insert(name.clone());
                    }
                    scan_expr_addrs(value, excluded, parts);
                }
                Stmt::Assign { target, value } => {
                    if let Expr::Ident(n) = target {
                        excluded.insert(n.clone());
                    } else {
                        scan_expr_addrs(target, excluded, parts);
                    }
                    scan_expr_addrs(value, excluded, parts);
                }
                Stmt::DerefAssign { ptr, value } => {
                    scan_expr_addrs(ptr, excluded, parts);
                    scan_expr_addrs(value, excluded, parts);
                }
                Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Raise(e) | Stmt::Yield(Some(e)) => {
                    scan_expr_addrs(e, excluded, parts);
                }
                Stmt::If { cond, then, elifs, els } => {
                    scan_expr_addrs(cond, excluded, parts);
                    scan_stmts(then, let_counts, excluded, parts);
                    for (c, b) in elifs {
                        scan_expr_addrs(c, excluded, parts);
                        scan_stmts(b, let_counts, excluded, parts);
                    }
                    if let Some(b) = els {
                        scan_stmts(b, let_counts, excluded, parts);
                    }
                }
                Stmt::While { cond, body } => {
                    scan_expr_addrs(cond, excluded, parts);
                    scan_stmts(body, let_counts, excluded, parts);
                }
                Stmt::For { var, iter, body } => {
                    excluded.insert(var.clone());
                    scan_expr_addrs(iter, excluded, parts);
                    scan_stmts(body, let_counts, excluded, parts);
                }
                Stmt::Try { body, catch_var, catch_body } => {
                    excluded.insert(catch_var.clone());
                    scan_stmts(body, let_counts, excluded, parts);
                    scan_stmts(catch_body, let_counts, excluded, parts);
                }
                Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => {
                    scan_stmts(b, let_counts, excluded, parts);
                }
                Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
            }
        }
    }

    scan_stmts(&f.body, &mut let_counts, &mut excluded, structs_are_values);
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

pub(super) fn is_const_prop_value(e: &Expr, immutable: &HashSet<String>, defined: &HashSet<String>) -> bool {
    match e {
        Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Nil | Expr::Str(_) => true,
        Expr::Ident(n) => immutable.contains(n) && defined.contains(n),
        _ => false,
    }
}

pub(super) fn subst_env_expr(e: &mut Expr, env: &HashMap<String, Expr>, changed: &mut bool) {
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

pub(super) fn const_prop_block(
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

pub(super) fn dce_functions(prog: &mut Program) -> bool {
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

pub(super) fn try_fold_native(e: &Expr) -> Option<Expr> {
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
                BinOp::Add | BinOp::AddAssign => a.checked_add(*b).map(Expr::Int),
                BinOp::Sub => a.checked_sub(*b).map(Expr::Int),
                BinOp::Mul => a.checked_mul(*b).map(Expr::Int),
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
                BinOp::Add | BinOp::AddAssign => Some(Expr::Float(a + b)),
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
