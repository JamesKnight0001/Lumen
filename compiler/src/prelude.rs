//! The functions of `stdlib/prelude.lm`, which need no import: `sorted`,
//! `reversed`, `any` and `all`.
//!
//! A file that uses such a name and does not define it gets an import of it,
//! so a program with a function of its own named `sorted` means that one.
use crate::ast::*;
use crate::builtin_names::{children, parts, Part};
use std::collections::HashSet;

/// What the import names. No file can have this name on every system, so a
/// project's `prelude.lm` stays its own.
pub const MODULE: &str = "<prelude>";

const NAMES: &[&str] = &["sorted", "reversed", "any", "all"];

/// Add the import to a file. `known` holds names from elsewhere, such as
/// earlier lines of the REPL.
pub(crate) fn add_import(prog: &mut Program, known: &HashSet<String>) {
    let mut used = HashSet::new();
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => block(&mut f.body, &mut used),
            Item::Struct(s) => s.methods.iter_mut().for_each(|m| block(&mut m.body, &mut used)),
            Item::Stmt(s) => block(std::slice::from_mut(s), &mut used),
            _ => {}
        }
    }
    if used.is_empty() {
        return;
    }
    let mut own = HashSet::new();
    crate::shadow::for_each_top_level_binding(prog, &mut |n| {
        own.insert(n.to_string());
    });
    for item in prog.iter() {
        match item {
            Item::Fn(f) => {
                own.insert(f.name.clone());
            }
            Item::Struct(s) => {
                own.insert(s.name.clone());
            }
            Item::Import(i) => {
                own.extend(i.names.iter().cloned());
                own.extend(i.name_aliases.iter().map(|(_, to)| to.clone()));
                own.extend(i.alias.clone());
            }
            Item::ExternBlock(b) => own.extend(b.fns.iter().map(|f| f.name.clone())),
            _ => {}
        }
    }
    let names: Vec<String> = NAMES
        .iter()
        .filter(|n| used.contains(**n) && !own.contains(**n) && !known.contains(**n))
        .map(|n| n.to_string())
        .collect();
    if names.is_empty() {
        return;
    }
    prog.insert(
        0,
        Item::Import(ImportDef {
            module: MODULE.to_string(),
            alias: None,
            names,
            name_aliases: Vec::new(),
            wildcard: false,
            level: 0,
            is_pub: false,
            line: 0,
        }),
    );
}

fn block(stmts: &mut [Stmt], used: &mut HashSet<&'static str>) {
    for s in stmts {
        for part in parts(s) {
            match part {
                Part::Expr(e) => expr(e, used),
                Part::Block(b) => block(b, used),
            }
        }
    }
}

fn expr(e: &mut Expr, used: &mut HashSet<&'static str>) {
    match e {
        Expr::Ident(name) => used.extend(NAMES.iter().find(|n| *n == name)),
        Expr::Lambda { body, .. } => block(body, used),
        _ => {}
    }
    children(e, &mut |c| expr(c, used));
}
