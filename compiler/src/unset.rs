//! Variables that may not be set yet: `if c: z = 5` and then `return z`.
//!
//! The interpreter finds such a read when it happens. A native variable is a
//! slot in the stack frame, which holds anything before the first assignment.
//! This pass follows the flow of each function, after lambdas are lifted. In
//! front of a statement whose reads may come first it puts a check that raises
//! `undefined variable: z`. Only the variables concerned get a flag, `false`
//! at the start and `true` after each assignment, and the reads stay as they
//! are, so the generators infer the same types.
//!
//! A loop can also read above the assignment what the round before has set.
//! That variable is declared at the start of the function.
use crate::ast::*;
use crate::builtin_names::children;
use std::collections::{BTreeSet, HashMap, HashSet};

/// Which variables get checks.
#[derive(Clone, Copy, PartialEq)]
pub enum Scope {
    /// All, for the native generators.
    All,
    /// Those that only `let`, `for` and `catch` bind. A plain assignment can
    /// mean a global in `lumen run`.
    Declared,
}

pub fn check_program(prog: &mut Program, scope: Scope) {
    let mut fixed = HashSet::new();
    let mut late = BTreeSet::new();
    for item in prog.iter() {
        if let Item::Static { name, .. } | Item::Const { name, .. } = item {
            fixed.insert(name.clone());
        }
        match item {
            // `lumen run` finds out when it reads one.
            Item::Static { name, attrs, .. } if scope == Scope::All && crate::scope::may_be_unset(attrs) => {
                late.insert(name.clone());
            }
            _ => {}
        }
    }
    check_statics(prog, &late);
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => check_function(f, &fixed, scope),
            Item::Struct(s) => s.methods.iter_mut().for_each(|m| check_function(m, &fixed, scope)),
            _ => {}
        }
    }
    check_top_level(prog, &fixed, scope);
}

/// The copies of top-level variables that a function may read too early. Their
/// flags are statics as well.
fn check_statics(prog: &mut Program, late: &BTreeSet<String>) {
    if late.is_empty() {
        return;
    }
    let mut function = |f: &mut FnDef| {
        if is_low_level(f) {
            return;
        }
        let mut flow = Flow {
            names: late.iter().cloned().collect(),
            seen: late.iter().cloned().collect(),
            loops: Vec::new(),
            checked: BTreeSet::new(),
            early: BTreeSet::new(),
            line: 0,
            first: None,
        };
        flow.block(&mut f.body, States::new());
        set_flags(&mut f.body, late);
    };
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => function(f),
            Item::Struct(s) => s.methods.iter_mut().for_each(&mut function),
            _ => {}
        }
    }
    let mut out = Vec::with_capacity(prog.len());
    for item in prog.drain(..) {
        match item {
            Item::Stmt(s) => {
                let mut run = vec![s];
                set_flags(&mut run, late);
                out.extend(run.into_iter().map(Item::Stmt));
            }
            other => out.push(other),
        }
    }
    out.splice(0..0, late.iter().map(|n| Item::Static {
        name: flag(n),
        mutable: true,
        ty: Type::Dynamic,
        value: Expr::Bool(false),
        attrs: Vec::new(),
        is_pub: false,
    }));
    *prog = out;
}

fn is_low_level(f: &FnDef) -> bool {
    f.abi.is_some() || ["nogc", "gpu", "gpu_device"].iter().any(|a| f.has_attr(a))
}

