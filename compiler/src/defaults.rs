//! Default-argument expansion. Collects each free function's trailing param
//! defaults, then pads call sites that omit those args. Runs after imports are
//! merged and before desugar, so both backends see fully-applied calls - no
//! codegen/interp changes, no runtime cost, output stays byte-identical.
use crate::ast::*;
use crate::builtin_names::children;
use std::collections::HashMap;

// fn name -> its param defaults (None = required, Some = has a default expr).
type Defaults = HashMap<String, Vec<Option<Expr>>>;

pub fn expand_program(prog: &mut Program) -> Result<(), crate::CompileError> {
    let mut defs: Defaults = HashMap::new();
    for item in prog.iter() {
        match item {
            Item::Fn(f) => {
                if f.params.iter().any(|p| p.is_rest) {
                    continue; // call_args.rs has put its arguments in order
                }
                let ds: Vec<Option<Expr>> = f.params.iter().map(|p| p.default.clone()).collect();
                validate(&f.name, &ds)?;
                if ds.iter().any(|d| d.is_some()) {
                    defs.insert(f.name.clone(), ds);
                }
            }
            // Methods are padded at call sites after receiver resolution (the
            // defaults pass cannot know the receiver type). Validate the shape
            // here so a bad signature fails before codegen.
            Item::Struct(s) => {
                for m in s.methods.iter().filter(|m| !m.params.iter().any(|p| p.is_rest)) {
                    let ds: Vec<Option<Expr>> =
                        m.params.iter().map(|p| p.default.clone()).collect();
                    validate(&format!("{}.{}", s.name, m.name), &ds)?;
                }
            }
            _ => {}
        }
    }
    // A defaulted function used **as a value** loses its defaults: the direct
    // call path pads at the call site, but indirect calls (`let f = fn_name`,
    // passing it to `map`, storing it in a list) go through the generic call
    // ABI, which has no defaults descriptor. Byte-identical backends cannot
    // invent missing args there, so make it a clear compile error instead of a
    // backend-specific arity panic.
    let mut value_refs = ValueRefs::default();
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => {
                value_refs.push_scope(f.params.iter().map(|p| p.name.clone()));
                value_refs.walk_block(&mut f.body, &defs);
                value_refs.pop_scope();
            }
            Item::Struct(s) => {
                for m in s.methods.iter_mut() {
                    value_refs.push_scope(
                        std::iter::once("self".to_string())
                            .chain(m.params.iter().map(|p| p.name.clone())),
                    );
                    value_refs.walk_block(&mut m.body, &defs);
                    value_refs.pop_scope();
                }
            }
            Item::Stmt(s) => value_refs.walk_stmt(s, &defs),
            // A variable of a module.
            Item::Static { value, .. } => value_refs.walk_expr(value, &defs),
            Item::Const { .. }
            | Item::ExternBlock(_)
            | Item::Trait(_)
            | Item::Enum(_)
            | Item::TypeAlias { .. }
            | Item::Import(_) => {}
        }
    }
    if let Some(name) = value_refs.refs.iter().min() {
        let name = crate::imports::source_name(name);
        return Err(crate::CompileError::Parse(format!(
            "fn {name}: default arguments are not available through function values"
        )));
    }
    Ok(())
}

use std::collections::HashSet;

#[derive(Default)]
struct ValueRefs {
    refs: HashSet<String>,
    scopes: Vec<HashSet<String>>,
}
// A defaulted param can't be followed by a required one (call padding is
// trailing-only, so a gap would be unfillable).
fn validate(name: &str, ds: &[Option<Expr>]) -> Result<(), crate::CompileError> {
    let mut seen = false;
    for d in ds {
        if d.is_some() {
            seen = true;
        } else if seen {
            let name = crate::imports::source_name(name);
            return Err(crate::CompileError::Parse(format!(
                "fn {name}: a parameter without a default cannot follow one with a default"
            )));
        }
    }
    Ok(())
}

// Pad a call to `name` if it omits trailing defaulted args. Caller-supplied
// args always win; only the missing tail is filled from the defaults.
fn pad(name: &str, args: &mut Vec<Expr>, defs: &Defaults) {
    let Some(ds) = defs.get(name) else { return };
    if args.len() >= ds.len() {
        return;
    }
    for d in &ds[args.len()..] {
        match d {
            Some(e) => args.push(e.clone()),
            None => return, // hit a required slot: leave it, backend will error
        }
    }
}

