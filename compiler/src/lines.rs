//! The line that a compiled program reports for an error.
//!
//! Every statement stores its line before it runs. A Lumen function that it
//! calls stores lines of its own, so the statement stores its line again after
//! the call, unless the call is the last thing it does.

use std::collections::HashMap;

use crate::ast::{BinOp, Expr, FnDef, Stmt, Type, UnOp};
use crate::dispatch::Methods;

/// The expression whose end is the end of `s`, or null. If it is a call,
/// nothing after it can fail, and a `return` of it can stay a tail call.
pub fn last_expr(s: &Stmt) -> *const Expr {
    match s {
        Stmt::Return(Some(e)) | Stmt::ExprStmt(e) => e,
        Stmt::Let { value, ty: Type::Unknown, .. } => value,
        Stmt::Assign { target: Expr::Ident(_), value } => value,
        _ => std::ptr::null(),
    }
}

/// Whether `e` calls a function or method of the program, or a function value.
/// The runtime puts the line back itself after a call that it makes, such as
/// one of an operator method or of the function given to `map`.
pub fn calls_program(
    e: &Expr,
    fns: &HashMap<String, FnDef>,
    methods: &Methods,
    is_variable: impl Fn(&str) -> bool,
) -> bool {
    match e {
        Expr::Call { callee, .. } => match &**callee {
            Expr::Ident(name) => fns.contains_key(name) || is_variable(name),
            _ => true,
        },
        Expr::Method { name, .. } => methods.has(name),
        _ => false,
    }
}

/// Whether a loop condition only compares names, numbers and lengths. It passed
/// before the first round, so it fails later only if a variable gets a value of
/// another type. Storing the line for that in every round slows a short loop
/// (15% on ASM).
pub fn is_plain_condition(e: &Expr) -> bool {
    fn is_plain(e: &Expr) -> bool {
        match e {
            Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Ident(_) => true,
            Expr::Call { callee, args } => {
                matches!(&**callee, Expr::Ident(f) if f == "len") && matches!(args[..], [Expr::Ident(_)])
            }
            Expr::Method { obj, name, args } => {
                name == "len" && args.is_empty() && matches!(&**obj, Expr::Ident(_))
            }
            _ => false,
        }
    }
    match e {
        Expr::Binary { op: BinOp::And | BinOp::Or, lhs, rhs } => is_plain_condition(lhs) && is_plain_condition(rhs),
        Expr::Binary { op, lhs, rhs } => {
            use BinOp::{Eq, Ge, Gt, Le, Lt, Ne};
            matches!(op, Eq | Ne | Lt | Le | Gt | Ge) && is_plain(lhs) && is_plain(rhs)
        }
        Expr::Unary { op: UnOp::Not, expr } => is_plain_condition(expr),
        _ => is_plain(e),
    }
}
