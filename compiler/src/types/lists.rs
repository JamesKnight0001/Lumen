//! Lists that hold only numbers.

use super::*;

#[derive(Default)]
pub(super) struct FlistFacts {
    pub(super) bad_use: HashSet<String>,

    pub(super) pushes: Vec<(String, Expr)>,

    pub(super) index_stores: Vec<(String, Expr)>,
}

pub(super) fn flist_collect(body: &[Stmt]) -> FlistFacts {
    let mut facts = FlistFacts::default();
    for st in body {
        flist_stmt(st, &mut facts);
    }
    facts
}

pub(super) fn flist_bad(e: &Expr, facts: &mut FlistFacts) {
    match e {
        Expr::Ident(n) => {
            facts.bad_use.insert(n.clone());
        }
        Expr::Unary { expr, .. } | Expr::Deref(expr) => flist_bad(expr, facts),
        Expr::Binary { lhs, rhs, .. } => {
            flist_bad(lhs, facts);
            flist_bad(rhs, facts);
        }
        Expr::Call { callee, args } => {
            flist_bad(callee, facts);
            for a in args {
                flist_bad(a, facts);
            }
        }
        Expr::NamedCall { callee, args } => {
            flist_bad(callee, facts);
            for (_, a) in args {
                flist_bad(a, facts);
            }
        }
        Expr::Method { obj, args, .. } => {
            flist_bad(obj, facts);
            for a in args {
                flist_bad(a, facts);
            }
        }
        Expr::Field { obj, .. } => flist_bad(obj, facts),
        Expr::Index { obj, index } => {
            if !matches!(&**obj, Expr::Ident(_)) {
                flist_bad(obj, facts);
            }
            flist_bad(index, facts);
        }
        Expr::Slice { obj, lo, hi } => {
            flist_bad(obj, facts);
            if let Some(lo) = lo {
                flist_bad(lo, facts);
            }
            if let Some(hi) = hi {
                flist_bad(hi, facts);
            }
        }
        Expr::List(xs) => {
            for x in xs {
                flist_bad(x, facts);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                flist_bad(k, facts);
                flist_bad(v, facts);
            }
        }
        Expr::Range { lo, hi } => {
            flist_bad(lo, facts);
            flist_bad(hi, facts);
        }
        Expr::IfElse { cond, then, els } => {
            flist_bad(cond, facts);
            flist_bad(then, facts);
            flist_bad(els, facts);
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            flist_bad(elem, facts);
            flist_bad(iter, facts);
            if let Some(c) = cond {
                flist_bad(c, facts);
            }
        }
        Expr::Closure { captures, .. } => {
            for c in captures {
                flist_bad(c, facts);
            }
        }
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(pe) = p {
                    flist_bad(pe, facts);
                }
            }
        }
        Expr::Lambda { .. } => {}
        _ => {}
    }
}

