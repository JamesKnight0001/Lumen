//! AST reference scans shared by all three engines.
//!
//! `main` auto-call must be suppressed if top-level code references `main`
//! anywhere, not only in the exact statement `main()`. Keeping one walker here
//! makes the interpreter, LLVM backend, and asm backend agree.

use crate::ast::*;

pub fn program_references_main(prog: &Program) -> bool {
    prog.iter().any(|item| match item {
        Item::Stmt(s) => stmt_references_ident(s, "main"),
        _ => false,
    })
}

/// Whether the program can come to the function `name`: the top level, `main`
/// or a method names it, or a function that they can come to.
pub fn program_reaches(prog: &Program, name: &str) -> bool {
    let mut names = vec![name.to_string()];
    let mut next = 0;
    while let Some(name) = names.get(next).cloned() {
        next += 1;
        if name == "main" {
            return true;
        }
        for item in prog {
            let used = match item {
                Item::Fn(f) if names.contains(&f.name) => false,
                Item::Fn(f) if f.body.iter().any(|s| stmt_references_ident(s, &name)) => {
                    names.push(f.name.clone());
                    false
                }
                Item::Fn(_) => false,
                Item::Struct(d) => d.methods.iter().any(|m| m.body.iter().any(|s| stmt_references_ident(s, &name))),
                Item::Stmt(s) => stmt_references_ident(s, &name),
                Item::Static { value, .. } => expr_references_ident(value, &name),
                _ => false,
            };
            if used {
                return true;
            }
        }
    }
    false
}

pub fn stmt_references_ident(s: &Stmt, name: &str) -> bool {
    match s {
        Stmt::Let { value, .. } => expr_references_ident(value, name),
        Stmt::Assign { target, value } => {
            expr_references_ident(target, name) || expr_references_ident(value, name)
        }
        Stmt::DerefAssign { ptr, value } => {
            expr_references_ident(ptr, name) || expr_references_ident(value, name)
        }
        Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Yield(Some(e)) => {
            expr_references_ident(e, name)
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
            expr_references_ident(cond, name)
                || then.iter().any(|s| stmt_references_ident(s, name))
                || elifs.iter().any(|(cond, body)| {
                    expr_references_ident(cond, name)
                        || body.iter().any(|s| stmt_references_ident(s, name))
                })
                || els
                    .as_ref()
                    .is_some_and(|body| body.iter().any(|s| stmt_references_ident(s, name)))
        }
        Stmt::While { cond, body } => {
            expr_references_ident(cond, name)
                || body.iter().any(|s| stmt_references_ident(s, name))
        }
        Stmt::For { iter, body, .. } => {
            expr_references_ident(iter, name)
                || body.iter().any(|s| stmt_references_ident(s, name))
        }
        Stmt::Try {
            body,
            catch_body,
            ..
        } => {
            body.iter().any(|s| stmt_references_ident(s, name))
                || catch_body.iter().any(|s| stmt_references_ident(s, name))
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            body.iter().any(|s| stmt_references_ident(s, name))
        }
        Stmt::Raise(e) => expr_references_ident(e, name),
    }
}

pub fn expr_references_ident(e: &Expr, name: &str) -> bool {
    match e {
        Expr::Ident(n) => n == name,
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Str(_)
        | Expr::ByteStr(_)
        | Expr::Utf16Str(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Zeroed
        | Expr::SelfExpr => {
            false
        }
        Expr::FStr(parts) => parts.iter().any(|p| match p {
            FStrPart::Lit(_) => false,
            FStrPart::Expr(e) => expr_references_ident(e, name),
        }),
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Await(expr)
        | Expr::Cast { expr, .. } => expr_references_ident(expr, name),
        Expr::InlineAsm { inputs, .. } => {
            inputs.iter().any(|a| expr_references_ident(a, name))
        }
        Expr::Binary { lhs, rhs, .. } => {
            expr_references_ident(lhs, name) || expr_references_ident(rhs, name)
        }
        Expr::Call { callee, args } => {
            expr_references_ident(callee, name)
                || args.iter().any(|a| expr_references_ident(a, name))
        }
        Expr::NamedCall { callee, args } => {
            expr_references_ident(callee, name)
                || args.iter().any(|(_, a)| expr_references_ident(a, name))
        }
        Expr::Field { obj, .. } => expr_references_ident(obj, name),
        Expr::Method { obj, args, .. } => {
            expr_references_ident(obj, name)
                || args.iter().any(|a| expr_references_ident(a, name))
        }
        Expr::List(items) => items.iter().any(|e| expr_references_ident(e, name)),
        Expr::Map(entries) => entries
            .iter()
            .any(|(k, v)| expr_references_ident(k, name) || expr_references_ident(v, name)),
        Expr::Range { lo, hi } => {
            expr_references_ident(lo, name) || expr_references_ident(hi, name)
        }
        Expr::IfElse { cond, then, els } => {
            expr_references_ident(cond, name)
                || expr_references_ident(then, name)
                || expr_references_ident(els, name)
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            expr_references_ident(elem, name)
                || expr_references_ident(iter, name)
                || cond
                    .as_ref()
                    .is_some_and(|c| expr_references_ident(c, name))
        }
        Expr::Index { obj, index } => {
            expr_references_ident(obj, name) || expr_references_ident(index, name)
        }
        Expr::Slice { obj, lo, hi } => {
            expr_references_ident(obj, name)
                || lo.as_ref().is_some_and(|e| expr_references_ident(e, name))
                || hi.as_ref().is_some_and(|e| expr_references_ident(e, name))
        }
        Expr::Lambda { body, .. } => body.iter().any(|s| stmt_references_ident(s, name)),
        Expr::Closure { captures, .. } => captures.iter().any(|e| expr_references_ident(e, name)),
        Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => false,
        Expr::TypeApp { callee, .. } => expr_references_ident(callee, name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_program;

    #[test]
    fn finds_main_in_nested_expression() {
        let prog = parse_program("print(main())\nfn main():\n    return 1\n").unwrap();
        assert!(program_references_main(&prog));
    }

    #[test]
    fn finds_main_in_let_initializer() {
        let prog = parse_program("let x = main\nfn main():\n    return 1\n").unwrap();
        assert!(program_references_main(&prog));
    }

    #[test]
    fn ignores_main_definition_only() {
        let prog = parse_program("fn main():\n    print(1)\n").unwrap();
        assert!(!program_references_main(&prog));
    }
}
