//! Variables that reuse the name of a function: `let total = total(xs)`.
//!
//! The rule is the tree interpreter's. A name means the variable once it is
//! bound. A call reaches the function while the variable does not hold
//! something callable, so `total(ys)` after the line above still calls it. A
//! function can run before or after a top-level variable is bound, so there the
//! variable may or may not hold a value of its own.
//!
//! The compiled engines look a call up by name and would settle on the variable
//! or the function for a whole scope. This pass gives such a variable an
//! internal name before any engine sees it, so the two never share one. It
//! follows statement order: a use before the binding means the function. Where
//! the order depends on the path taken (a binding inside an `if` or a loop),
//! the variable starts out holding the function.
//!
//! A variable named like a builtin module (`let json = json.parse(text)`) is
//! treated the same way. Where it may or may not be bound, `json.parse` is the
//! module's function unless values have a method of that name.
//!
//! It runs on each file before imports are resolved, because `imports` also
//! tells functions and variables apart by name.
use crate::ast::*;
use crate::builtin_names::{children, is_builtin_fn, parts, Part};
use crate::builtins;
use std::collections::{HashMap, HashSet};

pub(crate) struct Options {
    /// The entry file, whose top-level variables only it can name. Other files
    /// may export theirs, so those keep their names.
    pub entry: bool,
    /// The target has function values and `type()`.
    pub hosted: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Unbound,
    /// Bound on some paths only.
    Maybe,
    Bound,
}

struct Var {
    state: State,
    /// Whether every value it gets is a function, or none is, if known.
    callable: Option<bool>,
    init: Init,
}

/// What the variable has to hold from the start of its scope.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Init {
    Nothing,
    /// Anything that is not callable: only calls look at it.
    Nil,
    Function,
}

type Frame = HashMap<String, Var>;
type States = HashMap<String, State>;

pub(crate) fn separate_names(prog: &mut Program, options: &Options) {
    let mut imported = HashSet::new();
    let mut fns = HashSet::new();
    let mut fixed = HashSet::new();
    for item in prog.iter() {
        match item {
            Item::Fn(f) => {
                fns.insert(f.name.clone());
            }
            // One with `...` is no value that a variable could start with.
            Item::ExternBlock(b) => fns.extend(b.fns.iter().filter(|f| !f.is_variadic).map(|f| f.local.clone())),
            Item::Import(i) => imported.extend(i.names.iter().map(|n| {
                let alias = i.name_aliases.iter().find(|(from, _)| from == n);
                alias.map_or(n, |(_, to)| to).clone()
            })),
            Item::Static { name, .. } | Item::Const { name, .. } => {
                fixed.insert(name.clone());
            }
            _ => {}
        }
    }
    fns.extend(imported.iter().cloned());
    // `builtin_names` handles those, with a simpler rule.
    fns.retain(|n| !is_builtin_fn(n));
    let mut bound = HashSet::new();
    for_each_binding(prog, &mut |n| {
        if fns.contains(n) || builtins::is_module(n) {
            bound.insert(n.to_string());
        }
    });
    if bound.is_empty() {
        return;
    }
    let mut pass = Pass {
        values: prog
            .iter()
            .filter_map(|i| match i {
                Item::Fn(f) if f.params.iter().all(|p| p.default.is_none() && !p.is_rest) => Some(f.name.clone()),
                _ => None,
            })
            .collect(),
        functions: fns.intersection(&bound).cloned().collect(),
        names: bound,
        methods: prog
            .iter()
            .filter_map(|i| match i {
                Item::Struct(s) => Some(s.methods.iter().map(|m| m.name.clone())),
                _ => None,
            })
            .flatten()
            .collect(),
        imported,
        type_is_builtin: !fns.contains("type") && !defines_type(prog),
        callable_structs: prog.iter().any(
            |i| matches!(i, Item::Struct(s) if s.methods.iter().any(|m| m.name == "__call__")),
        ),
        frames: Vec::new(),
        in_function: false,
        hosted: options.hosted,
        dynamic: options.hosted,
    };
    pass.program(prog, options.entry, &fixed);
}