pub(super) fn flist_visit(e: &Expr, facts: &mut FlistFacts) {
    match e {
        Expr::Index { obj, index } => {
            if let Expr::Ident(_) = &**obj {
                flist_visit(index, facts);
            } else {
                flist_visit(obj, facts);
                flist_visit(index, facts);
            }
        }

        Expr::Method { obj, name, args } => {
            // Only len/push on a bare identifier are safe receivers. push args are
            // recorded so the verdict loop can require floats; anything else poisons it.
            let receiver_safe =
                matches!(&**obj, Expr::Ident(_)) && (name == "len" || name == "push");
            if receiver_safe {
                if name == "push" {
                    if let Expr::Ident(n) = &**obj {
                        for a in args {
                            facts.pushes.push((n.clone(), a.clone()));
                        }
                    }
                }

                for a in args {
                    flist_visit(a, facts);
                }
            } else {
                flist_bad(obj, facts);
                for a in args {
                    flist_bad(a, facts);
                }
            }
        }

        Expr::Ident(n) => {
            facts.bad_use.insert(n.clone());
        }

        Expr::Unary { expr, .. } | Expr::Deref(expr) => flist_visit(expr, facts),
        Expr::Binary { lhs, rhs, .. } => {
            flist_visit(lhs, facts);
            flist_visit(rhs, facts);
        }
        Expr::Call { callee, args } => {
            flist_bad(callee, facts);
            for a in args {
                flist_bad(a, facts);
            }
        }
        Expr::NamedCall { callee, args } => {
            flist_bad(callee, facts);
            for (_, a) in args {
                flist_bad(a, facts);
            }
        }
        Expr::Field { obj, .. } => flist_bad(obj, facts),
        Expr::Slice { obj, lo, hi } => {
            flist_bad(obj, facts);
            if let Some(lo) = lo {
                flist_bad(lo, facts);
            }
            if let Some(hi) = hi {
                flist_bad(hi, facts);
            }
        }
        Expr::List(xs) => {
            for x in xs {
                flist_bad(x, facts);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                flist_bad(k, facts);
                flist_bad(v, facts);
            }
        }
        Expr::Range { lo, hi } => {
            flist_bad(lo, facts);
            flist_bad(hi, facts);
        }
        Expr::IfElse { cond, then, els } => {
            flist_bad(cond, facts);
            flist_bad(then, facts);
            flist_bad(els, facts);
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            flist_bad(elem, facts);
            flist_bad(iter, facts);
            if let Some(c) = cond {
                flist_bad(c, facts);
            }
        }
        Expr::Closure { captures, .. } => {
            for c in captures {
                flist_bad(c, facts);
            }
        }
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(pe) = p {
                    flist_bad(pe, facts);
                }
            }
        }
        _ => {}
    }
}

pub(super) fn flist_stmt(st: &Stmt, facts: &mut FlistFacts) {
    match st {
        Stmt::Let { value, .. } => flist_visit(value, facts),
        Stmt::Assign { target, value } => match target {
            Expr::Index { obj, index } => {
                if let Expr::Ident(n) = &**obj {
                    facts.index_stores.push((n.clone(), value.clone()));
                    flist_visit(index, facts);
                } else {
                    flist_visit(obj, facts);
                    flist_visit(index, facts);
                }
                flist_visit(value, facts);
            }

            Expr::Ident(_) => flist_visit(value, facts),

            other => {
                flist_visit(other, facts);
                flist_visit(value, facts);
            }
        },
        Stmt::DerefAssign { ptr, value } => {
            flist_bad(ptr, facts);
            flist_bad(value, facts);
        }
        Stmt::ExprStmt(e) => flist_visit(e, facts),
        Stmt::Return(Some(e)) => {
            // Returning a value lets it escape this function under an unknown
            // type, so any var in the returned expression is poisoned.
            flist_bad(e, facts);
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            flist_visit(cond, facts);
            for s in then {
                flist_stmt(s, facts);
            }
            for (c, b) in elifs {
                flist_visit(c, facts);
                for s in b {
                    flist_stmt(s, facts);
                }
            }
            if let Some(b) = els {
                for s in b {
                    flist_stmt(s, facts);
                }
            }
        }
        Stmt::While { cond, body } => {
            flist_visit(cond, facts);
            for s in body {
                flist_stmt(s, facts);
            }
        }
        Stmt::For { iter, body, .. } => {
            flist_visit(iter, facts);
            for s in body {
                flist_stmt(s, facts);
            }
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            for s in body {
                flist_stmt(s, facts);
            }
            for s in catch_body {
                flist_stmt(s, facts);
            }
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            for s in body {
                flist_stmt(s, facts);
            }
        }
        Stmt::Raise(e) => flist_visit(e, facts),
        _ => {}
    }
}