/// Code without a runtime cannot check a variable when it runs, and would read
/// whatever its slot holds. There such a read is an error of the program.
pub fn refuse_in_low_level(prog: &Program, freestanding: bool) -> Result<(), String> {
    let fixed: HashSet<&str> = prog
        .iter()
        .filter_map(|item| match item {
            Item::Static { name, .. } | Item::Const { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    for item in prog {
        let fns = match item {
            Item::Fn(f) => std::slice::from_ref(f),
            Item::Struct(s) => s.methods.as_slice(),
            _ => continue,
        };
        for f in fns.iter().filter(|f| freestanding || is_low_level(f)) {
            let mut names = Names::default();
            names.block(&f.body);
            let bound = &names.declared | &names.assigned;
            let params: HashSet<String> = f.params.iter().map(|p| p.name.clone()).collect();
            let mut flow = Flow {
                names: bound.into_iter().filter(|n| !fixed.contains(n.as_str())).collect(),
                seen: params.clone(),
                loops: Vec::new(),
                checked: BTreeSet::new(),
                early: BTreeSet::new(),
                line: 0,
                first: None,
            };
            let start = params.into_iter().map(|p| (p, State::Set)).collect();
            flow.block(&mut f.body.clone(), start);
            if let Some((name, line)) = flow.first {
                let name = crate::imports::source_name(&name);
                return Err(format!(
                    "line {line}: '{name}' may have no value here; give it one before, as in `let {name} = 0`"
                ));
            }
        }
    }
    Ok(())
}

fn check_function(f: &mut FnDef, fixed: &HashSet<String>, scope: Scope) {
    if is_low_level(f) {
        return;
    }
    let params = f.params.iter().map(|p| p.name.clone()).collect();
    check_body(&mut f.body, params, fixed, scope);
}

/// The top-level statements run in order, wherever they stand.
fn check_top_level(prog: &mut Program, fixed: &HashSet<String>, scope: Scope) {
    let is_stmt = |i: &Item| matches!(i, Item::Stmt(_));
    let Some(first) = prog.iter().position(is_stmt) else {
        return;
    };
    let mut body = Vec::new();
    let mut rest = Vec::with_capacity(prog.len());
    for item in prog.drain(..) {
        match item {
            Item::Stmt(s) => body.push(s),
            other => rest.push(other),
        }
    }
    check_body(&mut body, HashSet::new(), fixed, scope);
    rest.splice(first..first, body.into_iter().map(Item::Stmt));
    *prog = rest;
}

fn check_body(body: &mut Vec<Stmt>, params: HashSet<String>, fixed: &HashSet<String>, scope: Scope) {
    let mut names = Names::default();
    names.block(body);
    names.assigned.retain(|n| !fixed.contains(n));
    names.declared.retain(|n| !fixed.contains(n));
    let names = match scope {
        Scope::All => &names.declared | &names.assigned,
        Scope::Declared => &names.declared - &names.assigned,
    };
    if names.is_empty() {
        return;
    }
    let mut flow = Flow {
        names,
        seen: params.clone(),
        loops: Vec::new(),
        checked: BTreeSet::new(),
        early: BTreeSet::new(),
        line: 0,
        first: None,
    };
    let start = params.into_iter().map(|p| (p, State::Set)).collect();
    flow.block(body, start);
    if flow.checked.is_empty() {
        return;
    }
    set_flags(body, &flow.checked);
    let flags = flow.checked.iter().map(|n| bind(flag(n), Expr::Bool(false)));
    let early = flow.early.iter().map(|n| bind(n.clone(), Expr::Nil));
    let start: Vec<Stmt> = flags.chain(early).collect();
    body.splice(0..0, start);
}

/// The names a function binds, without the variables of comprehensions.
#[derive(Default)]
struct Names {
    declared: HashSet<String>,
    assigned: HashSet<String>,
}

impl Names {
    fn block(&mut self, block: &[Stmt]) {
        for s in block {
            match s {
                Stmt::Let { name, .. } => {
                    self.declared.insert(name.clone());
                }
                Stmt::Assign {
                    target: Expr::Ident(name),
                    ..
                } => {
                    self.assigned.insert(name.clone());
                }
                Stmt::For { var, body, .. } => {
                    self.declared.insert(var.clone());
                    self.block(body);
                }
                Stmt::While { body, .. } => self.block(body),
                Stmt::If {
                    then, elifs, els, ..
                } => {
                    self.block(then);
                    elifs.iter().for_each(|(_, b)| self.block(b));
                    els.iter().for_each(|b| self.block(b));
                }
                Stmt::Try {
                    body,
                    catch_var,
                    catch_body,
                } => {
                    self.block(body);
                    self.declared.insert(catch_var.clone());
                    self.block(catch_body);
                }
                Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => self.block(b),
                _ => {}
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    /// Set on some paths.
    Maybe,
    Set,
}

/// The state of each variable; one that is missing is not set on any path.
type States = HashMap<String, State>;

struct Loop {
    /// Names that the body sets for later rounds.
    assigned: HashSet<String>,
    /// The states at each `break`.
    breaks: Vec<States>,
}

struct Flow {
    names: HashSet<String>,
    /// Names bound above the current place in the source.
    seen: HashSet<String>,
    loops: Vec<Loop>,
    checked: BTreeSet<String>,
    /// Read above their first assignment, in a loop.
    early: BTreeSet<String>,
    /// The source line that the walk has reached.
    line: usize,
    /// The first variable that needs a check, and its line.
    first: Option<(String, usize)>,
}

impl Flow {
    fn block(&mut self, block: &mut Vec<Stmt>, start: States) -> Option<States> {
        let mut states = Some(start);
        let mut out = Vec::with_capacity(block.len());
        for mut s in std::mem::take(block) {
            if let Some(now) = states {
                let mut missing = Vec::new();
                states = self.stmt(&mut s, now, &mut missing);
                if let (Some(name), None) = (missing.first(), &self.first) {
                    self.first = Some((name.clone(), self.line));
                }
                out.extend(missing.iter().map(|n| check(n)));
            }
            out.push(s);
        }
        *block = out;
        states
    }

    /// Follow one statement. `missing` gets the variables to check before it.
    /// Returns the states after it, or `None` if it does not go on.
    fn stmt(&mut self, s: &mut Stmt, mut now: States, missing: &mut Vec<String>) -> Option<States> {
        match s {
            Stmt::Let { name, value, .. }
            | Stmt::Assign {
                target: Expr::Ident(name),
                value,
            } => {
                self.expr(value, &mut now, missing);
                self.set(name, &mut now);
            }
            Stmt::Assign { target, value } | Stmt::DerefAssign { ptr: target, value } => {
                self.expr(value, &mut now, missing);
                self.expr(target, &mut now, missing);
            }
            Stmt::ExprStmt(e) | Stmt::Yield(Some(e)) => self.expr(e, &mut now, missing),
            Stmt::Return(e) => {
                if let Some(e) = e {
                    self.expr(e, &mut now, missing);
                }
                return None;
            }
            Stmt::Raise(e) => {
                self.expr(e, &mut now, missing);
                return None;
            }
            Stmt::Break => {
                if let Some(l) = self.loops.last_mut() {
                    l.breaks.push(now);
                }
                return None;
            }
            Stmt::Continue => return None,
            Stmt::SrcLine(line) => self.line = *line as usize,
            Stmt::Yield(None) => {}
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                self.expr(cond, &mut now, missing);
                let mut ends = vec![self.block(then, now.clone())];
                for (c, b) in elifs {
                    self.maybe_run(c, &now);
                    ends.push(self.block(b, now.clone()));
                }
                ends.push(match els {
                    Some(b) => self.block(b, now),
                    None => Some(now),
                });
                return merge(ends);
            }
            Stmt::While { cond, body } => {
                // The first test always runs, and later ones know no less.
                self.enter_loop(body);
                self.expr(cond, &mut now, missing);
                let end = self.block(body, now.clone());
                let forever = matches!(cond, Expr::Bool(true));
                let skipped = if forever { None } else { Some(now) };
                return self.leave_loop(skipped, if forever { None } else { end });
            }
            Stmt::For { var, iter, body } => {
                self.expr(iter, &mut now, missing);
                self.enter_loop(body);
                let mut round = now.clone();
                self.set(var, &mut round);
                let end = self.block(body, round);
                return self.leave_loop(Some(now), end);
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                let mut caught = now.clone();
                let end = self.block(body, now);
                self.set(catch_var, &mut caught);
                return merge(vec![end, self.block(catch_body, caught)]);
            }
            Stmt::Unsafe(b) => return self.block(b, now),
            Stmt::Defer(b) | Stmt::ErrDefer(b) => {
                self.block(b, now.clone());
            }
        }
        Some(now)
    }

    fn set(&mut self, name: &str, now: &mut States) {
        self.seen.insert(name.to_string());
        now.insert(name.to_string(), State::Set);
    }

    fn enter_loop(&mut self, body: &[Stmt]) {
        let mut names = Names::default();
        names.block(body);
        self.loops.push(Loop {
            assigned: &names.assigned | &names.declared,
            breaks: Vec::new(),
        });
    }

    fn leave_loop(&mut self, skipped: Option<States>, end: Option<States>) -> Option<States> {
        let breaks = self.loops.pop().expect("entered above").breaks;
        let ends = breaks.into_iter().map(Some).chain([skipped, end]);
        merge(ends.collect())
    }

    /// Whether reading `name` here can come before every assignment.
    fn may_be_unset(&mut self, name: &str, now: &States) -> bool {
        if !self.names.contains(name) || now.get(name) == Some(&State::Set) {
            return false;
        }
        if self.seen.contains(name) {
            return true;
        }
        // A name that nothing above binds is an error of its own, unless an
        // earlier round of a loop can have set it.
        let early = self.loops.iter().any(|l| l.assigned.contains(name));
        if early {
            self.early.insert(name.to_string());
        }
        early
    }

    /// Follow an expression that runs whenever its statement does.
    fn expr(&mut self, e: &mut Expr, now: &mut States, missing: &mut Vec<String>) {
        match e {
            Expr::Ident(name) => {
                if self.may_be_unset(name, now) {
                    self.checked.insert(name.clone());
                    missing.push(name.clone());
                    // The check raises, so the variable is set from here on.
                    now.insert(name.clone(), State::Set);
                }
            }
            Expr::Binary {
                op: BinOp::And | BinOp::Or,
                lhs,
                rhs,
            } => {
                self.expr(lhs, now, missing);
                self.maybe_run(rhs, now);
            }
            Expr::IfElse { cond, then, els } => {
                self.expr(cond, now, missing);
                self.maybe_run(then, now);
                self.maybe_run(els, now);
            }
            Expr::ListComp {
                elem,
                var,
                iter,
                cond,
            } => {
                self.expr(iter, now, missing);
                let mut round = now.clone();
                round.insert(var.clone(), State::Set);
                self.maybe_run(elem, &round);
                if let Some(c) = cond {
                    self.maybe_run(c, &round);
                }
            }
            Expr::AddrOf(inner) if matches!(**inner, Expr::Ident(_)) => {}
            _ => children(e, &mut |c| self.expr(c, now, missing)),
        }
    }

    /// Follow an expression that may be skipped: its checks go around it.
    fn maybe_run(&mut self, e: &mut Expr, now: &States) {
        let mut missing = Vec::new();
        self.expr(e, &mut now.clone(), &mut missing);
        for name in missing {
            let value = std::mem::replace(e, Expr::Nil);
            *e = Expr::IfElse {
                cond: Box::new(Expr::Ident(flag(&name))),
                then: Box::new(value),
                els: Box::new(raise(&name)),
            };
        }
    }
}

/// What is known where several paths meet.
fn merge(ends: Vec<Option<States>>) -> Option<States> {
    let mut ends = ends.into_iter().flatten();
    let mut out = ends.next()?;
    for end in ends {
        for (name, state) in out.iter_mut() {
            if end.get(name) != Some(&State::Set) {
                *state = State::Maybe;
            }
        }
        for name in end.into_keys() {
            out.entry(name).or_insert(State::Maybe);
        }
    }
    Some(out)
}

/// Set the flag of each variable in `checked` where it gets a value.
fn set_flags(block: &mut Vec<Stmt>, checked: &BTreeSet<String>) {
    let mark = |name: &str| Stmt::Assign {
        target: Expr::Ident(flag(name)),
        value: Expr::Bool(true),
    };
    let mut out = Vec::with_capacity(block.len());
    for mut s in std::mem::take(block) {
        let mut set = None;
        match &mut s {
            Stmt::Let { name, .. }
            | Stmt::Assign {
                target: Expr::Ident(name),
                ..
            } if checked.contains(name) => set = Some(mark(name)),
            Stmt::For { var: name, body, .. } => {
                set_flags(body, checked);
                if checked.contains(name) {
                    body.insert(0, mark(name));
                }
            }
            Stmt::While { body, .. } => set_flags(body, checked),
            Stmt::If {
                then, elifs, els, ..
            } => {
                set_flags(then, checked);
                elifs.iter_mut().for_each(|(_, b)| set_flags(b, checked));
                els.iter_mut().for_each(|b| set_flags(b, checked));
            }
            Stmt::Try {
                body,
                catch_var: name,
                catch_body,
            } => {
                set_flags(body, checked);
                set_flags(catch_body, checked);
                if checked.contains(name) {
                    catch_body.insert(0, mark(name));
                }
            }
            Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => set_flags(b, checked),
            _ => {}
        }
        out.push(s);
        out.extend(set);
    }
    *block = out;
}

fn flag(name: &str) -> String {
    format!("{name}.set")
}

fn bind(name: String, value: Expr) -> Stmt {
    Stmt::Let {
        name,
        mutable: true,
        ty: Type::Unknown,
        value,
    }
}

fn check(name: &str) -> Stmt {
    Stmt::If {
        cond: Expr::Unary {
            op: UnOp::Not,
            expr: Box::new(Expr::Ident(flag(name))),
        },
        then: vec![Stmt::ExprStmt(raise(name))],
        elifs: Vec::new(),
        els: None,
    }
}

fn raise(name: &str) -> Expr {
    let shown = crate::imports::source_name(name).to_string();
    Expr::Method {
        obj: Box::new(Expr::Ident("#vars".to_string())),
        name: "unset".to_string(),
        args: vec![Expr::Str(std::sync::Arc::new(shown.into()))],
    }
}
