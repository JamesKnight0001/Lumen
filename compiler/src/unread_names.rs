//! The warning for a name that is assigned, never read, and close to another
//! one: `totl = total + i` runs, and gives a wrong total without a word.
//!
//! It works on the parsed source, so the names and lines are those of the file.
//! `lumen check` and `lumen lint` print it, and an editor can ask `of_source`.

use crate::ast::{Expr, FnDef, Item, Program, Stmt};
use crate::interp::closest_name;
use std::collections::{BTreeSet, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    pub line: usize,
    pub name: String,
    pub message: String,
}

/// The warnings for a source text. One that does not parse has none.
pub fn of_source(src: &str) -> Vec<Warning> {
    crate::parse_program(src).map_or_else(|_| Vec::new(), |prog| of_program(&prog))
}

/// The warnings for a program as the parser gives it.
pub fn of_program(prog: &Program) -> Vec<Warning> {
    let mut top = Names::default();
    let mut fns: Vec<&FnDef> = Vec::new();
    for item in prog {
        match item {
            Item::Fn(f) => fns.push(f),
            Item::Struct(s) => fns.extend(&s.methods),
            Item::Const { name, value, .. } | Item::Static { name, value, .. } => {
                top.others.insert(name);
                top.expr(value);
            }
            Item::Stmt(s) => top.stmt(s),
            _ => {}
        }
    }
    // Another file can read a name of the top level, so only a plain
    // assignment is taken for a mistake there: `let` says that a name is new.
    let declared = std::mem::take(&mut top.declared);
    let mut out = Vec::new();
    let mut read_in_fns = HashSet::new();
    for f in &fns {
        let mut names = Names::default();
        names.others.extend(f.params.iter().map(|p| p.name.as_str()));
        f.params.iter().filter_map(|p| p.default.as_ref()).for_each(|d| names.expr(d));
        names.block(&f.body);
        read_in_fns.extend(names.read.iter().copied());
        let globals: HashSet<&str> = top.assigned.iter().map(|(n, _)| *n).chain(top.others.iter().copied()).collect();
        names.assigned.retain(|(n, _)| !globals.contains(n));
        names.others.extend(globals.iter().filter(|n| names.read.contains(*n)));
        names.warnings(&mut out);
    }
    top.read.extend(read_in_fns);
    top.assigned.retain(|(n, _)| !declared.contains(n));
    top.others.extend(declared.iter().filter(|n| top.read.contains(*n)));
    top.warnings(&mut out);
    out.sort_by_key(|w| w.line);
    out
}

/// The names of a function, its lambdas included, or of the top level.
#[derive(Default)]
struct Names<'a> {
    line: usize,
    /// Every assigned name with the line of the first assignment.
    assigned: Vec<(&'a str, usize)>,
    /// Those of them that a `let` declares.
    declared: HashSet<&'a str>,
    /// Names that something else binds: parameters, loop variables, constants.
    others: BTreeSet<&'a str>,
    read: HashSet<&'a str>,
}

impl<'a> Names<'a> {
    fn assign(&mut self, name: &'a str, value: &'a Expr) {
        // `n = n + 1` alone does not use n.
        let known = self.read.contains(name);
        self.expr(value);
        if !known {
            self.read.remove(name);
        }
        if !self.assigned.iter().any(|(n, _)| *n == name) {
            self.assigned.push((name, self.line));
        }
    }

    fn block(&mut self, block: &'a [Stmt]) {
        block.iter().for_each(|s| self.stmt(s));
    }