pub(super) fn flist_ok(
    e: &Expr,
    func: &str,
    fvars: &HashMap<String, HashSet<String>>,
    fret: &HashSet<String>,
    flist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    match e {
        Expr::List(elems) => elems
            .iter()
            .all(|el| is_fexpr(el, func, fvars, fret, flist, env)),
        Expr::ListComp { elem, var, .. } => {
            let _ = var;
            is_fexpr(elem, func, fvars, fret, flist, env)
        }
        Expr::Ident(n) => flist.get(func).is_some_and(|s| s.contains(n)),
        Expr::Call { callee, .. } => {
            matches!(&**callee, Expr::Ident(n) if env.fns.contains(n) && fret.contains(n))
        }
        _ => false,
    }
}

// Int analogue of flist_ok: an assignment RHS that produces a valid int-list.
pub(super) fn ilist_ok(
    e: &Expr,
    func: &str,
    ivars: &HashMap<String, HashSet<String>>,
    iret: &HashSet<String>,
    ilist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    match e {
        Expr::List(elems) => elems
            .iter()
            .all(|el| is_iexpr(el, func, ivars, iret, ilist, env)),
        Expr::ListComp { elem, var, .. } => {
            let _ = var;
            is_iexpr(elem, func, ivars, iret, ilist, env)
        }
        Expr::Ident(n) => ilist.get(func).is_some_and(|s| s.contains(n)),
        Expr::Call { callee, .. } => {
            matches!(&**callee, Expr::Ident(n) if env.fns.contains(n) && iret.contains(n))
        }
        // A bare integer range `lo..hi` builds an int list.
        Expr::Range { .. } => true,
        _ => false,
    }
}

pub(super) fn flist_val(
    e: &Expr,
    caller: &str,
    flist: &HashMap<String, HashSet<String>>,
    flist_ret: &HashSet<String>,
    fns: &HashSet<String>,
) -> bool {
    match e {
        Expr::Ident(n) => flist.get(caller).is_some_and(|s| s.contains(n)),
        Expr::Call { callee, .. } => {
            matches!(&**callee, Expr::Ident(n) if fns.contains(n) && flist_ret.contains(n))
        }
        _ => false,
    }
}

pub(super) fn returns_flist(
    body: &[Stmt],
    func: &str,
    flist: &HashMap<String, HashSet<String>>,
    flist_ret: &HashSet<String>,
    fns: &HashSet<String>,
) -> bool {
    let mut any = false;
    let mut ok = true;
    walk_returns(body, &mut |e: &Option<Expr>| {
        any = true;
        match e {
            Some(val) => {
                if !flist_val(val, func, flist, flist_ret, fns) {
                    ok = false;
                }
            }
            None => ok = false,
        }
    });
    ok && any && matches!(body.last(), Some(Stmt::Return(_)))
}

// Int-list analogues of flist_val / returns_flist. Element type is enforced at
// the writes (is_iexpr); here we only track expressions yielding a proven int-list.
pub(super) fn ilist_val(
    e: &Expr,
    caller: &str,
    ilist: &HashMap<String, HashSet<String>>,
    ilist_ret: &HashSet<String>,
    fns: &HashSet<String>,
) -> bool {
    match e {
        Expr::Ident(n) => ilist.get(caller).is_some_and(|s| s.contains(n)),
        Expr::Call { callee, .. } => {
            matches!(&**callee, Expr::Ident(n) if fns.contains(n) && ilist_ret.contains(n))
        }
        _ => false,
    }
}

pub(super) fn returns_ilist(
    body: &[Stmt],
    func: &str,
    ilist: &HashMap<String, HashSet<String>>,
    ilist_ret: &HashSet<String>,
    fns: &HashSet<String>,
) -> bool {
    let mut any = false;
    let mut ok = true;
    walk_returns(body, &mut |e: &Option<Expr>| {
        any = true;
        match e {
            Some(val) => {
                if !ilist_val(val, func, ilist, ilist_ret, fns) {
                    ok = false;
                }
            }
            None => ok = false,
        }
    });
    ok && any && matches!(body.last(), Some(Stmt::Return(_)))
}
