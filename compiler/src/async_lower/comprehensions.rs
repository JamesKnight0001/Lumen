//! A comprehension that awaits, inside an `async fn`.
//!
//! An `await` suspends the function between two statements, and a
//! comprehension is one expression. So it is written out as the `for` loop it
//! stands for, ahead of the statement that holds it, and then lowered as that
//! loop is. Outside an `async fn` an `await` blocks, so there a comprehension
//! needs no rewrite.
//!
//! The loop's names belong to the comprehension, but every local of an
//! `async fn` lives in one frame. Each gets a name of its own here.

use super::*;
use crate::builtin_names::{children, parts, Part};

/// The lambda that `parser/comprehension.rs` builds for a map comprehension.
pub(super) fn is_comprehension_call(callee: &Expr) -> bool {
    matches!(callee, Expr::Lambda { params, .. }
        if params.first().is_some_and(|p| p.starts_with("#mc")))
}

impl Lowerer {
    /// Replace `e`, a list comprehension that awaits, by the list that the
    /// statements added to `out` build.
    pub(super) fn hoist_list_comprehension(&mut self, e: &mut Expr, out: &mut Vec<Stmt>) {
        let Expr::ListComp {
            mut elem,
            var,
            iter,
            mut cond,
        } = std::mem::replace(e, Expr::Nil)
        else {
            unreachable!("only a list comprehension is passed here");
        };
        let list = self.fresh("__lm_cl");
        let name = self.fresh("__lm_cv");
        rename(&mut elem, &var, &name);
        if let Some(c) = cond.as_mut() {
            rename(c, &var, &name);
        }
        out.push(Stmt::Let {
            name: list.clone(),
            mutable: false,
            ty: Type::Unknown,
            value: Expr::List(Vec::new()),
        });
        let mut body = vec![Stmt::ExprStmt(Expr::Method {
            obj: Box::new(Expr::Ident(list.clone())),
            name: "push".to_string(),
            args: vec![*elem],
        })];
        if let Some(cond) = cond {
            body = vec![Stmt::If {
                cond: *cond,
                then: body,
                elifs: Vec::new(),
                els: None,
            }];
        }
        let mut each = Stmt::For {
            var: name,
            iter: *iter,
            body,
        };
        self.anf_hoist_stmt(&mut each, out);
        *e = Expr::Ident(list);
    }

    /// The same for a map comprehension: the body of its lambda, in place.
    pub(super) fn hoist_map_comprehension(&mut self, e: &mut Expr, out: &mut Vec<Stmt>) {
        let Expr::Call { callee, args } = std::mem::replace(e, Expr::Nil) else {
            unreachable!("only a call of a map comprehension is passed here");
        };
        let Expr::Lambda { params, mut body } = *callee else {
            unreachable!("only a call of a map comprehension is passed here");
        };
        // The arguments are the iterable, evaluated before the first element.
        let mut lets: Vec<Stmt> = params
            .iter()
            .zip(args)
            .map(|(name, value)| Stmt::Let {
                name: name.clone(),
                mutable: false,
                ty: Type::Unknown,
                value,
            })
            .collect();
        lets.append(&mut body);
        let mut body = lets;

        let mut names = Vec::new();
        declared(&mut body, &mut names);
        for from in names {
            let to = self.fresh("__lm_cv");
            rename_block(&mut body, &from, &to);
        }
        let Some(Stmt::Return(Some(map))) = body.pop() else {
            unreachable!("the lambda ends by returning its map");
        };
        for mut stmt in body {
            self.anf_hoist_stmt(&mut stmt, out);
        }
        *e = map;
    }
}

/// The names that the statements of `body` bind, each once.
fn declared(body: &mut [Stmt], names: &mut Vec<String>) {
    for stmt in body {
        if let Stmt::Let { name, .. } | Stmt::For { var: name, .. } = stmt {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        for part in parts(stmt) {
            if let Part::Block(b) = part {
                declared(b, names);
            }
        }
    }
}

/// Rename the variable `from` in `e`, leaving what an inner scope binds anew.
fn rename(e: &mut Expr, from: &str, to: &str) {
    match e {
        Expr::Ident(name) if name == from => *name = to.to_string(),
        Expr::ListComp {
            elem,
            var,
            iter,
            cond,
        } => {
            rename(iter, from, to);
            if var != from {
                rename(elem, from, to);
                if let Some(c) = cond {
                    rename(c, from, to);
                }
            }
        }
        Expr::Lambda { params, body } => {
            let mut inner = Vec::new();
            declared(body, &mut inner);
            if !params.iter().chain(&inner).any(|name| name == from) {
                rename_block(body, from, to);
            }
        }
        other => children(other, &mut |child| rename(child, from, to)),
    }
}

fn rename_block(body: &mut [Stmt], from: &str, to: &str) {
    for stmt in body {
        if let Stmt::Let { name, .. } | Stmt::For { var: name, .. } = stmt {
            if name == from {
                *name = to.to_string();
            }
        }
        for part in parts(stmt) {
            match part {
                Part::Expr(e) => rename(e, from, to),
                Part::Block(b) => rename_block(b, from, to),
            }
        }
    }
}
