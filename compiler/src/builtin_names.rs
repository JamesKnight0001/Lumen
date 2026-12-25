//! User definitions that reuse a builtin function's name.
//!
//! Every engine and most optimizer passes recognize builtin calls by their bare
//! name (`sum(xs)`), so a program's own `fn sum` could lose to the builtin, or
//! be typed as if it were one. This pass runs once, before any of them, and
//! gives such a definition an internal name, as `imports` does for the
//! functions of an imported module. Afterwards a call written with a builtin
//! name always means the builtin.
//!
//! - A top-level function wins over the builtin for the whole program.
//! - Inside a function, a parameter or variable wins once it is bound, so
//!   `let len = len(xs)` still calls the builtin on the right-hand side.
//! - A name that is not called means the builtin too (see `fn_values`), unless
//!   a variable of that name is bound, or can be in a later round of a loop.
//! - At the top level a variable wins only when it is a function
//!   (`let max = fn(a, b) = a`). `let max = max(xs)` leaves `max` callable.
use crate::ast::*;
use std::collections::HashSet;

/// Prefixes in the shape `imports::demangle_message` removes. Imported modules
/// are numbered from 1 without leading zeros, so neither can collide with one.
const FN_PREFIX: &str = "__lm_m0__";
const VAR_PREFIX: &str = "__lm_m00__";

/// `__lm_is_struct(v)`: whether `v` is a struct or a value of an enum with
/// payloads. Only the compiler writes these names.
pub(crate) const IS_STRUCT: &str = "__lm_is_struct";
/// `__lm_is_variant(v, tag)`: whether `v` is a value of an enum with payloads
/// that has this tag. A `match` on any value may ask.
pub(crate) const IS_VARIANT: &str = "__lm_is_variant";

/// Every name the engines resolve to a builtin function in `name(args)`.
pub(crate) fn is_builtin_fn(name: &str) -> bool {
    matches!(
        name,
        "print"
            | "len"
            | "str"
            | "int"
            | "float"
            | "ord"
            | "chr"
            | "byte"
            | "is_digit"
            | "is_alpha"
            | "is_space"
            | "input"
            | "abs"
            | "round"
            | "sum"
            | "drop"
            | "likely"
            | "unlikely"
            | "min"
            | "max"
            | "exit"
            | "assert"
            | "type"
            | IS_STRUCT
            | IS_VARIANT
            | "range"
            | "enumerate"
            | "zip"
            | "handle_get"
            | "handle_release"
    )
}

/// The builtin names a program has taken over. The REPL keeps one across
/// submissions; a file starts empty.
#[derive(Default, Clone)]
pub struct UserNames {
    fns: HashSet<String>,
    /// Top-level variables with an internal name.
    vars: HashSet<String>,
    /// Those that hold a function, so a call means the variable.
    callable: HashSet<String>,
}

#[derive(Default)]
struct Frame {
    /// Builtin names this function, lambda or comprehension binds anywhere.
    declared: HashSet<String>,
    /// Those bound so far, in source order.
    bound: HashSet<String>,
    /// Those that an earlier round of a loop can have bound.
    maybe: HashSet<String>,
    /// Those that get an internal name.
    renamed: HashSet<String>,
}

/// Whether C or the linker looks for the function by its name, so that it
/// keeps it. Lumen code then calls a copy.
fn is_symbol(f: &FnDef) -> bool {
    f.exported || f.abi.is_some() || f.attrs.iter().any(|a| a.name == "no_mangle")
}

/// Another attribute may depend on the name of the symbol, so those functions
/// lose to the builtin.
fn symbol_matters(f: &FnDef) -> bool {
    let free =
        ["nogc", "inline", "cold", "fastmath", "test", "bench", "ignore", "should_panic", "no_mangle"];
    f.attrs.iter().any(|a| !free.contains(&a.name.as_str()))
}

