//! Builtin functions as values: `names.map(len)`, `let f = math.sqrt`.
//!
//! The engines know builtins only as callees. This pass writes the function
//! around the call, `fn(x) = len(x)`, wherever the name stands for a value. It
//! runs after `builtin_names`, when a builtin's name means the builtin unless
//! a variable of that name is in reach.
use crate::ast::*;
use crate::builtin_names::{children, is_builtin_fn, parts, Part};
use crate::builtins;
use crate::byte_pointers;
use crate::shadow::for_each_top_level_binding;
use crate::CompileError;
use std::collections::{HashMap, HashSet};

/// `known` holds variables from outside `prog`, as a prompt has.
pub(crate) fn expand_program(
    prog: &mut Program,
    known: &HashSet<String>,
) -> Result<(), CompileError> {
    let mut top = known.clone();
    for_each_top_level_binding(prog, &mut |n| {
        top.insert(n.to_string());
    });
    let mut externs = HashMap::new();
    for item in prog.iter() {
        if let Item::ExternBlock(b) = item {
            externs.extend(b.fns.iter().map(|f| (f.local.clone(), f.clone())));
        }
    }
    let mut pass = Pass {
        top,
        externs,
        scopes: Vec::new(),
        line: 0,
        low_level: false,
        error: None,
    };
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => pass.function(f),
            Item::Struct(s) => {
                s.fields.iter_mut().filter_map(|f| f.default.as_mut()).for_each(|e| pass.expr(e));
                s.methods.iter_mut().for_each(|m| pass.function(m));
            }
            _ => {}
        }
    }
    for item in prog.iter_mut() {
        match item {
            Item::Stmt(s) => pass.stmt(s),
            // A variable of a module.
            Item::Static { value, .. } => pass.expr(value),
            _ => {}
        }
    }
    pass.error.map_or(Ok(()), |m| Err(CompileError::Parse(m)))
}

struct Pass {
    /// C functions, by the name that Lumen code uses.
    externs: HashMap<String, ExternFn>,
    /// Constants, statics and variables of the top level.
    top: HashSet<String>,
    /// What the current function and those around it bind anywhere.
    scopes: Vec<HashSet<String>>,
    line: u32,
    /// Inside a function for low-level code.
    low_level: bool,
    /// The first name that cannot be a value.
    error: Option<String>,
}

/// How many arguments a builtin takes, if every call has the same number.
fn arity(name: &str) -> Option<usize> {
    match name {
        "print" | "len" | "str" | "int" | "float" | "ord" | "chr" | "byte" | "is_digit" | "is_alpha"
        | "is_space" | "abs" | "round" | "sum" | "type" => Some(1),
        _ => None,
    }
}

/// Add the names that `block` binds, without those of nested functions.
fn bindings(block: &mut [Stmt], out: &mut HashSet<String>) {
    for s in block {
        match s {
            Stmt::Let { name, .. }
            | Stmt::Assign {
                target: Expr::Ident(name),
                ..
            }
            | Stmt::For { var: name, .. }
            | Stmt::Try {
                catch_var: name, ..
            } => {
                out.insert(name.clone());
            }
            _ => {}
        }
        for part in parts(s) {
            if let Part::Block(b) = part {
                bindings(b, out);
            }
        }
    }
}

impl Pass {
    fn function(&mut self, f: &mut FnDef) {
        // These have no functions as values, only the constants of `math`.
        self.low_level = f.abi.is_some() || ["nogc", "gpu", "gpu_device"].iter().any(|a| f.has_attr(a));
        f.params.iter_mut().filter_map(|p| p.default.as_mut()).for_each(|e| self.expr(e));
        self.body(f.params.iter().map(|p| p.name.clone()).collect(), &mut f.body);
        self.low_level = false;
    }

    fn body(&mut self, mut scope: HashSet<String>, body: &mut [Stmt]) {
        bindings(body, &mut scope);
        self.scopes.push(scope);
        self.block(body);
        self.scopes.pop();
    }

    fn block(&mut self, block: &mut [Stmt]) {
        block.iter_mut().for_each(|s| self.stmt(s));
    }

