//! The arguments of calls whose function is known when the program is
//! compiled: names (`f(1, b=3)`), `*rest` parameters, and struct fields that
//! have a default.
//!
//! This pass puts every such argument in its place, so the engines only see
//! calls with the arguments in order. The parser writes `b=3` as a call of the
//! name `#arg` (see `named`), which no program can contain.
//!
//! The arguments keep the order they are written in. Where a name moves one
//! past another that runs code, a function without a name around the call
//! takes them in the written order.
//!
//! It runs after imports are merged, so it sees the functions of all files,
//! and before generic functions are specialized.

mod bind;
mod dynamic;
mod structs;
mod known;

pub(crate) use known::{default_holder, Signatures};

use crate::ast::*;
use crate::builtin_names::{children, parts, Part, IS_VARIANT};
use crate::builtins;
use crate::CompileError;
use known::{collect, Binding, Kind, Signature};
use std::collections::HashMap;

const NAMED: &str = "#arg";

/// The argument `name=value`. `place` is "line L, col C", for errors.
pub(crate) fn named(place: &str, name: String, value: Expr) -> Expr {
    let text = |s: &str| Expr::Str(std::sync::Arc::new(s.to_string().into()));
    Expr::Call {
        callee: Box::new(Expr::Ident(NAMED.to_string())),
        args: vec![text(place), text(&name), value],
    }
}

fn is_named(e: &Expr) -> bool {
    matches!(e, Expr::Call { callee, .. } if matches!(&**callee, Expr::Ident(n) if n == NAMED))
}

/// The value of a named argument, `None` for another expression.
pub(crate) fn named_value(e: &mut Expr) -> Option<&mut Expr> {
    if !is_named(e) {
        return None;
    }
    match e {
        Expr::Call { args, .. } => args.last_mut(),
        _ => None,
    }
}

pub(crate) fn has_names(args: &[Expr]) -> bool {
    args.iter().any(is_named)
}

/// The name of a named argument.
pub(crate) fn name_of(e: &Expr) -> Option<String> {
    match e {
        Expr::Call { args, .. } if is_named(e) => match &args[1] {
            Expr::Str(name) => Some(name.to_string()),
            _ => None,
        },
        _ => None,
    }
}

/// Resolve the arguments of every call. `known` holds the functions of earlier
/// submissions of the REPL and gets those of this one.
pub(crate) fn expand_program(prog: &mut Program, known: &mut Signatures, hosted: bool) -> Result<(), CompileError> {
    structs::take_statics(prog, known);
    known.add_program(prog, hosted).map_err(CompileError::Parse)?;
    let mut top = HashMap::new();
    for item in prog.iter_mut() {
        match item {
            Item::Const { name, .. } | Item::Static { name, .. } => {
                top.insert(name.clone(), Binding::default());
            }
            Item::Stmt(s) => collect(std::slice::from_mut(s), &mut top),
            _ => {}
        }
    }
    let mut pass = Pass {
        known,
        scopes: vec![top],
        this: None,
        line: 0,
        temps: 0,
        depth: 0,
        hosted,
        error: None,
        functions: Vec::new(),
        adapters: dynamic::Adapters::default(),
    };
    for item in prog.iter_mut() {
        pass.item(item);
    }
    let adapters = std::mem::take(&mut pass.adapters.methods);
    if let Some(error) = pass.error {
        return Err(CompileError::Parse(error));
    }
    let functions = std::mem::take(&mut pass.functions);
    for (owner, method) in adapters {
        let mut structs = prog.iter_mut().filter_map(|i| if let Item::Struct(s) = i { Some(s) } else { None });
        match structs.find(|s| s.name == owner && s.trait_name.is_none()) {
            Some(s) => s.methods.push(method),
            None => prog.push(dynamic::impl_block(owner, method)),
        }
    }
    prog.splice(0..0, functions.into_iter().map(Item::Fn));
    Ok(())
}