pub fn rename_user_definitions(prog: &mut Program, names: &mut UserNames) {
    let mut top_scan = Scan::default();
    let mut fixed = HashSet::new();
    for item in prog.iter() {
        if let Item::Fn(f) = item {
            top_scan.fns.insert(f.name.clone());
        }
    }
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) if is_builtin_fn(&f.name) && !symbol_matters(f) => {
                names.fns.insert(f.name.clone());
            }
            Item::ExternBlock(b) => {
                for f in b.fns.iter_mut().filter(|f| is_builtin_fn(&f.local)) {
                    names.fns.insert(f.local.clone());
                    f.local = format!("{FN_PREFIX}{}", f.local);
                }
            }
            Item::Static { name, .. } | Item::Const { name, .. } => {
                top_scan.bind(name, false);
                fixed.insert(name.clone());
            }
            Item::Stmt(s) => top_scan.stmt(s),
            _ => {}
        }
    }
    for name in top_scan.declared.difference(&fixed) {
        if !top_scan.not_functions.contains(name) {
            names.vars.insert(name.clone());
            names.callable.insert(name.clone());
        } else {
            names.callable.remove(name);
            if top_scan.called.contains(name) {
                names.vars.insert(name.clone());
            }
        }
    }
    let mut r = Renamer {
        imported: false,
        fns: &names.fns,
        callable: &names.callable,
        used: HashSet::new(),
        frames: vec![Frame {
            declared: &top_scan.declared | &names.vars,
            bound: names.vars.clone(),
            maybe: HashSet::new(),
            renamed: names.vars.clone(),
        }],
    };
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => {
                let name = f.name.clone();
                r.item_of(&name, |r| r.function(f));
            }
            Item::Struct(s) => {
                let name = s.name.clone();
                r.item_of(&name, |r| s.methods.iter_mut().for_each(|m| r.function(m)));
            }
            Item::Static { name, value, .. } | Item::Const { name, value, .. } => r.item_of(name, |r| r.expr(value)),
            _ => {}
        }
    }
    // Top-level statements run in order, so a binding counts from its own line.
    let earlier = &names.vars - &top_scan.declared;
    r.frames[0].bound = earlier;
    for item in prog.iter_mut() {
        match item {
            Item::Stmt(Stmt::Let { name, value, .. }) if is_imported(name) => {
                r.item_of(name, |r| r.expr(value));
            }
            Item::Stmt(s) => r.stmt(s),
            _ => {}
        }
    }
    let used = r.used;

    let mut inner = Vec::new();
    for item in prog.iter_mut() {
        let Item::Fn(f) = item else { continue };
        if !names.fns.contains(&f.name) {
            continue;
        }
        let internal = format!("{FN_PREFIX}{}", f.name);
        if !is_symbol(f) {
            f.name = internal;
        } else if used.contains(&f.name) {
            // The C name must stay, so the export forwards to a renamed copy.
            let mut copy = f.clone();
            copy.name = internal.clone();
            copy.exported = false;
            copy.attrs.retain(|a| a.name != "no_mangle");
            inner.push(Item::Fn(copy));
            f.body = vec![Stmt::Return(Some(Expr::Call {
                callee: Box::new(Expr::Ident(internal)),
                args: f
                    .params
                    .iter()
                    .map(|p| Expr::Ident(p.name.clone()))
                    .collect(),
            }))];
        }
    }
    prog.splice(0..0, inner);
}

/// What one function, lambda or the top level binds and calls.
#[derive(Default)]
struct Scan {
    /// The program's functions; filled in for the top level only.
    fns: HashSet<String>,
    declared: HashSet<String>,
    /// Declared names with a binding that is not visibly a function.
    not_functions: HashSet<String>,
    /// Builtin names used as a callee, or as a value ahead of any variable of
    /// that name, nested lambdas included.
    called: HashSet<String>,
    in_lambda: usize,
}

impl Scan {
    fn bind(&mut self, name: &str, is_function: bool) {
        if self.in_lambda == 0 && is_builtin_fn(name) {
            self.declared.insert(name.to_string());
            if !is_function {
                self.not_functions.insert(name.to_string());
            }
        }
    }

