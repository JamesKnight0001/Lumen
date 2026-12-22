//! Names a program binds.

use super::*;

/// Every name the program binds: functions, types, statics, constants,
/// externs, import aliases, parameters, `let`, loop and catch variables,
/// assignment targets, and comprehension and lambda variables. A builtin
/// whose name is absent cannot be shadowed anywhere.
pub(super) fn program_binders(prog: &Program) -> HashSet<String> {
    let mut b = HashSet::new();
    let fn_def = |f: &crate::ast::FnDef, b: &mut HashSet<String>| {
        b.insert(f.name.clone());
        for p in &f.params {
            b.insert(p.name.clone());
            if let Some(d) = &p.default {
                binders_expr(d, b);
            }
        }
        binders_stmts(&f.body, b);
    };
    for item in prog {
        match item {
            Item::Fn(f) => fn_def(f, &mut b),
            Item::Struct(s) => {
                b.insert(s.name.clone());
                for m in &s.methods {
                    fn_def(m, &mut b);
                }
            }
            Item::Enum(e) => {
                b.insert(e.name.clone());
            }
            Item::TypeAlias { name, .. } => {
                b.insert(name.clone());
            }
            Item::Trait(t) => {
                b.insert(t.name.clone());
                for m in &t.methods {
                    b.insert(m.name.clone());
                    for p in &m.params {
                        b.insert(p.name.clone());
                    }
                    if let Some(body) = &m.default_body {
                        binders_stmts(body, &mut b);
                    }
                }
            }
            Item::Const { name, value, .. } | Item::Static { name, value, .. } => {
                b.insert(name.clone());
                binders_expr(value, &mut b);
            }
            Item::ExternBlock(x) => {
                for f in &x.fns {
                    b.insert(f.name.clone());
                }
                for s in &x.statics {
                    b.insert(s.name.clone());
                }
            }
            Item::Import(i) => {
                if let Some(a) = &i.alias {
                    b.insert(a.clone());
                }
                for n in &i.names {
                    b.insert(n.clone());
                }
                for (n, a) in &i.name_aliases {
                    b.insert(n.clone());
                    b.insert(a.clone());
                }
            }
            Item::Stmt(st) => binders_stmt(st, &mut b),
        }
    }
    b
}

pub(super) fn binders_stmts(body: &[Stmt], b: &mut HashSet<String>) {
    for st in body {
        binders_stmt(st, b);
    }
}

pub(super) fn binders_stmt(st: &Stmt, b: &mut HashSet<String>) {
    match st {
        Stmt::Let { name, value, .. } => {
            b.insert(name.clone());
            binders_expr(value, b);
        }
        Stmt::Assign { target, value } => {
            if let Expr::Ident(n) = target {
                b.insert(n.clone());
            }
            binders_expr(target, b);
            binders_expr(value, b);
        }
        Stmt::DerefAssign { ptr, value } => {
            binders_expr(ptr, b);
            binders_expr(value, b);
        }
        Stmt::ExprStmt(e) | Stmt::Raise(e) => binders_expr(e, b),
        Stmt::Return(v) | Stmt::Yield(v) => {
            if let Some(e) = v {
                binders_expr(e, b);
            }
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            binders_expr(cond, b);
            binders_stmts(then, b);
            for (c, body) in elifs {
                binders_expr(c, b);
                binders_stmts(body, b);
            }
            if let Some(body) = els {
                binders_stmts(body, b);
            }
        }
        Stmt::While { cond, body } => {
            binders_expr(cond, b);
            binders_stmts(body, b);
        }
        Stmt::For { var, iter, body } => {
            b.insert(var.clone());
            binders_expr(iter, b);
            binders_stmts(body, b);
        }
        Stmt::Try {
            body,
            catch_var,
            catch_body,
        } => {
            b.insert(catch_var.clone());
            binders_stmts(body, b);
            binders_stmts(catch_body, b);
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => binders_stmts(body, b),
        Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
    }
}

// Exhaustive on purpose: a new expression kind that binds a name must add it.
pub(super) fn binders_expr(e: &Expr, b: &mut HashSet<String>) {
    match e {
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
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(x) = p {
                    binders_expr(x, b);
                }
            }
        }
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Await(expr)
        | Expr::Cast { expr, .. } => binders_expr(expr, b),
        Expr::TypeApp { callee, .. } => binders_expr(callee, b),
        Expr::Field { obj, .. } => binders_expr(obj, b),
        Expr::InlineAsm { inputs: xs, .. }
        | Expr::List(xs)
        | Expr::Closure { captures: xs, .. } => {
            for x in xs {
                binders_expr(x, b);
            }
        }
        Expr::Binary { lhs, rhs, .. } | Expr::Range { lo: lhs, hi: rhs } => {
            binders_expr(lhs, b);
            binders_expr(rhs, b);
        }
        Expr::Index { obj, index } => {
            binders_expr(obj, b);
            binders_expr(index, b);
        }
        Expr::Call { callee: f, args } | Expr::Method { obj: f, args, .. } => {
            binders_expr(f, b);
            for a in args {
                binders_expr(a, b);
            }
        }
        Expr::NamedCall { callee, args } => {
            binders_expr(callee, b);
            for (_, a) in args {
                binders_expr(a, b);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                binders_expr(k, b);
                binders_expr(v, b);
            }
        }
        Expr::IfElse { cond, then, els } => {
            binders_expr(cond, b);
            binders_expr(then, b);
            binders_expr(els, b);
        }
        Expr::ListComp {
            elem,
            var,
            iter,
            cond,
        } => {
            b.insert(var.clone());
            binders_expr(elem, b);
            binders_expr(iter, b);
            if let Some(c) = cond {
                binders_expr(c, b);
            }
        }
        Expr::Slice { obj, lo, hi } => {
            binders_expr(obj, b);
            for x in [lo, hi].into_iter().flatten() {
                binders_expr(x, b);
            }
        }
        Expr::Lambda { params, body } => {
            for p in params {
                b.insert(p.clone());
            }
            binders_stmts(body, b);
        }
    }
}
