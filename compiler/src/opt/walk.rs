//! Visiting expressions.

use super::*;

pub(super) fn walk_expr(e: &Expr, f: &mut dyn FnMut(&Expr)) {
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