    fn stmt(&mut self, s: &mut Stmt) {
        match s {
            Stmt::Let { name, value, .. }
            | Stmt::Assign {
                target: Expr::Ident(name),
                value,
            } => {
                let is_lambda = matches!(value, Expr::Lambda { .. });
                if !is_lambda {
                    self.expr(value);
                }
                let is_function = match value {
                    Expr::Lambda { .. } => true,
                    Expr::Ident(n) => self.fns.contains(n) || is_builtin_fn(n),
                    _ => false,
                };
                self.bind(name, is_function);
                if is_lambda {
                    self.expr(value);
                }
                return;
            }
            Stmt::For { var, .. } => self.bind(var, false),
            Stmt::Try { catch_var, .. } => self.bind(catch_var, false),
            _ => {}
        }
        for part in parts(s) {
            match part {
                Part::Expr(e) => self.expr(e),
                Part::Block(b) => b.iter_mut().for_each(|s| self.stmt(s)),
            }
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Call { callee, .. } => {
                if let Expr::Ident(name) = &**callee {
                    if is_builtin_fn(name) {
                        self.called.insert(name.clone());
                    }
                }
            }
            Expr::Ident(name) if is_builtin_fn(name) && !self.declared.contains(name) => {
                self.called.insert(name.clone());
            }
            _ => {}
        }
        if let Expr::Lambda { body, .. } = e {
            self.in_lambda += 1;
            body.iter_mut().for_each(|s| self.stmt(s));
            self.in_lambda -= 1;
        } else {
            children(e, &mut |c| self.expr(c));
        }
    }
}

/// Whether `name` is of an imported module or the prelude.
fn is_imported(name: &str) -> bool {
    crate::imports::source_name(name) != name
}

struct Renamer<'a> {
    /// The code is of another module, where the program's own functions and
    /// variables are not visible.
    imported: bool,
    fns: &'a HashSet<String>,
    /// Top-level variables that a call may mean.
    callable: &'a HashSet<String>,
    /// Functions of `fns` that the program refers to.
    used: HashSet<String>,
    /// The top level, then the enclosing functions, innermost last.
    frames: Vec<Frame>,
}