impl ValueRefs {
    fn push_scope(&mut self, names: impl IntoIterator<Item = String>) {
        self.scopes.push(names.into_iter().collect());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn define_local(&mut self, name: &str) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name.to_string());
        } else {
            self.scopes.push(HashSet::from([name.to_string()]));
        }
    }

    fn is_shadowed(&self, name: &str) -> bool {
        self.scopes.iter().any(|s| s.contains(name))
    }

    // Direct calls (`Ident("fn_name")` as a `Call` callee) are fine: the pad
    // pass filled them already. Any other mention of a defaulted function name
    // is a function *value* and loses its defaults.
    fn reflect_call_arg(&mut self, name: &str, defs: &Defaults) {
        if !self.is_shadowed(name) && defs.contains_key(name) {
            self.refs.insert(name.to_string());
        }
    }

    fn walk_block(&mut self, body: &mut [Stmt], defs: &Defaults) {
        for s in body.iter_mut() {
            self.walk_stmt(s, defs);
        }
    }

    fn walk_stmt(&mut self, s: &mut Stmt, defs: &Defaults) {
        match s {
            Stmt::Let { name, value, .. } => {
                self.walk_expr(value, defs);
                self.define_local(name);
            }
            Stmt::Assign { target, value } => {
                self.walk_expr(target, defs);
                self.walk_expr(value, defs);
            }
            Stmt::DerefAssign { ptr, value } => {
                self.walk_expr(ptr, defs);
                self.walk_expr(value, defs);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                self.push_scope(Vec::new());
                self.walk_block(body, defs);
                self.pop_scope();
            }
            Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Raise(e) | Stmt::Yield(Some(e)) => {
                self.walk_expr(e, defs);
            }
            Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                self.walk_expr(cond, defs);
                self.push_scope(Vec::new());
                self.walk_block(then, defs);
                self.pop_scope();
                for (c, b) in elifs.iter_mut() {
                    self.walk_expr(c, defs);
                    self.push_scope(Vec::new());
                    self.walk_block(b, defs);
                    self.pop_scope();
                }
                if let Some(b) = els {
                    self.push_scope(Vec::new());
                    self.walk_block(b, defs);
                    self.pop_scope();
                }
            }
            Stmt::While { cond, body } => {
                self.walk_expr(cond, defs);
                self.push_scope(Vec::new());
                self.walk_block(body, defs);
                self.pop_scope();
            }
            Stmt::For { var, iter, body } => {
                self.walk_expr(iter, defs);
                self.push_scope(std::iter::once(var.clone()));
                self.walk_block(body, defs);
                self.pop_scope();
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                self.push_scope(Vec::new());
                self.walk_block(body, defs);
                self.pop_scope();
                self.push_scope(std::iter::once(catch_var.clone()));
                self.walk_block(catch_body, defs);
                self.pop_scope();
            }
        }
    }

    fn walk_expr(&mut self, e: &mut Expr, defs: &Defaults) {
        match e {
            Expr::Call { callee, args } => {
                if let Expr::Ident(name) = callee.as_ref() {
                    if !self.is_shadowed(name) {
                        pad(name, args, defs);
                    }
                    // direct call: no value-ref, keep walking its args
                } else {
                    self.walk_expr(callee, defs);
                }
                for a in args.iter_mut() {
                    self.walk_expr(a, defs);
                }
            }
            // As a value, the function takes the arguments without a default.
            Expr::Ident(name) if !self.is_shadowed(name) && defs.contains_key(name) => {
                let name = name.clone();
                let required = defs[&name].iter().filter(|d| d.is_none()).count();
                *e = crate::fn_values::function(required, |mut args| {
                    pad(&name, &mut args, defs);
                    Expr::Call {
                        callee: Box::new(Expr::Ident(name)),
                        args,
                    }
                });
            }
            Expr::Ident(_) => {}
            Expr::AddrOf(inner) if matches!(**inner, Expr::Ident(_)) => {
                if let Expr::Ident(name) = &**inner {
                    self.reflect_call_arg(name, defs);
                }
            }
            Expr::Unary { expr, .. }
            | Expr::Deref(expr)
            | Expr::AddrOf(expr)
            | Expr::Cast { expr, .. } => self.walk_expr(expr, defs),
            Expr::InlineAsm { inputs, .. } => {
                for a in inputs.iter_mut() {
                    self.walk_expr(a, defs);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.walk_expr(lhs, defs);
                self.walk_expr(rhs, defs);
            }
            Expr::NamedCall { callee, args } => {
                if let Expr::Ident(name) = callee.as_ref() {
                    self.reflect_call_arg(name, defs);
                } else {
                    self.walk_expr(callee, defs);
                }
                for (_, a) in args.iter_mut() {
                    self.walk_expr(a, defs);
                }
            }
            Expr::Method { obj, args, .. } => {
                self.walk_expr(obj, defs);
                for a in args.iter_mut() {
                    self.walk_expr(a, defs);
                }
            }
            Expr::Field { obj, .. } => self.walk_expr(obj, defs),
            Expr::Index { obj, index } => {
                self.walk_expr(obj, defs);
                self.walk_expr(index, defs);
            }
            Expr::Slice { obj, lo, hi } => {
                self.walk_expr(obj, defs);
                if let Some(lo) = lo {
                    self.walk_expr(lo, defs);
                }
                if let Some(hi) = hi {
                    self.walk_expr(hi, defs);
                }
            }
            Expr::List(xs) => {
                for x in xs.iter_mut() {
                    self.walk_expr(x, defs);
                }
            }
            Expr::Map(kvs) => {
                for (k, v) in kvs.iter_mut() {
                    self.walk_expr(k, defs);
                    self.walk_expr(v, defs);
                }
            }
            Expr::Range { lo, hi } => {
                self.walk_expr(lo, defs);
                self.walk_expr(hi, defs);
            }
            Expr::IfElse { cond, then, els } => {
                self.walk_expr(cond, defs);
                self.walk_expr(then, defs);
                self.walk_expr(els, defs);
            }
            Expr::ListComp {
                var,
                elem,
                iter,
                cond,
            } => {
                self.walk_expr(iter, defs);
                self.push_scope(std::iter::once(var.clone()));
                if let Some(c) = cond {
                    self.walk_expr(c, defs);
                }
                self.walk_expr(elem, defs);
                self.pop_scope();
            }
            Expr::Lambda { params, body } => {
                self.push_scope(params.iter().cloned());
                self.walk_block(body, defs);
                self.pop_scope();
            }
            Expr::FStr(parts) => {
                for p in parts.iter_mut() {
                    if let FStrPart::Expr(pe) = p {
                        self.walk_expr(pe, defs);
                    }
                }
            }
            _ => children(e, &mut |c| self.walk_expr(c, defs)),
        }
    }
}