struct Pass<'a> {
    known: &'a Signatures,
    /// What the top level, the current function and those around it bind.
    scopes: Vec<HashMap<String, Binding>>,
    /// The struct whose method this is.
    this: Option<String>,
    line: u32,
    temps: usize,
    /// How many default values this one stands in.
    depth: usize,
    hosted: bool,
    /// The first error.
    error: Option<String>,
    /// Functions that compute a default value in the scope of its definition.
    functions: Vec<FnDef>,
    adapters: dynamic::Adapters,
}

impl Pass<'_> {
    fn item(&mut self, item: &mut Item) {
        match item {
            Item::Fn(f) => self.function(f),
            Item::Struct(s) => {
                // The values are in the calls from here on.
                for f in &mut s.fields {
                    f.default = None;
                }
                self.this = Some(s.name.clone());
                s.methods.iter_mut().for_each(|m| self.function(m));
                self.this = None;
            }
            Item::Trait(t) => {
                for m in &mut t.methods {
                    if let Some(body) = &mut m.default_body {
                        self.body(&m.params, body);
                    }
                }
            }
            Item::Const { value, line, .. } => {
                self.line = *line as u32;
                self.expr(value);
            }
            Item::Static { value, .. } => self.expr(value),
            Item::Stmt(s) => self.stmt(s),
            _ => {}
        }
    }

    fn function(&mut self, f: &mut FnDef) {
        self.line = f.line;
        for p in &mut f.params {
            if let Some(d) = &mut p.default {
                self.expr(d);
            }
        }
        self.body(&f.params, &mut f.body);
    }

    fn body(&mut self, params: &[Param], body: &mut [Stmt]) {
        let mut scope: HashMap<String, Binding> = params
            .iter()
            .map(|p| (p.name.clone(), Binding::of_type(&p.ty)))
            .collect();
        collect(body, &mut scope);
        self.scopes.push(scope);
        self.block(body);
        self.scopes.pop();
    }

    /// Where a block binds a name once, to a function, the name means that
    /// function in the rest of the block, whatever other branches bind it to.
    fn block(&mut self, block: &mut [Stmt]) {
        let mut here = HashMap::new();
        collect(block, &mut here);
        let mut outside = Vec::new();
        for s in block {
            if let Stmt::Let { name, .. } = s {
                let known = here.remove(name).filter(|b| b.function.is_some() || b.literal.is_some());
                if let (Some(binding), Some(scope)) = (known, self.scopes.last_mut()) {
                    outside.push((name.clone(), scope.insert(name.clone(), binding)));
                }
            }
            self.stmt(s);
        }
        let Some(scope) = self.scopes.last_mut() else { return };
        for (name, binding) in outside.into_iter().rev() {
            match binding {
                Some(binding) => scope.insert(name, binding),
                None => scope.remove(&name),
            };
        }
    }

    fn stmt(&mut self, s: &mut Stmt) {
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

    fn binding(&self, name: &str) -> Option<&Binding> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    /// The function that the variable `name` holds, if it never changes.
    fn local(&self, name: &str) -> Option<Signature> {
        let scope = self.scopes.iter().rev().find(|s| s.contains_key(name))?;
        let params = scope[name].function.as_ref()?;
        let mut sig = Signature::of_names(name, params);
        sig.kind = Kind::Local;
        for (slot, param) in sig.params.iter_mut().zip(params) {
            slot.rest = param.starts_with("#rest");
            let holder = default_holder(name, &slot.name);
            // Two functions of this name with other defaults.
            if scope.get(&holder).is_some_and(|b| b.literal.is_none() && b.function.is_none()) {
                return None;
            }
            slot.default = scope.get(&holder).map(|binding| {
                binding.literal.clone().unwrap_or_else(|| Expr::Call {
                    callee: Box::new(Expr::Ident(holder)),
                    args: Vec::new(),
                })
            });
        }
        Some(sig)
    }

    /// The function or struct that `name` means here.
    fn global(&self, name: &str) -> Option<&Signature> {
        match self.binding(name) {
            Some(_) => None,
            None => self.known.functions.get(name),
        }
    }

    /// Report `message` about the first of `args` that has a name.
    fn fail_at(&mut self, args: &[Expr], message: String) {
        let place = args.iter().find(|a| is_named(a)).map(bind::place_of).unwrap_or_default();
        self.fail(if place.is_empty() { message } else { format!("{place}: {message}") });
    }

    fn fail(&mut self, message: String) {
        if self.error.is_none() {
            let place = if message.starts_with("line ") {
                String::new()
            } else {
                format!("line {}: ", self.line)
            };
            self.error = Some(place + &message);
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Lambda { params, body } => {
                let mut scope: HashMap<String, Binding> =
                    params.iter().map(|p| (p.clone(), Binding::default())).collect();
                collect(body, &mut scope);
                self.scopes.push(scope);
                let line = self.line;
                self.block(body);
                self.line = line;
                self.scopes.pop();
            }
            // The second argument names a variant.
            Expr::Call { callee, args } if matches!(&**callee, Expr::Ident(n) if n == IS_VARIANT || n == "#enum_is") => {
                self.args(&mut args[..1]);
            }
            // The callee is not a value here.
            Expr::Call { callee, args } => {
                if self.callee_name(callee).is_none() {
                    self.expr(callee);
                }
                self.args(args);
                self.call(e);
            }
            Expr::NamedCall { callee, args } => {
                if self.callee_name(callee).is_none() {
                    self.expr(callee);
                }
                args.iter_mut().for_each(|(_, a)| self.expr(a));
                self.named_call(e);
            }
            // `Shape.Dot` names the enum, not a value.
            Expr::Field { obj, .. } if matches!(**obj, Expr::Ident(_)) || self.type_name(obj).is_some() => {
                self.member_value(e);
            }
            Expr::Index { .. } | Expr::TypeApp { .. } if self.type_name(e).is_some() => self.struct_value(e),
            Expr::Binary { op: BinOp::Eq | BinOp::Ne, lhs, rhs } => {
                if let Some(message) = self.not_comparable(lhs).or_else(|| self.not_comparable(rhs)) {
                    self.fail(message);
                }
                self.expr(lhs);
                self.expr(rhs);
            }
            Expr::Method { obj, args, .. } => {
                if !matches!(**obj, Expr::Ident(_)) && self.type_name(obj).is_none() {
                    self.expr(obj);
                }
                self.args(args);
                self.method(e);
            }
            Expr::Ident(name) => {
                match self.as_value(&name.clone()) {
                    Some(value) => *e = value,
                    None => self.struct_value(e),
                }
            }
            _ => children(e, &mut |c| self.expr(c)),
        }
    }

    fn args(&mut self, args: &mut [Expr]) {
        for a in args {
            match named_value(a) {
                Some(_) => {
                    let value = named_value(a).expect("a named argument");
                    self.expr(value);
                }
                None => self.expr(a),
            }
        }
    }

    /// `name` where it is not called. A function value has no names for its
    /// arguments and takes a fixed number of them.
    fn as_value(&mut self, name: &str) -> Option<Expr> {
        let local = self.local(name).filter(|sig| sig.has_defaults() || sig.rest().is_some());
        let sig = local.as_ref().or_else(|| self.global(name))?;
        if sig.rest().is_some() {
            let shown = sig.shown();
            self.fail(format!(
                "`{shown}` takes any number of arguments, so it cannot be used as a value; write `fn(x) = {shown}(x)`"
            ));
            return None;
        }
        let fills = sig.kind == Kind::Local;
        if !fills || sig.params.iter().all(|p| p.default.is_none()) {
            return None;
        }
        // Other passes do the same for a function at the top level.
        let params: Vec<String> = (0..sig.params.iter().filter(|p| p.default.is_none()).count())
            .map(|i| format!("#value{i}"))
            .collect();
        let mut call = Expr::Call {
            callee: Box::new(Expr::Ident(name.to_string())),
            args: params.iter().map(|p| Expr::Ident(p.clone())).collect(),
        };
        self.call(&mut call);
        Some(Expr::Lambda {
            params,
            body: vec![Stmt::Return(Some(call))],
        })
    }

    /// The name of the function in `f(…)`, `f[int](…)` and `f[int, str](…)`.
    fn callee_name<'e>(&self, callee: &'e Expr) -> Option<&'e str> {
        match callee {
            Expr::Ident(name) => Some(name),
            Expr::TypeApp { callee, .. } => self.callee_name(callee),
            Expr::Index { obj, .. } => match &**obj {
                Expr::Ident(name) => self.global(name).map(|_| name.as_str()),
                _ => None,
            },
            _ => None,
        }
    }

    fn call(&mut self, e: &mut Expr) {
        let Expr::Call { callee, args } = e else { return };
        let name = self.callee_name(callee).unwrap_or("");
        if name == NAMED {
            return;
        }
        self.enum_alone(name);
        let names = has_names(args);
        if name == "#opt_method" {
            if names {
                let message = "arguments behind `?.` cannot have names; pass them in order";
                self.fail_at(&args.clone(), message.into());
            }
            return;
        }
        if self.binding(name).is_some() {
            let sig = self.local(name);
            let fewer = |sig: &Signature| sig.rest().is_some() || args.len() < sig.params.len();
            if names || sig.as_ref().is_some_and(|sig| sig.has_defaults() && fewer(sig)) {
                match sig {
                    Some(sig) => self.place_args(e, &sig),
                    None => {
                        let message = format!(
                            "`{}` holds a function value here, so its arguments have no names; pass them in order",
                            known::shown(name)
                        );
                        self.fail_at(&args.clone(), message);
                    }
                }
            }
            return;
        }
        match self.known.functions.get(name) {
            Some(sig) if names || sig.needs_binding(args.len()) || self.hides_a_default(sig, args.len()) => self.place_args(e, &sig.clone()),
            Some(_) => {}
            None if names => {
                let message = match known::builtin(name) {
                    Some(sig) => return self.place_args(e, &sig),
                    None if name.is_empty() => {
                        "only a function that is called by its name can take arguments with names; pass them in order".into()
                    }
                    None if crate::builtin_names::is_builtin_fn(name) => {
                        format!("the arguments of `{name}` have no names; pass them in order")
                    }
                    None => format!("no function named `{}` is known here, so its arguments cannot have names", known::shown(name)),
                };
                self.fail_at(&args.clone(), message);
            }
            None => {}
        }
    }

    /// `P(x: 1)`, or a call that starts with such a name.
    fn named_call(&mut self, e: &mut Expr) {
        let Expr::NamedCall { callee, args } = e else { return };
        let Some(name) = self.callee_name(callee) else { return };
        let Some(sig) = self.global(name).filter(|s| s.kind == Kind::Struct).cloned() else {
            return;
        };
        let line = format!("line {}", self.line);
        let args = args.drain(..).map(|(name, value)| named(&line, name, value)).collect();
        let callee = std::mem::replace(&mut **callee, Expr::Nil);
        *e = Expr::Call {
            callee: Box::new(callee),
            args,
        };
        self.place_args(e, &sig);
    }

    /// `xs.sort(key=f)` is a function of the prelude.
    fn sort_call(&mut self, e: &mut Expr) {
        let Some(sort) = self.known.helper("__sort") else { return };
        let Expr::Method { obj, args, .. } = std::mem::replace(e, Expr::Nil) else { return };
        *e = Expr::Call {
            callee: Box::new(Expr::Ident(sort)),
            args: std::iter::once(*obj).chain(args).collect(),
        };
        self.call(e);
    }

    fn method(&mut self, e: &mut Expr) {
        let Expr::Method { obj, name, args } = e else { return };
        let names = has_names(args);
        if let Some(owner) = self.type_name(obj) {
            match self.known.variant(owner, name) {
                Some(sig) if names => self.place_args(e, &sig),
                Some(_) => {}
                None => self.static_call(e),
            }
            return;
        }
        if let Expr::Ident(owner) = &**obj {
            if self.binding(owner).is_none() {
                if owner == "thread" && name == "spawn" && args.len() == 1 && !names {
                    // A function without parameters needs no argument.
                    args.push(Expr::Nil);
                    return;
                }
                if owner == "path" && name == "join" && args.len() > 2 && !names {
                    // `path.join(a, b, c)` is `path.join(path.join(a, b), c)`.
                    let (obj, name) = (obj.clone(), name.clone());
                    let mut parts = std::mem::take(args).into_iter();
                    let first = parts.next().unwrap_or(Expr::Nil);
                    *e = parts.fold(first, |all, part| Expr::Method {
                        obj: obj.clone(),
                        name: name.clone(),
                        args: vec![all, part],
                    });
                    return;
                }
                if names && builtins::is_module(owner) {
                    match known::module_function(owner, name) {
                        Some(sig) => self.place_args(e, &sig),
                        None => {
                            let message = format!("the arguments of `{owner}.{name}` have no names; pass them in order");
                            self.fail_at(&args.clone(), message);
                        }
                    }
                    return;
                }
            }
        }
        let candidates = self.known.methods.get(name.as_str());
        if candidates.is_none() && !dynamic::is_builtin(name) {
            if let Some((owner, _)) = self.known.statics.keys().filter(|(_, f)| f == name).min() {
                let what = known::shown(owner);
                let message = format!("`{name}` has no `self`, so it is a function of `{what}` itself; write `{what}.{name}(…)`");
                self.fail(message);
                return;
            }
        }
        if !names && !candidates.is_some_and(|c| c.iter().any(|(_, s)| s.rest().is_some())) {
            return;
        }
        let receiver = match &**obj {
            Expr::SelfExpr => self.this.clone(),
            Expr::Ident(name) => self.binding(name).and_then(|b| b.of_struct.clone()),
            Expr::Call { callee, .. } | Expr::NamedCall { callee, .. } => match &**callee {
                Expr::Ident(name) if self.global(name).is_some_and(|s| s.kind == Kind::Struct) => Some(name.clone()),
                _ => None,
            },
            _ => None,
        };
        let found = match candidates {
            Some(all) => {
                let of_receiver = receiver.and_then(|r| self.known.method_of(&r, name));
                match of_receiver {
                    Some(sig) => Some(sig),
                    None if all.iter().all(|(_, s)| s.same_as(&all[0].1)) && !dynamic::is_builtin(name) => {
                        Some(all[0].1.clone())
                    }
                    None => {
                        let candidates = all.clone();
                        let problem = if self.hosted { self.dynamic(e, &candidates) } else { Err(String::new()) };
                        let Err(problem) = problem else { return };
                        let Expr::Method { name, args, .. } = e else { return };
                        if problem.starts_with("line ") {
                            self.fail(problem);
                            return;
                        }
                        let message = format!(
                            "several structs have a method `{name}` with other parameters; {}",
                            if names {
                                "pass the arguments in order"
                            } else {
                                "give the variable before the `.` its type, as in `let p: Point = …`"
                            }
                        );
                        self.fail_at(&args.clone(), message);
                        return;
                    }
                }
            }
            None => known::builtin_method(name),
        };
        match found {
            Some(sig) if sig.kind == Kind::Sort => self.sort_call(e),
            Some(sig) => self.place_args(e, &sig),
            None => {
                let message = format!("the arguments of `.{name}` have no names; pass them in order");
                self.fail_at(&args.clone(), message);
            }
        }
    }
}