impl Renamer<'_> {
    /// Visit the item `name` with the names that its module sees.
    fn item_of(&mut self, name: &str, visit: impl FnOnce(&mut Self)) {
        if !is_imported(name) {
            return visit(self);
        }
        let top = std::mem::take(&mut self.frames[0]);
        self.imported = true;
        visit(self);
        self.imported = false;
        self.frames[0] = top;
    }

    fn function(&mut self, f: &mut FnDef) {
        for p in &mut f.params {
            if let Some(d) = &mut p.default {
                self.expr(d);
            }
        }
        let mut params: Vec<&mut String> = f.params.iter_mut().map(|p| &mut p.name).collect();
        self.body(&mut params, &mut f.body);
    }

    fn body(&mut self, params: &mut [&mut String], body: &mut [Stmt]) {
        let mut scan = Scan::default();
        params.iter().for_each(|p| scan.bind(p, false));
        body.iter_mut().for_each(|s| scan.stmt(s));
        // Assigning to an enclosing scope's variable declares nothing here.
        let mut let_scan = scan.declared;
        let_scan.retain(|n| !self.frames.iter().any(|f| f.declared.contains(n)) || lets(body, n));
        self.push(let_scan, scan.called, params);
        body.iter_mut().for_each(|s| self.stmt(s));
        self.frames.pop();
    }

    /// Enter a scope whose `params` are bound from the start.
    fn push(
        &mut self,
        mut declared: HashSet<String>,
        called: HashSet<String>,
        params: &mut [&mut String],
    ) {
        let bound: HashSet<String> = params
            .iter()
            .filter(|p| is_builtin_fn(p))
            .map(|p| p.to_string())
            .collect();
        declared.extend(bound.iter().cloned());
        let renamed = &declared & &called;
        self.frames.push(Frame {
            declared,
            bound,
            maybe: HashSet::new(),
            renamed,
        });
        for p in params {
            self.bind(p);
        }
    }

    /// Record that `name` is bound from here on, and rename the binding.
    fn bind(&mut self, name: &mut String) {
        if !is_builtin_fn(name) {
            return;
        }
        let frame = self.frames.last_mut().expect("the top-level frame");
        frame.bound.insert(name.clone());
        if frame.renamed.contains(name) {
            *name = format!("{VAR_PREFIX}{name}");
        }
    }

    fn reference(&mut self, name: &mut String, called: bool) {
        if !is_builtin_fn(name) {
            return;
        }
        for (depth, frame) in self.frames.iter().enumerate().rev() {
            // A function does not follow the order of the top level.
            let top = depth == 0 && self.frames.len() > 1;
            let visible = frame.bound.contains(name)
                || !called && (frame.maybe.contains(name) || top && frame.declared.contains(name));
            if !visible || (called && depth == 0 && !self.callable.contains(name)) {
                continue;
            }
            if frame.renamed.contains(name) {
                *name = format!("{VAR_PREFIX}{name}");
            }
            return;
        }
        if !self.imported && self.fns.contains(name) {
            self.used.insert(name.clone());
            *name = format!("{FN_PREFIX}{name}");
        }
    }

    fn block(&mut self, body: &mut [Stmt]) {
        body.iter_mut().for_each(|s| self.stmt(s));
    }

    /// A loop's body or condition can run after the body has bound a name. A
    /// `let` in the body is new in each round.
    fn enter_loop(&mut self, body: &mut [Stmt]) {
        let mut scan = Scan::default();
        body.iter_mut().for_each(|s| scan.stmt(s));
        scan.declared.retain(|n| !lets(body, n));
        let frame = self.frames.last_mut().expect("the top-level frame");
        frame.maybe.extend(scan.declared);
    }

    fn stmt(&mut self, s: &mut Stmt) {
        match s {
            Stmt::Let { name, value, .. } => {
                // A lambda can call itself by the name it is bound to.
                if matches!(value, Expr::Lambda { .. }) {
                    self.bind(name);
                    self.expr(value);
                } else {
                    self.expr(value);
                    self.bind(name);
                }
            }
            Stmt::Assign {
                target: Expr::Ident(name),
                value,
            } => {
                self.expr(value);
                let here = self
                    .frames
                    .last()
                    .is_some_and(|f| f.declared.contains(name));
                if here {
                    self.bind(name);
                } else {
                    self.reference(name, false);
                }
            }
            Stmt::For { var, iter, body } => {
                self.expr(iter);
                self.enter_loop(body);
                self.bind(var);
                self.block(body);
            }
            Stmt::While { cond, body } => {
                self.enter_loop(body);
                self.expr(cond);
                self.block(body);
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                self.block(body);
                self.bind(catch_var);
                self.block(catch_body);
            }
            _ => {
                for part in parts(s) {
                    match part {
                        Part::Expr(e) => self.expr(e),
                        Part::Block(b) => self.block(b),
                    }
                }
            }
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Ident(name) => self.reference(name, false),
            Expr::Call { callee, args } => {
                match &mut **callee {
                    Expr::Ident(name) => self.reference(name, true),
                    other => self.expr(other),
                }
                args.iter_mut().for_each(|a| self.expr(a));
            }
            Expr::Lambda { params, body } => {
                let mut params: Vec<&mut String> = params.iter_mut().collect();
                self.body(&mut params, body);
            }
            Expr::ListComp {
                elem,
                var,
                iter,
                cond,
            } => {
                self.expr(iter);
                let mut scan = Scan::default();
                scan.bind(var, false);
                scan.expr(elem);
                if let Some(c) = cond {
                    scan.expr(c);
                }
                self.push(HashSet::new(), scan.called, &mut [var]);
                self.expr(elem);
                if let Some(c) = cond {
                    self.expr(c);
                }
                self.frames.pop();
            }
            _ => children(e, &mut |c| self.expr(c)),
        }
    }
}

