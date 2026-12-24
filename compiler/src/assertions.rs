//! `assert(cond, message)` becomes `nil if cond else #types.assertion_failed(...)`,
//! so the message is made only when the condition fails.

use crate::ast::*;
use crate::builtin_names::{children, parts, Part};

/// Runs when `assert` can only mean the builtin function.
pub fn expand_messages(prog: &mut Program) {
    for item in prog {
        match item {
            Item::Fn(f) => block(&mut f.body),
            Item::Struct(s) => s.methods.iter_mut().for_each(|m| block(&mut m.body)),
            Item::Const { value, .. } | Item::Static { value, .. } => expr(value),
            Item::Stmt(s) => block(std::slice::from_mut(s)),
            _ => {}
        }
    }
}

fn block(stmts: &mut [Stmt]) {
    for part in stmts.iter_mut().flat_map(parts) {
        match part {
            Part::Expr(e) => expr(e),
            Part::Block(b) => block(b),
        }
    }
}

fn expr(e: &mut Expr) {
    if let Expr::Lambda { body, .. } = e {
        block(body);
    }
    children(e, &mut expr);
    let Expr::Call { callee, args } = e else {
        return;
    };
    if !matches!(&**callee, Expr::Ident(n) if n == "assert") || args.len() != 2 {
        return;
    }
    let message = args.pop().expect("two arguments");
    let cond = args.pop().expect("two arguments");
    let shown = Expr::Call {
        callee: Box::new(Expr::Ident("str".into())),
        args: vec![message],
    };
    let text = Expr::Binary {
        op: BinOp::Add,
        lhs: Box::new(Expr::Str(std::sync::Arc::new("assertion failed: ".into()))),
        rhs: Box::new(shown),
    };
    let fail = Expr::Method {
        obj: Box::new(Expr::Ident("#types".into())),
        name: "assertion_failed".into(),
        args: vec![text],
    };
    *e = Expr::IfElse {
        cond: Box::new(cond),
        then: Box::new(Expr::Nil),
        els: Box::new(fail),
    };
}