    fn stmt(&mut self, s: &'a Stmt) {
        match s {
            Stmt::SrcLine(n) => self.line = *n as usize,
            Stmt::Let { name, value, .. } => {
                self.declared.insert(name);
                self.assign(name, value);
            }
            Stmt::Assign { target: Expr::Ident(name), value } => self.assign(name, value),
            Stmt::Assign { target, value } | Stmt::DerefAssign { ptr: target, value } => {
                self.expr(target);
                self.expr(value);
            }
            Stmt::ExprStmt(e) | Stmt::Raise(e) | Stmt::Return(Some(e)) | Stmt::Yield(Some(e)) => self.expr(e),
            Stmt::If { cond, then, elifs, els } => {
                self.expr(cond);
                self.block(then);
                for (c, b) in elifs {
                    self.expr(c);
                    self.block(b);
                }
                els.iter().for_each(|b| self.block(b));
            }
            Stmt::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            Stmt::For { var, iter, body } => {
                self.others.insert(var);
                self.expr(iter);
                self.block(body);
            }
            Stmt::Try { body, catch_var, catch_body } => {
                self.others.insert(catch_var);
                self.block(body);
                self.block(catch_body);
            }
            Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => self.block(b),
            Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue => {}
        }
    }

    fn expr(&mut self, e: &'a Expr) {
        match e {
            Expr::Ident(name) => {
                self.read.insert(name);
            }
            Expr::Lambda { params, body } => {
                self.others.extend(params.iter().map(String::as_str));
                self.block(body);
            }
            Expr::ListComp { var, .. } => {
                self.others.insert(var);
            }
            _ => {}
        }
        e.for_each_child(&mut |x| self.expr(x));
    }

    fn warnings(&self, out: &mut Vec<Warning>) {
        let read = self.assigned.iter().map(|(n, _)| *n).filter(|n| self.read.contains(n));
        let near: BTreeSet<&str> = read.chain(self.others.iter().copied()).collect();
        for (name, line) in &self.assigned {
            if self.read.contains(name) || near.contains(name) || name.len() < 4 || name.starts_with(['_', '#']) {
                continue;
            }
            // `x_10` and `x_11` are a series, not a mistake.
            let stem = |n: &str| n.replace(|c: char| c.is_ascii_digit(), "");
            let candidates = near.iter().copied().filter(|n| n.len() >= 4 && !n.starts_with(['_', '#']) && stem(n) != stem(name));
            if let Some(other) = closest_name(name, candidates) {
                out.push(Warning {
                    line: *line,
                    name: name.to_string(),
                    message: format!(
                        "'{name}' is assigned but never read; did you mean '{other}'? If not, call it '_{name}'"
                    ),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::of_source;

    fn found(src: &str) -> Vec<(usize, String)> {
        of_source(src).into_iter().map(|w| (w.line, w.name)).collect()
    }

    #[test]
    fn an_unread_name_close_to_another_one_is_found() {
        let src = "fn sum(rows):\n    total = 0\n    for r in rows:\n        totl = total + r\n    return total\n";
        assert_eq!(found(src), [(4, "totl".to_string())]);
        assert!(of_source(src)[0].message.contains("did you mean 'total'?"));
        // A parameter, and a script without functions.
        assert_eq!(found("fn f(width):\n    if width < 0:\n        widht = 0\n    return width\n"), [(3, "widht".to_string())]);
        assert_eq!(found("count = 0\nfor i in 0..3:\n    cuont = count + i\nprint(count)\n"), [(3, "cuont".to_string())]);
        // Its own update does not read a name.
        assert_eq!(found("fn f(items):\n    item = 0\n    item += 1\n    return items\n"), [(2, "item".to_string())]);
    }

    #[test]
    fn names_that_are_read_or_not_close_are_fine() {
        for src in [
            "fn f(rows):\n    row = rows[0]\n    return row\n",
            "fn f(total):\n    result = total\n",
            "fn f(total):\n    _totl = total\n",
            "fn f(value1):\n    value2 = value1\n",
            "fn f(items):\n    item = 1\n    return fn() = item\n",
            "fn f(items):\n    item = 1\n    return f\"{item}\"\n",
            // Another file may read these.
            "let min_size = 1\nlet max_size = 2\nprint(max_size)\n",
            "let state = 0\nfn f(stated):\n    state = stated\n",
        ] {
            assert_eq!(found(src), [], "{src}");
        }
    }
}
