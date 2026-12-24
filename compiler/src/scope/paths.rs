//! What a block can do to one variable.
use super::*;

/// Whether some path through a loop's `body` assigns `name` before it reads it.
/// If none does, a read in the body cannot find a value from an earlier round.
pub(super) fn can_assign(body: &mut [Stmt], name: &str) -> bool {
    follow(body, name).0
}

/// Whether some path assigns `name` without reading it first, and whether some
/// path reaches the end without doing either.
fn follow(block: &mut [Stmt], name: &str) -> (bool, bool) {
    let mut assigns = false;
    for s in block {
        match s {
            Stmt::Let { name: n, value, .. } | Stmt::Assign { target: Expr::Ident(n), value } => {
                if reads(value, name) {
                    return (assigns, false);
                }
                if n == name {
                    return (true, false);
                }
            }
            Stmt::If { cond, then, elifs, els } => {
                if reads(cond, name) {
                    return (assigns, false);
                }
                let mut ends = vec![follow(then, name)];
                let mut goes_on = true;
                for (c, b) in elifs {
                    goes_on = goes_on && !reads(c, name);
                    if goes_on {
                        ends.push(follow(b, name));
                    }
                }
                if goes_on {
                    ends.push(els.as_mut().map_or((false, true), |b| follow(b, name)));
                }
                assigns |= ends.iter().any(|e| e.0);
                if !ends.iter().any(|e| e.1) {
                    return (assigns, false);
                }
            }
            Stmt::While { cond, body } => {
                if reads(cond, name) {
                    return (assigns, false);
                }
                assigns |= follow(body, name).0;
            }
            Stmt::For { var, iter, body } => {
                if reads(iter, name) {
                    return (assigns, false);
                }
                assigns |= var == name || follow(body, name).0;
            }
            Stmt::Try { body, catch_var, catch_body } => {
                let (first, first_ends) = follow(body, name);
                let (second, second_ends) = follow(catch_body, name);
                assigns |= first || second || catch_var == name;
                if !first_ends && !second_ends {
                    return (assigns, false);
                }
            }
            Stmt::Unsafe(b) => {
                let (inner, ends) = follow(b, name);
                assigns |= inner;
                if !ends {
                    return (assigns, false);
                }
            }
            Stmt::Defer(_) | Stmt::ErrDefer(_) | Stmt::SrcLine(_) | Stmt::Yield(None) => {}
            Stmt::Return(_) | Stmt::Raise(_) | Stmt::Break | Stmt::Continue => return (assigns, false),
            Stmt::Assign { .. } | Stmt::DerefAssign { .. } | Stmt::ExprStmt(_) | Stmt::Yield(Some(_)) => {
                let read = |p| match p {
                    Part::Expr(e) => reads(e, name),
                    Part::Block(_) => false,
                };
                if parts(s).into_iter().any(read) {
                    return (assigns, false);
                }
            }
        }
    }
    (assigns, true)
}

/// Whether evaluating `e` always reads `name`.
fn reads(e: &mut Expr, name: &str) -> bool {
    match e {
        Expr::Ident(n) => n == name,
        Expr::Binary { op: BinOp::And | BinOp::Or | BinOp::Coalesce, lhs, .. } => reads(lhs, name),
        Expr::IfElse { cond, .. } => reads(cond, name),
        Expr::ListComp { iter, .. } => reads(iter, name),
        _ => {
            let mut found = false;
            children(e, &mut |c| found |= reads(c, name));
            found
        }
    }
}

/// Rename a variable of a function. Nothing inside binds `from` again: it is
/// the name of a module's variable, which only this function's own can have.
pub(super) fn rename(block: &mut [Stmt], from: &str, to: &str) {
    for s in block {
        if let Stmt::Let { name, .. } | Stmt::For { var: name, .. } | Stmt::Try { catch_var: name, .. } = s {
            if name == from {
                *name = to.to_string();
            }
        }
        for part in parts(s) {
            match part {
                Part::Expr(e) => rename_in(e, from, to),
                Part::Block(b) => rename(b, from, to),
            }
        }
    }
}

fn rename_in(e: &mut Expr, from: &str, to: &str) {
    match e {
        Expr::Ident(n) if n == from => *n = to.to_string(),
        Expr::Lambda { body, .. } => rename(body, from, to),
        _ => children(e, &mut |c| rename_in(c, from, to)),
    }
}