    fn stmt(&mut self, s: &mut Stmt) {
        if byte_pointers::loops_over_bytes(s) {
            self.fail(byte_pointers::USED_AS_TEXT);
        }
        match s {
            Stmt::SrcLine(n) => self.line = *n,
            Stmt::Assign { target, value } => {
                // The target names a place.
                if !matches!(target, Expr::Ident(_) | Expr::Field { .. }) {
                    self.expr(target);
                }
                self.expr(value);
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

    fn is_variable(&self, name: &str) -> bool {
        self.top.contains(name) || self.scopes.iter().any(|s| s.contains(name))
    }

    fn is_module(&self, e: &Expr) -> bool {
        matches!(e, Expr::Ident(m) if builtins::is_module(m) && !self.is_variable(m))
    }

    fn is_builtin(&self, e: &Expr) -> bool {
        !self.low_level && matches!(e, Expr::Ident(n) if is_builtin_fn(n) && !self.is_variable(n))
    }

    fn expr(&mut self, e: &mut Expr) {
        if byte_pointers::used_as_text(e, |callee| self.is_builtin(callee)) {
            self.fail(byte_pointers::USED_AS_TEXT);
        }
        match e {
            Expr::Ident(name) if !self.low_level && is_builtin_fn(name) && !self.is_variable(name) => {
                let Some(count) = arity(name) else {
                    self.fail(&format!(
                        "`{name}` is a builtin whose calls differ in their arguments; pass a function \
                         that calls it, such as `fn(x) = {name}(x)`"
                    ));
                    return;
                };
                let name = name.clone();
                *e = function(count, |args| Expr::Call {
                    callee: Box::new(Expr::Ident(name)),
                    args,
                });
            }
            Expr::Ident(name) if self.externs.contains_key(name) && !self.is_variable(name) => {
                let (count, is_variadic) = (self.externs[name].params.len(), self.externs[name].is_variadic);
                if is_variadic {
                    let shown = crate::imports::source_name(name);
                    self.fail(&format!(
                        "calls of the C function '{shown}' differ in their arguments; pass a function that \
                         calls it, such as `fn(x) = {shown}(x)`"
                    ));
                    return;
                }
                let name = name.clone();
                *e = function(count, |args| Expr::Call {
                    callee: Box::new(Expr::Ident(name)),
                    args,
                });
            }
            // The address of a C function.
            Expr::AddrOf(inner) if matches!(&**inner, Expr::Ident(n) if self.externs.contains_key(n)) => {}
            Expr::Field { obj, name } if self.is_module(obj) => {
                let Expr::Ident(module) = &**obj else { return };
                let Some(f) = builtins::lookup(module, name) else {
                    self.fail(&builtins::unknown_module_fn(module, name));
                    return;
                };
                if self.low_level && (f.arity != 0 || module != "math") {
                    return;
                }
                if f.arity == 0 && module == "math" {
                    // `math.pi` is the number, as in other languages.
                    let (obj, name) = (obj.clone(), name.clone());
                    *e = Expr::Method { obj, name, args: Vec::new() };
                    return;
                }
                if f.arity == 0 {
                    self.fail(&format!(
                        "`{module}.{name}` is a function: write `{module}.{name}()` for its value"
                    ));
                    return;
                }
                let (obj, name) = (obj.clone(), name.clone());
                *e = function(usize::from(f.arity), |args| Expr::Method { obj, name, args });
            }
            Expr::Call { callee, args } => {
                if !matches!(**callee, Expr::Ident(_)) {
                    self.expr(callee);
                }
                args.iter_mut().for_each(|a| self.expr(a));
                // `min(a, b)` is `min([a, b])`.
                let picks = matches!(&**callee, Expr::Ident(n) if n == "min" || n == "max");
                if picks && args.len() >= 2 && self.is_builtin(callee) {
                    *args = vec![Expr::List(std::mem::take(args))];
                }
                // With a number of digits, the result is no longer an integer.
                if args.len() == 2 && matches!(&**callee, Expr::Ident(n) if n == "round") && self.is_builtin(callee) {
                    *e = Expr::Method {
                        obj: Box::new(Expr::Ident("#num".into())),
                        name: "round".into(),
                        args: std::mem::take(args),
                    };
                }
            }
            Expr::Method { obj, args, .. } => {
                if !self.is_module(obj) {
                    self.expr(obj);
                }
                args.iter_mut().for_each(|a| self.expr(a));
            }
            Expr::NamedCall { args, .. } => args.iter_mut().for_each(|(_, a)| self.expr(a)),
            Expr::TypeApp { .. } => {}
            Expr::Binary {
                op: op @ (BinOp::Eq | BinOp::Ne),
                lhs,
                rhs,
            } if self.is_builtin(lhs) || self.is_builtin(rhs) => {
                let side = if self.is_builtin(rhs) { rhs } else { lhs };
                let Expr::Ident(name) = &**side else { return };
                let op = if *op == BinOp::Eq { "==" } else { "!=" };
                let message = match name.as_str() {
                    "int" => format!("`int` is a function, not a type to compare with; write `type(x) {op} \"i64\"`"),
                    "float" => format!("`float` is a function, not a type to compare with; write `type(x) {op} \"f64\"`"),
                    "str" => format!("`str` is a function, not a type to compare with; write `type(x) {op} \"str\"`"),
                    _ => format!("`{name}` is a builtin function; `{op}` cannot compare it"),
                };
                self.fail(&message);
            }
            Expr::Lambda { params, body } => self.body(params.iter().cloned().collect(), body),
            Expr::ListComp {
                elem,
                var,
                iter,
                cond,
            } => {
                self.expr(iter);
                self.scopes.push(HashSet::from([var.clone()]));
                self.expr(elem);
                if let Some(c) = cond {
                    self.expr(c);
                }
                self.scopes.pop();
            }
            _ => children(e, &mut |c| self.expr(c)),
        }
    }

    fn fail(&mut self, message: &str) {
        if self.error.is_none() {
            self.error = Some(format!("line {}: {message}", self.line));
        }
    }
}

/// `fn(a0, a1) = call(a0, a1)`.
pub(crate) fn function(count: usize, call: impl FnOnce(Vec<Expr>) -> Expr) -> Expr {
    let params: Vec<String> = (0..count).map(|i| format!("a{i}")).collect();
    let args = params.iter().cloned().map(Expr::Ident).collect();
    Expr::Lambda {
        params,
        body: vec![Stmt::Return(Some(call(args)))],
    }
}
