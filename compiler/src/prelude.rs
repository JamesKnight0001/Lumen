//! The functions of `stdlib/prelude.lm`, which need no import: `sorted`,
//! `reversed`, `any` and `all`.
//!
//! A file that uses such a name and does not define it gets an import of it,
//! so a program with a function of its own named `sorted` means that one.
//!
//! The module also has functions with a name that starts with `__`. They do what
//! a builtin cannot: `print(x, end="")`, `max(xs, key=f)`, `xs[::2]`. Calls like
//! these are written as calls of such a function here.
use crate::ast::*;
use crate::builtin_names::{children, parts, Part};
use crate::call_args::{has_names, name_of, named};
use std::collections::HashSet;

/// What the import names. No file can have this name on every system, so a
/// project's `prelude.lm` stays its own.
pub const MODULE: &str = "<prelude>";

const NAMES: &[&str] = &[
    "sorted", "reversed", "any", "all", "__print", "__sort", "__max", "__min", "__enumerate", "__slice", "__unpack",
    "__kind", "__int", "__is_list",
];

/// Builtins that have a function of the prelude for some of their calls.
const EXTENDED: &[&str] = &["print", "max", "min", "enumerate", "int"];

/// Add the import to a file. `known` holds names from elsewhere, such as
/// earlier lines of the REPL.
pub(crate) fn add_import(prog: &mut Program, known: &HashSet<String>) {
    let mut own = known.clone();
    crate::shadow::for_each_binding(prog, &mut |n| {
        own.insert(n.to_string());
    });
    for item in prog.iter() {
        if let Item::Fn(f) = item {
            own.insert(f.name.clone());
        }
    }
    let mut pass = Pass {
        used: HashSet::new(),
        extended: EXTENDED.iter().copied().filter(|n| !own.contains(*n)).collect(),
        line: 0,
        first_helper: None,
    };
    pass.program(prog);
    let mut used = pass.used;
    // Calls on a receiver of any type ask for its type.
    if own.contains("type") {
        used.insert("__kind");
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

/// The error for a freestanding program that needs the module.
pub(crate) fn refuse(prog: &mut Program) -> Result<(), String> {
    let mut pass = Pass {
        used: HashSet::new(),
        extended: EXTENDED.to_vec(),
        line: 0,
        first_helper: None,
    };
    pass.program(prog);
    let what = match NAMES.iter().find(|n| n.starts_with("__") && pass.used.contains(**n)) {
        Some(&"__slice") => "a slice with a step",
        Some(&"__unpack") => "a name with a `*`",
        Some(&"__is_list") => "a list pattern",
        Some(&"__print") => "`print` with `sep`, `end` or `flush`",
        Some(&"__int") => "`int` with a base",
        Some(_) => "this call with a named argument",
        None => return Ok(()),
    };
    let line = pass.first_helper.unwrap_or_default();
    Err(format!("line {line}: {what} needs lists, which a freestanding program does not have; write a loop"))
}

struct Pass {
    used: HashSet<&'static str>,
    /// The builtins that the file does not define itself.
    extended: Vec<&'static str>,
    line: u32,
    /// The line of the first use of a function that starts with `__`.
    first_helper: Option<u32>,
}

impl Pass {
    fn program(&mut self, prog: &mut Program) {
        for item in prog.iter_mut() {
            match item {
                Item::Fn(f) => self.function(f),
                Item::Struct(s) => {
                    s.fields.iter_mut().filter_map(|f| f.default.as_mut()).for_each(|d| self.expr(d));
                    s.methods.iter_mut().for_each(|m| self.function(m));
                }
                Item::Trait(t) => {
                    t.methods.iter_mut().filter_map(|m| m.default_body.as_mut()).for_each(|b| self.block(b));
                }
                Item::Const { value, .. } | Item::Static { value, .. } => self.expr(value),
                Item::Stmt(s) => self.block(std::slice::from_mut(s)),
                _ => {}
            }
        }
    }

    fn function(&mut self, f: &mut FnDef) {
        f.params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(|d| self.expr(d));
        self.block(&mut f.body);
    }

    fn block(&mut self, stmts: &mut [Stmt]) {
        for s in stmts {
            if let Stmt::SrcLine(line) = s {
                self.line = *line;
            }
            for part in parts(s) {
                match part {
                    Part::Expr(e) => self.expr(e),
                    Part::Block(b) => self.block(b),
                }
            }
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Call { callee, args } => {
                if let Expr::Ident(name) = &mut **callee {
                    if let Some(at) = self.extended.iter().position(|n| n == name) {
                        extend(self.extended[at], name, args);
                    }
                }
            }
            Expr::Method { name, args, .. } if name == "sort" && has_names(args) => {
                self.used.insert("__sort");
                self.first_helper.get_or_insert(self.line);
            }
            Expr::Lambda { body, .. } => self.block(body),
            _ => {}
        }
        if let Expr::Ident(name) = e {
            if let Some(name) = NAMES.iter().find(|n| *n == name) {
                self.used.insert(name);
                if name.starts_with("__") {
                    self.first_helper.get_or_insert(self.line);
                }
            }
        }
        children(e, &mut |c| self.expr(c));
    }
}

/// Call the function of the prelude in place of `builtin`, if the arguments
/// need it.
fn extend(builtin: &str, name: &mut String, args: &mut Vec<Expr>) {
    let positional = args.iter().filter(|a| name_of(a).is_none()).count();
    match builtin {
        "enumerate" => {
            if args.len() < 2 && !has_names(args) {
                return;
            }
        }
        "int" => {
            if args.len() != 2 {
                return;
            }
        }
        _ if !has_names(args) => return,
        "print" => {
            let values = args.drain(..positional).collect();
            args.insert(0, Expr::List(values));
        }
        // `max(a, b, key=f)` compares the arguments, `max(xs, key=f)` the items.
        _ => {
            if positional != 1 {
                let values = args.drain(..positional).collect();
                args.insert(0, Expr::List(values));
            }
            if !args.iter().any(|a| name_of(a).as_deref() == Some("default")) {
                args.push(named("", "_no_default".into(), Expr::Bool(true)));
            }
        }
    }
    *name = format!("__{builtin}");
}