fn defines_type(prog: &mut Program) -> bool {
    let mut found = prog
        .iter()
        .any(|i| matches!(i, Item::Fn(f) if f.name == "type"));
    for_each_binding(prog, &mut |n| found |= n == "type");
    found
}

/// Call `f` with every name that a parameter or a statement binds.
pub(crate) fn for_each_binding(prog: &mut Program, f: &mut dyn FnMut(&str)) {
    let mut function = |def: &mut FnDef| {
        def.params.iter().for_each(|p| f(&p.name));
        block_bindings(&mut def.body, f);
    };
    for item in prog.iter_mut() {
        match item {
            Item::Fn(def) => function(def),
            Item::Struct(s) => s.methods.iter_mut().for_each(&mut function),
            _ => {}
        }
    }
    for item in prog.iter_mut() {
        if let Item::Stmt(s) = item {
            block_bindings(std::slice::from_mut(s), f);
        }
    }
}

/// Call `f` with every constant, static and variable of the top level.
pub(crate) fn for_each_top_level_binding(prog: &mut Program, f: &mut dyn FnMut(&str)) {
    for item in prog.iter_mut() {
        match item {
            Item::Const { name, .. } | Item::Static { name, .. } => f(name),
            Item::Stmt(s) => block_bindings(std::slice::from_mut(s), f),
            _ => {}
        }
    }
}

/// Call `f` with every name that `block` binds, nested functions included.
fn block_bindings(block: &mut [Stmt], f: &mut dyn FnMut(&str)) {
    for s in block {
        match s {
            Stmt::Let { name, .. }
            | Stmt::Assign {
                target: Expr::Ident(name),
                ..
            } => f(name),
            Stmt::For { var, .. } => f(var),
            Stmt::Try { catch_var, .. } => f(catch_var),
            _ => {}
        }
        for part in parts(s) {
            match part {
                Part::Expr(e) => expr_bindings(e, f),
                Part::Block(b) => block_bindings(b, f),
            }
        }
    }
}

fn expr_bindings(e: &mut Expr, f: &mut dyn FnMut(&str)) {
    match e {
        Expr::Lambda { params, body } => {
            params.iter().for_each(|p| f(p));
            block_bindings(body, f);
        }
        Expr::ListComp { var, .. } => f(var),
        _ => {}
    }
    children(e, &mut |c| expr_bindings(c, f));
}

