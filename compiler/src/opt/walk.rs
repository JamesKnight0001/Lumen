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

pub(super) fn expr_match(e: &Expr, key: &str) -> bool {
    structural_key(e).as_deref() == Some(key)
}

pub(super) fn structural_key(e: &Expr) -> Option<String> {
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

pub(super) fn walk_kids(e: &Expr, f: &mut dyn FnMut(&Expr)) {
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

pub(super) fn walk_kidsm(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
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

pub(super) fn each_expr(s: &mut Stmt, f: &mut dyn FnMut(&mut Expr)) {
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
