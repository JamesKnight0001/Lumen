//! `const` at the top level whose value needs the running program, such as a
//! list: a variable that nothing assigns to again. The compiler computes all
//! other constants (`consts.rs`).

use super::local_consts::{assigns, makes};
use super::*;
use std::collections::HashSet;

/// Whether `consts.rs` can compute `e`. `variables` have no value before the
/// program runs.
fn is_computed(e: &Expr, variables: &HashSet<String>) -> bool {
    let all = |parts: &[&Expr]| parts.iter().all(|p| is_computed(p, variables));
    match e {
        Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::Str(_) | Expr::Nil => true,
        Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => true,
        Expr::Ident(name) => !variables.contains(name),
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } => is_computed(expr, variables),
        Expr::Binary { lhs, rhs, .. } => all(&[lhs, rhs]),
        Expr::IfElse { cond, then, els } => all(&[cond, then, els]),
        _ => false,
    }
}

/// `variables` are those of earlier inputs of an interactive session.
pub(super) fn close(items: &mut Program, mut variables: HashSet<String>) -> PResult<()> {
    for item in items.iter() {
        if let Item::Stmt(Stmt::Let { name, .. }) = item {
            variables.insert(name.clone());
        }
    }
    let mut consts: Vec<String> = Vec::new();
    // A constant made of such a constant is one too, wherever it stands.
    loop {
        let before = consts.len();
        for item in items.iter() {
            if let Item::Const { name, value, .. } = item {
                if !variables.contains(name) && !is_computed(value, &variables) {
                    variables.insert(name.clone());
                    consts.push(name.clone());
                }
            }
        }
        if consts.len() == before {
            break;
        }
    }
    for name in &consts {
        check(name, items)?;
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        match item {
            // Other files see statics, and no plain variables.
            Item::Const { name, ty, value, is_pub: true, .. } if consts.contains(&name) => {
                out.push(Item::Static { name, mutable: false, ty, value, attrs: Vec::new(), is_pub: true });
            }
            Item::Const { name, ty, value, line, .. } if consts.contains(&name) => {
                out.push(Item::Stmt(Stmt::SrcLine(line as u32)));
                out.push(Item::Stmt(Stmt::Let { name, mutable: false, ty, value }));
            }
            other => out.push(other),
        }
    }
    *items = out;
    Ok(())
}

/// Nothing assigns to the constant `name`.
fn check(name: &str, items: &[Item]) -> PResult<()> {
    let mut line = 0;
    let mut in_function = |f: &FnDef| {
        !f.params.iter().any(|p| p.name == name) && !makes(name, &f.body) && assigns(name, &f.body, &mut line)
    };
    let changed = items.iter().any(|item| match item {
        Item::Fn(f) => in_function(f),
        Item::Struct(s) => s.methods.iter().any(&mut in_function),
        _ => false,
    });
    let top: Vec<Stmt> = items
        .iter()
        .filter_map(|item| match item {
            Item::Stmt(s) => Some(s.clone()),
            _ => None,
        })
        .collect();
    if changed || assigns(name, &top, &mut line) {
        return Err(format!("line {line}: cannot assign to const '{name}'; write `let {name} = ...` if it changes"));
    }
    Ok(())
}
