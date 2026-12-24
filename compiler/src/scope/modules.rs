//! Variables of imported modules. The top-level statements of a module do not
//! run when it is imported, but its functions may read a variable that one of
//! them sets: `let DAYS = ["Mon", "Tue"]`. If that statement is the only one
//! that touches the variable, it becomes a static, whose value is computed when
//! the program starts. Any other case is an error, because the functions would
//! see another value than when the file runs by itself.
use super::*;

pub(crate) fn module_variables(prog: &mut Program) -> Result<(), CompileError> {
    let mut fixed = HashSet::new();
    let mut wanted = HashSet::new();
    let mut bound = Bindings::default();
    for item in prog.iter_mut() {
        match item {
            Item::Static { name, .. } | Item::Const { name, .. } => {
                fixed.insert(name.clone());
            }
            Item::Fn(f) => used_by(f, &mut wanted),
            Item::Struct(s) => s.methods.iter_mut().for_each(|m| used_by(m, &mut wanted)),
            Item::Stmt(s) => bound.block(std::slice::from_mut(s)),
            _ => {}
        }
    }
    let bound = &(&bound.declared | &bound.assigned) - &fixed;
    let mut open: Vec<String> = wanted.intersection(&bound).cloned().collect();
    open.sort_unstable();
    let mut done = HashSet::new();
    while let Some(name) = open.pop() {
        if !done.insert(name.clone()) {
            continue;
        }
        let at = only_binding(prog, &name)?;
        let Item::Stmt(Stmt::Let { value, .. } | Stmt::Assign { value, .. }) = &mut prog[at] else {
            continue;
        };
        // Its value may need other variables.
        let mut used = HashSet::new();
        mentions(value, &mut used);
        open.extend(used.intersection(&bound).cloned());
        let value = std::mem::replace(value, Expr::Nil);
        prog[at] = Item::Static {
            name,
            mutable: true,
            ty: Type::Dynamic,
            value,
            attrs: vec![Attr { name: MODULE_VARIABLE.into(), arg: None }],
            is_pub: false,
        };
    }
    Ok(())
}

/// Whether other files cannot name this static.
pub(crate) fn is_module_variable(attrs: &[Attr]) -> bool {
    attrs.iter().any(|a| a.name == MODULE_VARIABLE)
}

/// The names that `f` uses and does not declare.
fn used_by(f: &mut FnDef, out: &mut HashSet<String>) {
    let mut used = HashSet::new();
    block_mentions(&mut f.body, &mut used);
    let own = Bindings::of(&mut f.body).declared;
    used.retain(|n| !own.contains(n) && !f.params.iter().any(|p| p.name == *n));
    out.extend(used);
    for p in &mut f.params {
        if let Some(d) = &mut p.default {
            mentions(d, out);
        }
    }
}

fn block_mentions(block: &mut [Stmt], out: &mut HashSet<String>) {
    for s in block {
        for part in parts(s) {
            match part {
                Part::Expr(e) => mentions(e, out),
                Part::Block(b) => block_mentions(b, out),
            }
        }
    }
}

fn mentions(e: &mut Expr, out: &mut HashSet<String>) {
    match e {
        Expr::Ident(n) => {
            out.insert(n.clone());
        }
        Expr::Lambda { body, .. } => block_mentions(body, out),
        _ => children(e, &mut |c| mentions(c, out)),
    }
}

/// The index of the statement that sets `name`, if no other can change it.
fn only_binding(prog: &mut Program, name: &str) -> Result<usize, CompileError> {
    let mut line = 0;
    let mut found = None;
    let mut other = None;
    for (i, item) in prog.iter_mut().enumerate() {
        let Item::Stmt(s) = item else { continue };
        let changed = changes(s, name);
        match s {
            Stmt::SrcLine(n) => line = *n,
            Stmt::Let { name: n, .. } | Stmt::Assign { target: Expr::Ident(n), .. } if n == name && found.is_none() => {
                found = Some(i);
            }
            _ if changed => {
                other = Some(line);
                break;
            }
            _ => {}
        }
    }
    match found {
        Some(at) if other.is_none() => Ok(at),
        _ => Err(CompileError::Name(srcmap::with_line(
            format!(
                "variable '{}' is read by a function of this module, but its value takes more than one top-level \
                 statement, and those do not run when the file is imported; compute it in one `let`",
                source_name(name)
            ),
            other.unwrap_or(line) as usize,
        ))),
    }
}

/// Whether a statement can change what the variable `name` holds.
fn changes(s: &mut Stmt, name: &str) -> bool {
    let is_name = |e: &Expr| matches!(e, Expr::Ident(n) if n == name);
    let binds = match s {
        Stmt::Let { name: n, .. } | Stmt::For { var: n, .. } | Stmt::Try { catch_var: n, .. } => n == name,
        Stmt::Assign { target: Expr::Index { obj, .. } | Expr::Field { obj, .. }, .. } => is_name(obj),
        Stmt::Assign { target, .. } => is_name(target),
        Stmt::ExprStmt(Expr::Method { obj, .. }) => is_name(obj),
        _ => false,
    };
    binds
        || parts(s).into_iter().any(|p| match p {
            Part::Block(b) => b.iter_mut().any(|s| changes(s, name)),
            Part::Expr(_) => false,
        })
}