/// Whether `body` binds `name` other than by plain assignment.
fn lets(body: &mut [Stmt], name: &str) -> bool {
    body.iter_mut().any(|s| {
        matches!(s, Stmt::Let { name: n, .. }
            | Stmt::For { var: n, .. }
            | Stmt::Try { catch_var: n, .. } if n == name)
            || parts(s).into_iter().any(|p| match p {
                Part::Block(b) => lets(b, name),
                Part::Expr(_) => false,
            })
    })
}

pub(crate) enum Part<'a> {
    Expr(&'a mut Expr),
    Block(&'a mut Vec<Stmt>),
}

/// The expressions and blocks directly inside a statement, in source order.
pub(crate) fn parts(s: &mut Stmt) -> Vec<Part<'_>> {
    use Part::{Block, Expr as E};
    match s {
        Stmt::Let { value, .. } => vec![E(value)],
        Stmt::Assign { target, value } => vec![E(target), E(value)],
        Stmt::DerefAssign { ptr, value } => vec![E(ptr), E(value)],
        Stmt::ExprStmt(e) | Stmt::Raise(e) | Stmt::Return(Some(e)) | Stmt::Yield(Some(e)) => {
            vec![E(e)]
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            let mut out = vec![E(cond), Block(then)];
            for (c, b) in elifs {
                out.push(E(c));
                out.push(Block(b));
            }
            if let Some(b) = els {
                out.push(Block(b));
            }
            out
        }
        Stmt::While { cond, body } => vec![E(cond), Block(body)],
        Stmt::For { iter, body, .. } => vec![E(iter), Block(body)],
        Stmt::Try {
            body, catch_body, ..
        } => vec![Block(body), Block(catch_body)],
        Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => vec![Block(b)],
        Stmt::Return(None)
        | Stmt::Yield(None)
        | Stmt::Break
        | Stmt::Continue
        | Stmt::SrcLine(_) => Vec::new(),
    }
}

/// Visit the direct subexpressions of `e`. Lambda bodies hold statements and
/// are left to the caller.
pub(crate) fn children(e: &mut Expr, f: &mut dyn FnMut(&mut Expr)) {
    match e {
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Str(_)
        | Expr::ByteStr(_)
        | Expr::Utf16Str(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Zeroed
        | Expr::Ident(_)
        | Expr::SelfExpr
        | Expr::SizeOf(_)
        | Expr::AlignOf(_)
        | Expr::OffsetOf { .. }
        | Expr::Lambda { .. } => {}
        Expr::FStr(ps) => {
            for p in ps {
                if let FStrPart::Expr(e) = p {
                    f(e);
                }
            }
        }
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Await(expr)
        | Expr::Cast { expr, .. } => f(expr),
        Expr::InlineAsm { inputs: xs, .. }
        | Expr::List(xs)
        | Expr::Closure { captures: xs, .. } => xs.iter_mut().for_each(f),
        Expr::Binary { lhs: a, rhs: b, .. }
        | Expr::Range { lo: a, hi: b }
        | Expr::Index { obj: a, index: b } => {
            f(a);
            f(b);
        }
        Expr::Call { callee, args } => {
            f(callee);
            args.iter_mut().for_each(f);
        }
        Expr::TypeApp { callee, .. } => f(callee),
        Expr::NamedCall { callee, args } => {
            f(callee);
            args.iter_mut().for_each(|(_, a)| f(a));
        }
        Expr::Field { obj, .. } => f(obj),
        Expr::Method { obj, args, .. } => {
            f(obj);
            args.iter_mut().for_each(f);
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                f(k);
                f(v);
            }
        }
        Expr::IfElse { cond, then, els } => {
            f(cond);
            f(then);
            f(els);
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            f(iter);
            f(elem);
            if let Some(c) = cond {
                f(c);
            }
        }
        Expr::Slice { obj, lo, hi } => {
            f(obj);
            if let Some(e) = lo {
                f(e);
            }
            if let Some(e) = hi {
                f(e);
            }
        }
    }
}