/// Whether a value is a function, when its syntax says so.
fn callable(ty: &Type, value: Option<&Expr>) -> Option<bool> {
    match ty {
        Type::FnPtr { .. } => return Some(true),
        Type::Named(n) if matches!(n.as_str(), "int" | "float" | "bool" | "str") => {
            return Some(false)
        }
        _ => {}
    }
    match value? {
        Expr::Lambda { .. } => Some(true),
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Str(_)
        | Expr::FStr(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::List(_)
        | Expr::Map(_)
        | Expr::ListComp { .. } => Some(false),
        _ => None,
    }
}

/// What a variable must hold to have the method that a call names.
enum Holds {
    /// Anything but nil.
    Value,
    Struct,
}

/// Internal names have the shape `imports::demangle_message` removes. Nested
/// scopes get distinct names.
fn internal(depth: usize, name: &str) -> String {
    format!("__lm_m{}__{name}", "0".repeat(depth + 2))
}

struct Pass {
    /// Functions, imported names included, and builtin modules that some
    /// variable is named after.
    names: HashSet<String>,
    /// The functions among `names`.
    functions: HashSet<String>,
    /// Methods of this file's structs.
    methods: HashSet<String>,
    /// This file's functions that can be used as values. One with default
    /// arguments cannot, and an imported one may have some.
    values: HashSet<String>,
    imported: HashSet<String>,
    type_is_builtin: bool,
    /// Some struct in this file has a `__call__` method.
    callable_structs: bool,
    /// The top level, then the enclosing functions, innermost last.
    frames: Vec<Frame>,
    /// Inside a function or method, not only in top-level statements.
    in_function: bool,
    hosted: bool,
    /// The current code can test what a variable holds.
    dynamic: bool,
}

impl Pass {
    fn program(&mut self, prog: &mut Program, entry: bool, fixed: &HashSet<String>) {
        let mut top = Frame::new();
        if entry {
            for item in prog.iter_mut() {
                if let Item::Stmt(s) = item {
                    self.declare(std::slice::from_mut(s), &mut top);
                }
            }
            top.retain(|n, _| !fixed.contains(n));
        }
        for v in top.values_mut() {
            v.state = State::Maybe;
        }
        self.frames.push(top);
        self.in_function = true;
        for item in prog.iter_mut() {
            match item {
                Item::Fn(f) => self.function(f),
                Item::Struct(s) => {
                    s.fields.iter_mut().filter_map(|f| f.default.as_mut()).for_each(|d| self.expr(d));
                    s.methods.iter_mut().for_each(|m| self.function(m));
                }
                _ => {}
            }
        }
        self.in_function = false;
        self.dynamic = self.hosted;
        for v in self.here().values_mut() {
            v.state = State::Unbound;
        }
        for item in prog.iter_mut() {
            if let Item::Stmt(s) = item {
                self.stmt(s);
            }
        }
        let first = prog.iter().position(|i| matches!(i, Item::Stmt(_)));
        let init = self.leave().into_iter().map(Item::Stmt);
        if let Some(at) = first {
            prog.splice(at..at, init);
        }
    }

    fn function(&mut self, f: &mut FnDef) {
        for p in &mut f.params {
            if let Some(d) = &mut p.default {
                self.expr(d);
            }
        }
        self.dynamic = self.hosted && !["nogc", "gpu", "gpu_device"].iter().any(|a| f.has_attr(a));
        let mut frame = Frame::new();
        // Headers for an exported function show its parameters' names.
        if !f.exported && f.abi.is_none() {
            let depth = self.frames.len();
            for p in &mut f.params {
                self.param(&mut p.name, callable(&p.ty, None), depth, &mut frame);
            }
        }
        self.body(frame, &mut f.body);
    }

    fn param(&self, name: &mut String, callable: Option<bool>, depth: usize, frame: &mut Frame) {
        if self.names.contains(name) {
            let var = Var {
                state: State::Bound,
                callable,
                init: Init::Nothing,
            };
            frame.insert(name.clone(), var);
            *name = internal(depth, name);
        }
    }

    fn body(&mut self, mut frame: Frame, body: &mut Vec<Stmt>) {
        self.declare(body, &mut frame);
        self.frames.push(frame);
        self.block(body);
        let init = self.leave();
        body.splice(0..0, init);
    }

    /// Close the innermost scope. Returns the statements that give a variable
    /// its function, for the start of the scope.
    fn leave(&mut self) -> Vec<Stmt> {
        let frame = self.frames.pop().expect("a scope");
        let depth = self.frames.len();
        let mut names: Vec<(String, Init)> = frame
            .into_iter()
            .filter(|(_, v)| v.init != Init::Nothing)
            .map(|(n, v)| (n, v.init))
            .collect();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        names
            .into_iter()
            .map(|(n, init)| {
                let mut value = Expr::Nil;
                if init == Init::Function {
                    value = Expr::Ident(n.clone());
                    self.expr(&mut value);
                }
                Stmt::Let {
                    name: internal(depth, &n),
                    mutable: true,
                    ty: Type::Unknown,
                    value,
                }
            })
            .collect()
    }

    /// Add the variables that `block` binds itself, not in a lambda.
    fn declare(&self, block: &mut [Stmt], frame: &mut Frame) {
        let mut found = Vec::new();
        self.declarations(block, &mut found);
        // Assigning to an enclosing scope's variable declares nothing here.
        let lets: HashSet<String> = found
            .iter()
            .filter(|(_, _, assigned)| !assigned)
            .map(|(n, _, _)| n.clone())
            .collect();
        for (name, callable, assigned) in found {
            if assigned && !lets.contains(&name) && !frame.contains_key(&name) {
                // A function cannot assign to a top-level variable.
                let mut outer = usize::from(self.in_function)..self.frames.len();
                let outer = outer.any(|d| self.frames[d].contains_key(&name));
                if outer || self.imported.contains(&name) {
                    continue;
                }
            }
            frame
                .entry(name)
                .and_modify(|v| {
                    if v.callable != callable {
                        v.callable = None;
                    }
                })
                .or_insert(Var {
                    state: State::Unbound,
                    callable,
                    init: Init::Nothing,
                });
        }
        // A lambda may store anything in a variable of this scope.
        for s in block {
            for part in parts(s) {
                if let Part::Expr(e) = part {
                    expr_bindings(e, &mut |n| {
                        if let Some(v) = frame.get_mut(n) {
                            v.callable = None;
                        }
                    });
                }
            }
        }
    }

    /// Name, whether it is callable, and whether this is a plain assignment.
    fn declarations(&self, block: &mut [Stmt], out: &mut Vec<(String, Option<bool>, bool)>) {
        for s in block {
            let binding = match &*s {
                Stmt::Let {
                    name, ty, value, ..
                } => Some((name, callable(ty, Some(value)), false)),
                Stmt::Assign {
                    target: Expr::Ident(name),
                    value,
                } => Some((name, callable(&Type::Unknown, Some(value)), true)),
                Stmt::For { var, .. } => Some((var, None, false)),
                Stmt::Try { catch_var, .. } => Some((catch_var, None, false)),
                _ => None,
            };
            if let Some((name, callable, assigned)) = binding {
                if self.names.contains(name) {
                    out.push((name.clone(), callable, assigned));
                }
            }
            for part in parts(s) {
                if let Part::Block(b) = part {
                    self.declarations(b, out);
                }
            }
        }
    }

    fn here(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("a scope")
    }

    fn states(&mut self) -> States {
        self.here()
            .iter()
            .map(|(n, v)| (n.clone(), v.state))
            .collect()
    }

    fn set_states(&mut self, states: &States) {
        for (n, v) in self.here() {
            v.state = states[n];
        }
    }

    /// Continue after paths that ended in `ends`.
    fn merge(&mut self, ends: &[States]) {
        for (n, v) in self.here() {
            v.state = if ends.iter().all(|s| s[n] == State::Bound) {
                State::Bound
            } else if ends.iter().all(|s| s[n] == State::Unbound) {
                State::Unbound
            } else {
                State::Maybe
            };
        }
    }

    /// The variable `name` belongs to the innermost scope: bind and rename it.
    fn bind(&mut self, name: &mut String) {
        let depth = self.frames.len() - 1;
        if let Some(v) = self.here().get_mut(name) {
            v.state = State::Bound;
            *name = internal(depth, name);
        }
    }

    /// The scopes whose variables the current code can use.
    fn visible(&self) -> std::ops::Range<usize> {
        usize::from(self.in_function && !self.dynamic)..self.frames.len()
    }

    /// The scope whose variable `name` means here; none means the function.
    fn lookup(&self, name: &str) -> Option<usize> {
        let depth = self.visible().rev().find(|&depth| {
            self.frames[depth]
                .get(name)
                .is_some_and(|v| v.state != State::Unbound)
        })?;
        // A function's own variable hides a top-level one from the start.
        let own = depth == 0 && self.in_function && self.frames[1..].iter().any(|f| f.contains_key(name));
        (!own).then_some(depth)
    }

    /// Use the variable at `depth`. If it may not be bound on every path, it
    /// needs `init`.
    fn use_variable(&mut self, depth: usize, name: &str, init: Init) -> String {
        let dynamic = self.dynamic;
        let v = self.frames[depth].get_mut(name).expect("a variable");
        if v.state != State::Bound && v.init < init && dynamic {
            v.init = init;
        }
        internal(depth, name)
    }

    fn block(&mut self, block: &mut [Stmt]) {
        block.iter_mut().for_each(|s| self.stmt(s));
    }

    /// A loop's body or condition can run after the body has bound a name.
    fn enter_loop(&mut self, body: &mut [Stmt]) {
        let mut found = Vec::new();
        self.declarations(body, &mut found);
        for (n, _, _) in found {
            if let Some(v) = self.here().get_mut(&n) {
                if v.state == State::Unbound {
                    v.state = State::Maybe;
                }
            }
        }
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
                if self.here().contains_key(name) {
                    self.bind(name);
                    return;
                }
                let found = self
                    .visible()
                    .rev()
                    .find(|&d| self.frames[d].contains_key(name));
                if let Some(depth) = found {
                    let v = self.frames[depth].get_mut(name).expect("a variable");
                    if v.state == State::Unbound {
                        v.state = State::Maybe;
                    }
                    *name = self.use_variable(depth, name, Init::Nil);
                }
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                self.expr(cond);
                let start = self.states();
                self.block(then);
                let mut ends = vec![self.states()];
                for (c, b) in elifs {
                    self.set_states(&start);
                    self.expr(c);
                    self.block(b);
                    ends.push(self.states());
                }
                self.set_states(&start);
                if let Some(b) = els {
                    self.block(b);
                }
                ends.push(self.states());
                self.merge(&ends);
            }
            Stmt::While { cond, body } => {
                self.enter_loop(body);
                self.expr(cond);
                let start = self.states();
                self.block(body);
                let end = self.states();
                self.merge(&[start, end]);
            }
            Stmt::For { var, iter, body } => {
                self.expr(iter);
                self.enter_loop(body);
                let start = self.states();
                self.bind(var);
                self.block(body);
                let end = self.states();
                self.merge(&[start, end]);
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                let start = self.states();
                self.block(body);
                let done = self.states();
                self.merge(&[start, done.clone()]);
                self.bind(catch_var);
                self.block(catch_body);
                let caught = self.states();
                self.merge(&[done, caught]);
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
            Expr::Ident(name) if self.names.contains(name) => {
                if let Some(depth) = self.lookup(name) {
                    let function = self.functions.contains(name);
                    let init = if function {
                        Init::Function
                    } else {
                        Init::Nothing
                    };
                    *name = self.use_variable(depth, name, init);
                }
            }
            Expr::Call { callee, args } => {
                args.iter_mut().for_each(|a| self.expr(a));
                match &mut **callee {
                    Expr::Ident(name) if self.names.contains(name) => {
                        let name = name.clone();
                        self.call(&name, e);
                    }
                    other => self.expr(other),
                }
            }
            Expr::Method { obj, name, args } if self.module_name(obj).is_some() => {
                args.iter_mut().for_each(|a| self.expr(a));
                let module = self.module_name(obj).expect("checked above");
                // `get` also takes a default.
                // A later builtin does not take a call away from a module that
                // has a function of that name.
                let later = crate::dispatch::added_method(name, args.len()).is_some()
                    && crate::builtins::lookup(&module, name).is_some();
                let of_values = (crate::llvmgen::builtin_method(name, args.len()).is_some() && !later)
                    || (name == "get" && args.len() == 2);
                // The kind a variable must not, or must, hold.
                let test = match (of_values, self.methods.contains(name)) {
                    (true, _) => Some(Holds::Value),
                    (_, true) => Some(Holds::Struct),
                    _ => None,
                };
                self.module_call(&module, test, e);
            }
            // An instance of a generic function.
            Expr::TypeApp { .. } => {}
            Expr::Lambda { params, body } => {
                let depth = self.frames.len();
                let mut frame = Frame::new();
                for p in params {
                    self.param(p, None, depth, &mut frame);
                }
                self.body(frame, body);
            }
            Expr::ListComp {
                elem,
                var,
                iter,
                cond,
            } => {
                self.expr(iter);
                let mut frame = Frame::new();
                self.param(var, None, self.frames.len(), &mut frame);
                self.frames.push(frame);
                if let Some(c) = cond {
                    self.expr(c);
                }
                self.expr(elem);
                self.frames.pop();
            }
            _ => children(e, &mut |c| self.expr(c)),
        }
    }

    /// The module that `obj` names, if a variable shares its name.
    fn module_name(&self, obj: &Expr) -> Option<String> {
        match obj {
            Expr::Ident(m) if self.names.contains(m) && builtins::is_module(m) => Some(m.clone()),
            _ => None,
        }
    }

    /// Resolve `module.f(...)`: a method of the variable `module` once that is
    /// bound, else the module's function. `test` is what the variable's type
    /// must pass for it to have such a method, if any value does.
    fn module_call(&mut self, module: &str, test: Option<Holds>, e: &mut Expr) {
        let Some(depth) = self.lookup(module) else {
            return;
        };
        let Expr::Method { obj, name, .. } = e else {
            return;
        };
        let maybe = self.frames[depth][module].state == State::Maybe;
        if !maybe || !(module == "async" || builtins::lookup(module, name).is_some()) {
            **obj = Expr::Ident(self.use_variable(depth, module, Init::Nothing));
            return;
        }
        let Some(test) = test else {
            return;
        };
        if !(self.dynamic && self.type_is_builtin) {
            **obj = Expr::Ident(internal(depth, module));
            return;
        }
        let var = Expr::Ident(self.use_variable(depth, module, Init::Nil));
        let mut method_call = e.clone();
        if let Expr::Method { obj, .. } = &mut method_call {
            **obj = var.clone();
        }
        let module_call = std::mem::replace(e, Expr::Nil);
        *e = Expr::IfElse {
            cond: Box::new(match test {
                Holds::Value => Expr::Binary {
                    op: BinOp::Ne,
                    lhs: Box::new(Expr::Call {
                        callee: Box::new(Expr::Ident("type".to_string())),
                        args: vec![var],
                    }),
                    rhs: Box::new(Expr::Str(std::sync::Arc::new("nil".to_string().into()))),
                },
                Holds::Struct => Expr::Call {
                    callee: Box::new(Expr::Ident(crate::builtin_names::IS_STRUCT.into())),
                    args: vec![var],
                },
            }),
            then: Box::new(method_call),
            els: Box::new(module_call),
        };
    }

    /// Resolve the callee of the call `e`: the variable `name` if it holds
    /// something callable, else the function.
    fn call(&mut self, name: &str, e: &mut Expr) {
        let Some(depth) = self.lookup(name) else {
            return;
        };
        let Expr::Call { callee, args } = e else {
            return;
        };
        if !self.functions.contains(name) {
            **callee = Expr::Ident(self.use_variable(depth, name, Init::Nothing));
            return;
        }
        let Var {
            state, callable, ..
        } = self.frames[depth][name];
        match callable {
            Some(false) => {}
            Some(true) if state == State::Bound || !self.dynamic => {
                **callee = Expr::Ident(internal(depth, name));
            }
            _ if self.dynamic && self.type_is_builtin => {
                let var = Expr::Ident(self.use_variable(depth, name, Init::Nil));
                let is_a = |kind: &str| Expr::Binary {
                    op: BinOp::Eq,
                    lhs: Box::new(Expr::Call {
                        callee: Box::new(Expr::Ident("type".to_string())),
                        args: vec![var.clone()],
                    }),
                    rhs: Box::new(Expr::Str(std::sync::Arc::new(kind.to_string().into()))),
                };
                let mut callable = is_a("fn");
                if self.callable_structs {
                    callable = Expr::Binary {
                        op: BinOp::Or,
                        lhs: Box::new(callable),
                        rhs: Box::new(Expr::Call {
                            callee: Box::new(Expr::Ident(crate::builtin_names::IS_STRUCT.into())),
                            args: vec![var.clone()],
                        }),
                    };
                }
                let choose = |then: Expr, els: Expr| Expr::IfElse {
                    cond: Box::new(callable),
                    then: Box::new(then),
                    els: Box::new(els),
                };
                // Two copies of nested calls could grow without bound.
                let copy = !args.iter().any(crate::compound::runs_code);
                if copy || !self.values.contains(name) {
                    let mut variable_call = e.clone();
                    if let Expr::Call { callee, .. } = &mut variable_call {
                        **callee = var;
                    }
                    let function_call = std::mem::replace(e, Expr::Nil);
                    *e = choose(variable_call, function_call);
                } else {
                    let function = std::mem::replace(&mut **callee, Expr::Nil);
                    **callee = choose(var, function);
                }
            }
            _ => {}
        }
    }
}
