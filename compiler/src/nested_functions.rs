//! Functions inside other functions that `await` or `yield`.
//!
//! The parser makes a function without a name of `fn inner():` inside another
//! one. An `async fn` starts with a mark there, and a generator shows itself by
//! its `yield`. `lift.rs` moves both kinds out to the top level before
//! `async_lower.rs` turns every such function into a struct of its own.
//! Variables that they share with the function around them become cells, as
//! for any other nested function.

use crate::ast::*;
use crate::async_lower::stmt_list_has_yield;
use crate::builtin_names::{children, parts, Part};

/// No name of a program has a `#`. Passes that rename variables put their part
/// before it.
const ASYNC: &str = "#async";

/// Marks the body of a nested `async fn`.
pub(crate) fn mark_async(body: &mut Vec<Stmt>) {
    let mark = Stmt::Let { name: ASYNC.into(), mutable: false, ty: Type::Unknown, value: Expr::Nil };
    body.insert(0, mark);
}

fn is_mark(s: &Stmt) -> bool {
    matches!(s, Stmt::Let { name, .. } if name.ends_with(ASYNC))
}

/// Whether the body has the mark, which is taken away.
pub(crate) fn take_async_mark(body: &mut Vec<Stmt>) -> bool {
    let at = body.iter().position(is_mark);
    at.map(|i| body.remove(i)).is_some()
}

/// Whether a nested function with this body awaits or yields by itself.
pub(crate) fn runs_in_steps(body: &[Stmt]) -> bool {
    body.iter().any(is_mark) || stmt_list_has_yield(body)
}

/// Whether the program has such a function.
pub(crate) fn any(prog: &mut Program) -> bool {
    prog.iter_mut().any(|item| match item {
        Item::Fn(f) => in_block(&mut f.body),
        Item::Struct(s) => s.methods.iter_mut().any(|m| in_block(&mut m.body)),
        Item::Static { value, .. } => in_expr(value),
        Item::Stmt(s) => in_block(std::slice::from_mut(s)),
        _ => false,
    })
}

fn in_block(body: &mut [Stmt]) -> bool {
    body.iter_mut().flat_map(parts).any(|part| match part {
        Part::Expr(e) => in_expr(e),
        Part::Block(b) => in_block(b),
    })
}

fn in_expr(e: &mut Expr) -> bool {
    if let Expr::Lambda { body, .. } = e {
        return runs_in_steps(body) || in_block(body);
    }
    let mut found = false;
    children(e, &mut |child| found = found || in_expr(child));
    found
}

/// The `self` of the method around a function that is moved out. The struct
/// that such a function becomes has a `self` of its own.
pub(crate) const OUTER_SELF: &str = "#self";

/// Reads `OUTER_SELF` in place of `self`.
pub(crate) fn rename_self(body: &mut [Stmt]) {
    for part in body.iter_mut().flat_map(parts) {
        match part {
            Part::Expr(e) => rename_self_in(e),
            Part::Block(b) => rename_self(b),
        }
    }
}

fn rename_self_in(e: &mut Expr) {
    match e {
        Expr::SelfExpr => *e = Expr::Ident(OUTER_SELF.into()),
        Expr::Lambda { body, .. } => rename_self(body),
        _ => children(e, &mut rename_self_in),
    }
}
