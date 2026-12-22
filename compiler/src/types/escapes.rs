//! Functions used as values, and calls.

use super::*;

// Functions whose name is used as a value (arg, closure capture) not directly
// called: callable with unseen args, so their typed-param assumptions are unsound.
pub(super) fn escaped_fns(fns: &[FnView], top_stmts: &[&Stmt], fn_names: &HashSet<String>) -> HashSet<String> {
    let mut escaped: HashSet<String> = HashSet::new();
    fn ve(e: &Expr, fn_names: &HashSet<String>, out: &mut HashSet<String>) {
        match e {
            Expr::Ident(n) => {
                if fn_names.contains(n) {
                    out.insert(n.clone());
                }
            }
            Expr::Call { callee, args } => {
                if !matches!(&**callee, Expr::Ident(_)) {
                    ve(callee, fn_names, out);
                }
                for a in args {
                    ve(a, fn_names, out);
                }
            }
            Expr::Closure { fn_name, captures } => {
                if fn_names.contains(fn_name) {
                    out.insert(fn_name.clone());
                }
                for c in captures {
                    ve(c, fn_names, out);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                ve(lhs, fn_names, out);
                ve(rhs, fn_names, out);
            }
            Expr::Unary { expr, .. }
            | Expr::Deref(expr)
            | Expr::AddrOf(expr)
            | Expr::Cast { expr, .. } => ve(expr, fn_names, out),
            Expr::InlineAsm { inputs, .. } => {
                for a in inputs {
                    ve(a, fn_names, out);
                }
            }
            Expr::TypeApp { callee, .. } => ve(callee, fn_names, out),
            Expr::Lambda { body, .. } => {
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Expr::IfElse { cond, then, els } => {
                ve(cond, fn_names, out);
                ve(then, fn_names, out);
                ve(els, fn_names, out);
            }
            Expr::ListComp {
                elem, iter, cond, ..
            } => {
                ve(elem, fn_names, out);
                ve(iter, fn_names, out);
                if let Some(c) = cond {
                    ve(c, fn_names, out);
                }
            }
            Expr::Method { obj, args, .. } => {
                ve(obj, fn_names, out);
                for a in args {
                    ve(a, fn_names, out);
                }
            }
            Expr::Index { obj, index } => {
                ve(obj, fn_names, out);
                ve(index, fn_names, out);
            }
            Expr::List(xs) => {
                for x in xs {
                    ve(x, fn_names, out);
                }
            }
            Expr::NamedCall { callee, args } => {
                ve(callee, fn_names, out);
                for (_, a) in args {
                    ve(a, fn_names, out);
                }
            }
            Expr::Field { obj, .. } => ve(obj, fn_names, out),
            Expr::Range { lo, hi } => {
                ve(lo, fn_names, out);
                ve(hi, fn_names, out);
            }
            Expr::Slice { obj, lo, hi } => {
                ve(obj, fn_names, out);
                if let Some(lo) = lo {
                    ve(lo, fn_names, out);
                }
                if let Some(hi) = hi {
                    ve(hi, fn_names, out);
                }
            }
            Expr::Map(kvs) => {
                for (k, v) in kvs {
                    ve(k, fn_names, out);
                    ve(v, fn_names, out);
                }
            }
            Expr::FStr(parts) => {
                for p in parts {
                    if let FStrPart::Expr(pe) = p {
                        ve(pe, fn_names, out);
                    }
                }
            }
            _ => {}
        }
    }
    fn vs(st: &Stmt, fn_names: &HashSet<String>, out: &mut HashSet<String>) {
        match st {
            Stmt::Let { value, .. } | Stmt::ExprStmt(value) | Stmt::Return(Some(value)) => {
                ve(value, fn_names, out)
            }
            Stmt::Assign { target, value } => {
                ve(target, fn_names, out);
                ve(value, fn_names, out);
            }
            Stmt::DerefAssign { ptr, value } => {
                ve(ptr, fn_names, out);
                ve(value, fn_names, out);
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                ve(cond, fn_names, out);
                for s in then {
                    vs(s, fn_names, out);
                }
                for (c, b) in elifs {
                    ve(c, fn_names, out);
                    for s in b {
                        vs(s, fn_names, out);
                    }
                }
                if let Some(b) = els {
                    for s in b {
                        vs(s, fn_names, out);
                    }
                }
            }
            Stmt::While { cond, body } => {
                ve(cond, fn_names, out);
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::For { iter, body, .. } => {
                ve(iter, fn_names, out);
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                for s in body {
                    vs(s, fn_names, out);
                }
                for s in catch_body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::Raise(e) => ve(e, fn_names, out),
            _ => {}
        }
    }
    for f in fns {
        for st in f.body {
            vs(st, fn_names, &mut escaped);
        }
    }
    for st in top_stmts {
        vs(st, fn_names, &mut escaped);
    }
    escaped
}

pub(super) fn fn_refs(body: &[Stmt], fn_names: &HashSet<String>, out: &mut HashSet<String>) {
    fn ve(e: &Expr, fn_names: &HashSet<String>, out: &mut HashSet<String>) {
        match e {
            Expr::Ident(n) => {
                if fn_names.contains(n) {
                    out.insert(n.clone());
                }
            }
            Expr::Closure { fn_name, captures } => {
                if fn_names.contains(fn_name) {
                    out.insert(fn_name.clone());
                }
                for c in captures {
                    ve(c, fn_names, out);
                }
            }
            Expr::Call { callee, args } => {
                ve(callee, fn_names, out);
                for a in args {
                    ve(a, fn_names, out);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                ve(lhs, fn_names, out);
                ve(rhs, fn_names, out);
            }
            Expr::Unary { expr, .. }
            | Expr::Deref(expr)
            | Expr::AddrOf(expr)
            | Expr::Cast { expr, .. } => ve(expr, fn_names, out),
            Expr::InlineAsm { inputs, .. } => {
                for a in inputs {
                    ve(a, fn_names, out);
                }
            }
            Expr::TypeApp { callee, .. } => ve(callee, fn_names, out),
            Expr::Lambda { body, .. } => {
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Expr::IfElse { cond, then, els } => {
                ve(cond, fn_names, out);
                ve(then, fn_names, out);
                ve(els, fn_names, out);
            }
            Expr::ListComp {
                elem, iter, cond, ..
            } => {
                ve(elem, fn_names, out);
                ve(iter, fn_names, out);
                if let Some(c) = cond {
                    ve(c, fn_names, out);
                }
            }
            Expr::Method { obj, args, .. } => {
                ve(obj, fn_names, out);
                for a in args {
                    ve(a, fn_names, out);
                }
            }
            Expr::Index { obj, index } => {
                ve(obj, fn_names, out);
                ve(index, fn_names, out);
            }
            Expr::List(xs) => {
                for x in xs {
                    ve(x, fn_names, out);
                }
            }
            Expr::NamedCall { callee, args } => {
                ve(callee, fn_names, out);
                for (_, a) in args {
                    ve(a, fn_names, out);
                }
            }
            Expr::Field { obj, .. } => ve(obj, fn_names, out),
            Expr::Range { lo, hi } => {
                ve(lo, fn_names, out);
                ve(hi, fn_names, out);
            }
            Expr::Slice { obj, lo, hi } => {
                ve(obj, fn_names, out);
                if let Some(lo) = lo {
                    ve(lo, fn_names, out);
                }
                if let Some(hi) = hi {
                    ve(hi, fn_names, out);
                }
            }
            Expr::Map(kvs) => {
                for (k, v) in kvs {
                    ve(k, fn_names, out);
                    ve(v, fn_names, out);
                }
            }
            Expr::FStr(parts) => {
                for p in parts {
                    if let FStrPart::Expr(pe) = p {
                        ve(pe, fn_names, out);
                    }
                }
            }
            _ => {}
        }
    }
    fn vs(st: &Stmt, fn_names: &HashSet<String>, out: &mut HashSet<String>) {
        match st {
            Stmt::Let { value, .. } | Stmt::ExprStmt(value) | Stmt::Return(Some(value)) => {
                ve(value, fn_names, out)
            }
            Stmt::Assign { target, value } => {
                ve(target, fn_names, out);
                ve(value, fn_names, out);
            }
            Stmt::DerefAssign { ptr, value } => {
                ve(ptr, fn_names, out);
                ve(value, fn_names, out);
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                ve(cond, fn_names, out);
                for s in then {
                    vs(s, fn_names, out);
                }
                for (c, b) in elifs {
                    ve(c, fn_names, out);
                    for s in b {
                        vs(s, fn_names, out);
                    }
                }
                if let Some(b) = els {
                    for s in b {
                        vs(s, fn_names, out);
                    }
                }
            }
            Stmt::While { cond, body } => {
                ve(cond, fn_names, out);
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::For { iter, body, .. } => {
                ve(iter, fn_names, out);
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                for s in body {
                    vs(s, fn_names, out);
                }
                for s in catch_body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::Raise(e) => ve(e, fn_names, out),
            _ => {}
        }
    }
    for st in body {
        vs(st, fn_names, out);
    }
}

pub(super) fn collect_calls<'a>(body: &'a [Stmt], caller: &str, out: &mut Vec<CallSite<'a>>) {
    fn ve<'a>(e: &'a Expr, caller: &str, out: &mut Vec<CallSite<'a>>) {
        match e {
            Expr::Call { callee, args } => {
                if let Expr::Ident(name) = &**callee {
                    out.push(CallSite {
                        callee: name.clone(),
                        caller: caller.to_string(),
                        args: args.iter().collect(),
                    });
                }
                ve(callee, caller, out);
                for a in args {
                    ve(a, caller, out);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                ve(lhs, caller, out);
                ve(rhs, caller, out);
            }
            Expr::Unary { expr, .. } | Expr::Deref(expr) => ve(expr, caller, out),
            Expr::IfElse { cond, then, els } => {
                ve(cond, caller, out);
                ve(then, caller, out);
                ve(els, caller, out);
            }
            Expr::ListComp {
                elem, iter, cond, ..
            } => {
                ve(elem, caller, out);
                ve(iter, caller, out);
                if let Some(c) = cond {
                    ve(c, caller, out);
                }
            }
            Expr::Method { obj, args, .. } => {
                ve(obj, caller, out);
                for a in args {
                    ve(a, caller, out);
                }
            }
            Expr::Index { obj, index } => {
                ve(obj, caller, out);
                ve(index, caller, out);
            }
            Expr::List(xs) => {
                for x in xs {
                    ve(x, caller, out);
                }
            }
            Expr::NamedCall { callee, args } => {
                ve(callee, caller, out);
                for (_, a) in args {
                    ve(a, caller, out);
                }
            }
            Expr::Field { obj, .. } => ve(obj, caller, out),
            Expr::Range { lo, hi } => {
                ve(lo, caller, out);
                ve(hi, caller, out);
            }
            Expr::Slice { obj, lo, hi } => {
                ve(obj, caller, out);
                if let Some(lo) = lo {
                    ve(lo, caller, out);
                }
                if let Some(hi) = hi {
                    ve(hi, caller, out);
                }
            }
            Expr::Map(kvs) => {
                for (k, v) in kvs {
                    ve(k, caller, out);
                    ve(v, caller, out);
                }
            }
            Expr::FStr(parts) => {
                for p in parts {
                    if let FStrPart::Expr(pe) = p {
                        ve(pe, caller, out);
                    }
                }
            }
            _ => {}
        }
    }
    fn vs<'a>(st: &'a Stmt, caller: &str, out: &mut Vec<CallSite<'a>>) {
        match st {
            Stmt::Let { value, .. } | Stmt::ExprStmt(value) | Stmt::Return(Some(value)) => {
                ve(value, caller, out)
            }
            Stmt::Assign { target, value } => {
                ve(target, caller, out);
                ve(value, caller, out);
            }
            Stmt::DerefAssign { ptr, value } => {
                ve(ptr, caller, out);
                ve(value, caller, out);
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                ve(cond, caller, out);
                for s in then {
                    vs(s, caller, out);
                }
                for (c, b) in elifs {
                    ve(c, caller, out);
                    for s in b {
                        vs(s, caller, out);
                    }
                }
                if let Some(b) = els {
                    for s in b {
                        vs(s, caller, out);
                    }
                }
            }
            Stmt::While { cond, body } => {
                ve(cond, caller, out);
                for s in body {
                    vs(s, caller, out);
                }
            }
            Stmt::For { iter, body, .. } => {
                ve(iter, caller, out);
                for s in body {
                    vs(s, caller, out);
                }
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                for s in body {
                    vs(s, caller, out);
                }
                for s in catch_body {
                    vs(s, caller, out);
                }
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                for s in body {
                    vs(s, caller, out);
                }
            }
            Stmt::Raise(e) => ve(e, caller, out),
            _ => {}
        }
    }
    for st in body {
        vs(st, caller, out);
    }
}
