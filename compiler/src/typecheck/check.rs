//! Checks values against type annotations.
//!
//! An annotation is a promise (decision 0007). Each value that reaches one is
//! compared here with what is known about it. A value that cannot fit is a
//! compile error. If that is not known before the program runs, `contracts`
//! adds a check for it.
use super::contracts::{self, Site};
use crate::arity;
use crate::ast::*;
use crate::builtin_names::{children, parts, Part};
use crate::parser::Session;
use std::collections::{HashMap, HashSet};

/// Check `prog` and add the checks that have to wait until it runs. `hosted`
/// programs have a runtime that can do those. `generic` has the methods of
/// generic types, which may have no instance.
pub fn check_program(prog: &mut Program, hosted: bool, generic: &HashSet<String>) -> Result<(), String> {
    check(prog, hosted, generic, None).map(|_| ())
}

/// Check an input of an interactive session. A later one may call any function,
/// and give a type a method. The result is the types of the variables.
pub(crate) fn check_submission(prog: &mut Program, generic: &HashSet<String>, session: &Session) -> Result<HashMap<String, Type>, String> {
    check(prog, true, generic, Some(session))
}

fn check(prog: &mut Program, hosted: bool, generic: &HashSet<String>, session: Option<&Session>) -> Result<HashMap<String, Type>, String> {
    if hosted {
        crate::assertions::expand_messages(prog);
    }
    let mut rebound = Rebound::default();
    for item in prog.iter_mut() {
        if let Item::Stmt(s) = item {
            rebound.block(std::slice::from_mut(s));
        }
    }
    let mut functions = Vec::new();
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => functions.push(Facts::of(f)),
            Item::Struct(s) => functions.extend(s.methods.iter_mut().map(Facts::of)),
            _ => {}
        }
    }
    let mut checker = Checker::new(prog, rebound.names);
    checker.is_hosted = hosted;
    checker.generic_methods.clone_from(generic);
    if let Some(session) = session {
        checker.is_interactive = true;
        checker.fixed.extend(session.constants.iter().cloned());
        for name in &session.variables {
            checker.globals.types.entry(name.clone()).or_insert(Type::Unknown);
        }
        checker.earlier = session.types.clone();
        checker.earlier_declared = session.declared.clone();
    }
    checker.program(prog, functions);
    if let Some(e) = checker.error {
        return Err(e);
    }
    let types = std::mem::take(&mut checker.earlier);
    if hosted {
        let mut found = checker.found;
        found.all_functions = session.is_some();
        contracts::insert(prog, &found);
    }
    Ok(types)
}

/// Variables that a lambda assigns. Their type can change at any call.
#[derive(Default)]
struct Rebound {
    names: HashSet<String>,
    /// How many lambdas the current code is in.
    depth: usize,
}

impl Rebound {
    fn of(block: &mut [Stmt]) -> HashSet<String> {
        let mut r = Rebound::default();
        r.block(block);
        r.names
    }

    fn block(&mut self, block: &mut [Stmt]) {
        for s in block {
            if let Stmt::Assign { target: Expr::Ident(n), .. } = s {
                if self.depth > 0 {
                    self.names.insert(n.clone());
                }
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
        if let Expr::Lambda { body, .. } = e {
            self.depth += 1;
            self.block(body);
            self.depth -= 1;
        } else {
            children(e, &mut |c| self.expr(c));
        }
    }
}

/// What the checker needs to know about a function before it reads the body.
struct Facts {
    rebound: HashSet<String>,
    /// It has a `yield`, so a `return` does not end it with a value.
    is_generator: bool,
}

impl Facts {
    fn of(f: &mut FnDef) -> Self {
        Facts { rebound: Rebound::of(&mut f.body), is_generator: has_yield(&mut f.body) }
    }
}

fn has_yield(block: &mut [Stmt]) -> bool {
    block.iter_mut().any(|s| {
        matches!(s, Stmt::Yield(_))
            || parts(s).into_iter().any(|p| match p {
                Part::Block(b) => has_yield(b),
                Part::Expr(_) => false,
            })
    })
}

/// How a value relates to a type.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Fit {
    Yes,
    /// Only the running program can tell.
    Unknown,
    No,
}

impl Fit {
    fn and(self, other: Fit) -> Fit {
        match (self, other) {
            (Fit::No, _) | (_, Fit::No) => Fit::No,
            (Fit::Yes, Fit::Yes) => Fit::Yes,
            _ => Fit::Unknown,
        }
    }
}

struct Signature {
    params: Vec<Type>,
    /// How many of them have no default.
    least: usize,
    ret: Type,
}

/// What is known about the variables at one place.
#[derive(Clone, PartialEq, Default)]
struct Env {
    types: HashMap<String, Type>,
    /// Those with a declared type, which holds for every assignment.
    declared: HashSet<String>,
    /// Those that this function binds itself.
    own: HashSet<String>,
    /// The code from here on does not run.
    dead: bool,
}

impl Env {
    fn bind(&mut self, name: &str, ty: Type, declared: bool) {
        self.types.insert(name.to_string(), ty);
        self.own.insert(name.to_string());
        if declared {
            self.declared.insert(name.to_string());
        } else {
            self.declared.remove(name);
        }
    }

    /// What holds where two paths meet.
    fn join(self, other: Env) -> Env {
        if self.dead {
            return other;
        }
        if other.dead {
            return self;
        }
        let mut out = Env { dead: false, ..Env::default() };
        for name in self.types.keys().chain(other.types.keys()) {
            if out.types.contains_key(name) {
                continue;
            }
            let ty = match (self.types.get(name), other.types.get(name)) {
                (Some(a), Some(b)) if a == b => a.clone(),
                _ => Type::Unknown,
            };
            if !matches!(ty, Type::Unknown) && self.declared.contains(name) && other.declared.contains(name) {
                out.declared.insert(name.clone());
            }
            out.types.insert(name.clone(), ty);
        }
        out.own = &self.own | &other.own;
        out
    }

    /// What still holds at some other time: declared types only.
    fn later(&self) -> Env {
        let mut out = self.clone();
        let declared = &self.declared;
        out.types.iter_mut().filter(|(n, _)| !declared.contains(*n)).for_each(|(_, ty)| *ty = Type::Unknown);
        out.dead = false;
        out
    }
}

struct Checker<'a> {
    fns: HashMap<String, Signature>,
    structs: HashMap<String, &'a StructDef>,
    /// Each `impl` block is an item of its own. By the name of the struct.
    methods: HashMap<String, Vec<&'a FnDef>>,
    enums: HashMap<String, &'a EnumDef>,
    /// Constants and statics that cannot be assigned.
    fixed: HashSet<String>,
    /// Functions of C libraries. The calls check their arguments.
    foreign: HashSet<String>,
    globals: Env,
    rebound: HashSet<String>,
    /// The declared result of the current function, and its name.
    ret: Type,
    place: String,
    found: contracts::Found,
    /// The current function takes no added checks.
    is_low_level: bool,
    /// The program can use every builtin function.
    is_hosted: bool,
    is_interactive: bool,
    generic_methods: HashSet<String>,
    /// The types of variables of earlier inputs, and which are declared.
    earlier: HashMap<String, Type>,
    earlier_declared: HashSet<String>,
    /// Above 0 while a loop's body is followed to see what it changes.
    probing: usize,
    line: u32,
    error: Option<String>,
}

fn least(params: &[Param]) -> usize {
    params.iter().filter(|p| p.default.is_none()).count()
}

pub(crate) fn is_low_level(f: &FnDef) -> bool {
    f.abi.is_some() || ["nogc", "gpu", "gpu_device"].iter().any(|a| f.has_attr(a))
}

impl<'a> Checker<'a> {
    /// The checker keeps references into `prog` only while it runs.
    fn new(prog: &'a Program, rebound: HashSet<String>) -> Self {
        let mut c = Checker {
            fns: HashMap::new(),
            structs: HashMap::new(),
            methods: HashMap::new(),
            enums: HashMap::new(),
            fixed: HashSet::new(),
            foreign: HashSet::new(),
            globals: Env::default(),
            rebound,
            ret: Type::Unknown,
            place: String::new(),
            found: contracts::Found::default(),
            is_low_level: false,
            is_hosted: true,
            is_interactive: false,
            generic_methods: HashSet::new(),
            earlier: HashMap::new(),
            earlier_declared: HashSet::new(),
            probing: 0,
            line: 0,
            error: None,
        };
        for item in prog {
            match item {
                Item::Fn(f) => {
                    // A call of an async function gives a task.
                    let ret = if f.is_async { Type::Unknown } else { f.ret.clone() };
                    let params = f.params.iter().map(|p| p.ty.clone()).collect();
                    c.fns.insert(f.name.clone(), Signature { params, least: least(&f.params), ret });
                }
                Item::ExternBlock(b) => {
                    for f in &b.fns {
                        let params = f.params.iter().map(|p| p.ty.clone()).collect();
                        c.fns.insert(f.local.clone(), Signature { params, least: least(&f.params), ret: f.ret.clone() });
                        c.foreign.insert(f.local.clone());
                    }
                }
                Item::Struct(s) => {
                    c.methods.entry(s.name.clone()).or_default().extend(&s.methods);
                    if !s.fields.is_empty() {
                        c.structs.insert(s.name.clone(), s);
                    }
                }
                Item::Enum(e) => {
                    c.enums.insert(e.name.clone(), e);
                }
                Item::Const { name, ty, .. } => {
                    c.fixed.insert(name.clone());
                    c.global(name, ty);
                }
                Item::Static { name, ty, mutable, .. } => {
                    if !mutable {
                        c.fixed.insert(name.clone());
                    }
                    c.global(name, ty);
                }
                _ => {}
            }
        }
        c
    }

    fn global(&mut self, name: &str, ty: &Type) {
        self.globals.types.insert(name.to_string(), ty.clone());
        if !matches!(ty, Type::Unknown) {
            self.globals.declared.insert(name.to_string());
        }
    }

    fn program(&mut self, prog: &'a Program, functions: Vec<Facts>) {
        let mut functions = functions.into_iter();
        let mut top = self.globals.clone();
        top.types.extend(std::mem::take(&mut self.earlier));
        top.declared.extend(std::mem::take(&mut self.earlier_declared));
        let top_rebound = std::mem::take(&mut self.rebound);
        for item in prog {
            match item {
                Item::Fn(f) => {
                    let facts = functions.next().expect("one for each function");
                    self.function(f, None, facts);
                }
                Item::Struct(s) => {
                    for m in &s.methods {
                        let facts = functions.next().expect("one for each function");
                        self.function(m, Some(&s.name), facts);
                    }
                }
                _ => {}
            }
        }
        self.rebound = top_rebound;
        self.place.clear();
        self.ret = Type::Unknown;
        self.is_low_level = false;
        self.line = 0;
        for item in prog {
            match item {
                Item::Const { name, ty, value, .. } | Item::Static { name, ty, value, .. } => {
                    self.fits(ty, value, &mut top, &|| format!("'{name}'"));
                }
                Item::Stmt(s) => {
                    self.stmt(s, &mut top);
                }
                _ => {}
            }
        }
        if self.is_interactive {
            self.earlier = top.types;
        }
    }

    fn function(&mut self, f: &FnDef, owner: Option<&str>, facts: Facts) {
        let own = |ty: &Type| match (owner, ty) {
            (Some(s), Type::Named(n)) if n == "Self" => Type::Named(s.to_string()),
            _ => ty.clone(),
        };
        let mut env = self.globals.clone();
        for p in &f.params {
            let ty = own(&p.ty);
            let declared = !matches!(ty, Type::Unknown);
            env.bind(&p.name, ty, declared);
        }
        self.line = f.line;
        self.rebound = facts.rebound;
        self.place = owner.map_or_else(|| f.name.clone(), |s| format!("{s}.{}", f.name));
        self.is_low_level = is_low_level(f);
        self.ret = if facts.is_generator { Type::Unknown } else { own(&f.ret) };
        self.block(&f.body, &mut env);
        // `main` ends the program, whatever its type says.
        let is_checked = !self.is_low_level && !(owner.is_none() && f.name == "main");
        if is_checked && !env.dead && self.fit_types(&self.ret, &Type::Nil) == Fit::No {
            self.found.open_ends.insert((owner.map(str::to_string), f.name.clone()), self.ret.clone());
        }
        // Lumen calls these for operators and `print`.
        if f.name.starts_with("__") {
            if let Some(s) = owner {
                (0..f.params.len()).for_each(|i| self.found.unproven(Some(s), &f.name, i));
            }
        }
    }

    // ----- errors and checks -----

    /// `what` in the current function.
    fn inside(&self, what: String) -> String {
        match self.place.as_str() {
            "" => what,
            place => format!("{what} in {place}"),
        }
    }

    fn fail(&mut self, message: String) {
        if self.probing > 0 || self.error.is_some() {
            return;
        }
        // Show imported functions by the name the user wrote.
        let message = crate::imports::demangle_message(&message);
        self.error = Some(crate::srcmap::with_line(message, self.line as usize));
    }

    /// Visit `e`, whose value goes to a place of type `want`. `place` names it
    /// in the error.
    fn fits(&mut self, want: &Type, e: &Expr, env: &mut Env, place: &dyn Fn() -> String) {
        let mut wrong = None;
        match self.fit(want, e, env, &mut wrong) {
            Fit::Yes => {}
            Fit::Unknown => self.check_later(want, e, place),
            Fit::No => {
                let found = wrong.unwrap_or_else(|| "nothing".into());
                let help = fix_help(want, &found);
                self.fail(format!("type error in {}: expected '{}', found {found}{help}", place(), fmt_ty(want)));
            }
        }
    }

    fn check_later(&mut self, want: &Type, e: &Expr, place: &dyn Fn() -> String) {
        if self.probing > 0 || self.is_low_level {
            return;
        }
        let place = crate::imports::demangle_message(&place());
        self.found.sites.insert(contracts::address(e), Site::Value { want: want.clone(), place });
    }

    /// Visit `e` and compare its value with `want`. If it does not fit, `wrong`
    /// gets what was found and where.
    fn fit(&mut self, want: &Type, e: &Expr, env: &mut Env, wrong: &mut Option<String>) -> Fit {
        let mut items = |c: &mut Self, types: &mut dyn Iterator<Item = &Type>, xs: &mut dyn Iterator<Item = &Expr>| {
            let mut all = Fit::Yes;
            for (i, (ty, x)) in types.zip(xs).enumerate() {
                let mut inner = None;
                let fit = c.fit(ty, x, env, &mut inner);
                if let (Fit::No, Some(found), None) = (fit, inner, &wrong) {
                    *wrong = Some(match found.split_once(" at ") {
                        Some((what, path)) => format!("{what} at [{i}]{path}"),
                        None => format!("{found} at [{i}]"),
                    });
                }
                all = all.and(fit);
            }
            all
        };
        match (want, e) {
            (Type::Optional(_), Expr::Nil) => Fit::Yes,
            (Type::Optional(inner), Expr::List(_) | Expr::Map(_)) => self.fit(inner, e, env, wrong),
            (Type::Tuple(types), Expr::List(xs)) if types.len() != xs.len() => {
                xs.iter().for_each(|x| drop(self.infer(x, env)));
                *wrong = Some(format!("{} values", xs.len()));
                Fit::No
            }
            (Type::Tuple(types), Expr::List(xs)) => items(self, &mut types.iter(), &mut xs.iter()),
            (Type::Slice(item) | Type::Array(item, _), Expr::List(xs)) => {
                items(self, &mut std::iter::repeat(&**item), &mut xs.iter())
            }
            (Type::Generic(name, types), Expr::List(xs)) if name == "list" && types.len() == 1 => {
                items(self, &mut std::iter::repeat(&types[0]), &mut xs.iter())
            }
            (Type::Generic(name, types), Expr::Map(pairs)) if name == "map" && types.len() == 2 => {
                let mut all = Fit::Yes;
                for (k, v) in pairs {
                    for (ty, x) in types.iter().zip([k, v]) {
                        let mut inner = None;
                        let fit = self.fit(ty, x, env, &mut inner);
                        if let (Fit::No, Some(found), None) = (fit, inner, &wrong) {
                            *wrong = Some(if std::ptr::eq(x, k) {
                                format!("{found} as a key")
                            } else {
                                let key = match k {
                                    Expr::Str(s) => format!("[{:?}]", s.to_string()),
                                    Expr::Int(n) => format!("[{n}]"),
                                    _ => "a key".into(),
                                };
                                match found.split_once(" at ") {
                                    Some((what, path)) => format!("{what} at {key}{path}"),
                                    None => format!("{found} at {key}"),
                                }
                            });
                        }
                        all = all.and(fit);
                    }
                }
                all
            }
            (_, Expr::IfElse { cond, then, els }) => {
                self.infer(cond, env);
                let (mut a, mut b) = (None, None);
                let fits = (self.fit(want, then, env, &mut a), self.fit(want, els, env, &mut b));
                *wrong = a.or(b);
                match fits {
                    // Only one of them runs.
                    (Fit::No, Fit::No) => Fit::No,
                    (Fit::Yes, Fit::Yes) => Fit::Yes,
                    _ => Fit::Unknown,
                }
            }
            _ => {
                let have = self.infer(e, env);
                let fit = self.fit_types(want, &have);
                if fit == Fit::No {
                    *wrong = Some(format!("'{}'", fmt_ty(&have)));
                }
                fit
            }
        }
    }

    fn fit_types(&self, want: &Type, have: &Type) -> Fit {
        let maybe = |fits: bool| match fits {
            true if self.descriptor(want).is_some() => Fit::Unknown,
            true => Fit::Yes,
            false => Fit::No,
        };
        match (want, have) {
            (Type::Unknown | Type::Dynamic, _) => Fit::Yes,
            (_, Type::Unknown | Type::Dynamic) => maybe(true),
            (_, Type::Generic(h, _)) if h == "#range" => maybe(true),
            (Type::Optional(_), Type::Nil) => Fit::Yes,
            (Type::Optional(w), Type::Optional(h)) => self.fit_types(w, h),
            (Type::Optional(w), h) => self.fit_types(w, h),
            // The program may have tested it for nil.
            (w, Type::Optional(h)) => maybe(self.fit_types(w, h) != Fit::No),
            (Type::Generic(a, ws), Type::Generic(b, hs)) if a == b && ws.len() == hs.len() => {
                ws.iter().zip(hs).fold(Fit::Yes, |all, (w, h)| all.and(self.fit_types(w, h)))
            }
            (Type::Generic(w, _), Type::Named(h)) if is_any_instance(want) => maybe(crate::imports::generic_name(h) == w),
            (Type::Generic(w, _), Type::Named(h)) if matches!(w.as_str(), "list" | "map") => maybe(w == h),
            (Type::Generic(w, _), Type::Tuple(_) | Type::Slice(_) | Type::Array(..)) if w == "list" => maybe(true),
            (Type::Named(w), Type::Generic(h, _)) if w == h => Fit::Yes,
            _ if types_compatible(want, have) => Fit::Yes,
            _ => Fit::No,
        }
    }

    fn descriptor(&self, ty: &Type) -> Option<String> {
        contracts::descriptor(ty, &|name| {
            let instance = |n: &&String| crate::imports::generic_name(n) == name;
            let name = match self.enums.contains_key(name) || self.structs.contains_key(name) {
                true => name,
                false => self.enums.keys().chain(self.structs.keys()).find(instance)?,
            };
            if let Some(e) = self.enums.get(name) {
                return Some(e.variants.iter().any(|v| !v.fields.is_empty()));
            }
            self.structs.get(name).filter(|s| !contracts::is_c_memory(s)).map(|_| true)
        })
    }

    // ----- statements -----

    fn block(&mut self, block: &[Stmt], env: &mut Env) {
        block.iter().for_each(|s| self.stmt(s, env));
    }

    /// Follow a block that may not run, and return what holds at its end.
    fn branch(&mut self, block: &[Stmt], env: &Env) -> Env {
        let mut env = env.clone();
        self.block(block, &mut env);
        env
    }

    /// Follow the body of a loop, after `enter` for its variable.
    fn repeat(&mut self, body: &[Stmt], env: &mut Env, enter: &dyn Fn(&mut Env)) {
        let mut start = env.clone();
        // What a round changes holds for the next one. A type can only become
        // unknown, so this ends soon.
        let end = loop {
            self.probing += 1;
            let mut round = start.clone();
            enter(&mut round);
            self.block(body, &mut round);
            self.probing -= 1;
            round.dead = false;
            let joined = start.clone().join(round.clone());
            if joined == start {
                break joined;
            }
            start = joined;
        };
        if self.probing == 0 {
            enter(&mut start);
            self.block(body, &mut start);
        }
        *env = end;
    }

    fn stmt(&mut self, s: &Stmt, env: &mut Env) {
        match s {
            Stmt::SrcLine(n) => self.line = *n,
            Stmt::Let { name, ty: Type::Unknown, value, .. } => {
                let ty = self.infer(value, env);
                let ty = if self.rebound.contains(name) { Type::Unknown } else { ty };
                env.bind(name, ty, false);
            }
            Stmt::Let { name, ty, value, .. } => {
                let place = match name.as_str() {
                    crate::parser::lambda_types::RESULT => "what a function without a name returns".into(),
                    _ => self.inside(format!("'{name}'")),
                };
                self.fits(ty, value, env, &|| place.clone());
                env.bind(name, ty.clone(), true);
            }
            Stmt::Assign { target: Expr::Ident(name), value } => {
                if self.fixed.contains(name) && !env.own.contains(name) {
                    self.fail(format!("cannot assign to const '{name}'"));
                }
                match env.types.get(name) {
                    Some(want) if env.declared.contains(name) => {
                        let (want, place) = (want.clone(), self.inside(format!("assignment to '{name}'")));
                        self.fits(&want, value, env, &|| place.clone());
                    }
                    _ => {
                        let ty = self.infer(value, env);
                        let ty = if self.rebound.contains(name) { Type::Unknown } else { ty };
                        env.types.insert(name.clone(), ty);
                    }
                }
            }
            Stmt::Assign { target: Expr::Field { obj, name }, value } => self.store(obj, name, value, env),
            Stmt::Assign { target, value } | Stmt::DerefAssign { ptr: target, value } => {
                self.infer(target, env);
                self.infer(value, env);
            }
            Stmt::ExprStmt(e) | Stmt::Yield(Some(e)) => {
                self.infer(e, env);
            }
            Stmt::Raise(e) => {
                self.infer(e, env);
                env.dead = true;
            }
            Stmt::Return(Some(e)) => {
                let (want, place) = (self.ret.clone(), self.place.clone());
                self.fits(&want, e, env, &|| format!("return from '{place}'"));
                env.dead = true;
            }
            Stmt::Return(None) => {
                // A bare `return` ends a `-> void` function (common in
                // freestanding interrupt handlers and early exits).
                let is_void = matches!(&self.ret, Type::Named(n) if n == "void");
                if !is_void && !matches!(self.ret, Type::Unknown | Type::Dynamic | Type::Nil | Type::Optional(_)) {
                    let want = fmt_ty(&self.ret);
                    self.fail(format!("type error in return from '{}': expected '{want}', found 'nil'", self.place));
                }
                env.dead = true;
            }
            Stmt::If { cond, then, elifs, els } => {
                self.infer(cond, env);
                let mut end = self.branch(then, env);
                for (c, b) in elifs {
                    self.infer(c, env);
                    end = end.join(self.branch(b, env));
                }
                let otherwise = match els {
                    Some(b) => self.branch(b, env),
                    None => env.clone(),
                };
                *env = end.join(otherwise);
            }
            Stmt::While { cond, body } => {
                self.infer(cond, env);
                self.repeat(body, env, &|_| {});
                let is_endless = matches!(cond, Expr::Bool(true)) && !has_break(body);
                env.dead |= is_endless;
            }
            Stmt::For { var, iter, body } => {
                let iter = self.infer(iter, env);
                // `for i in lo..hi` over integers gives integers.
                let ty = match iter {
                    Type::Generic(name, items) if name == "#range" => items[0].clone(),
                    _ => Type::Unknown,
                };
                self.repeat(body, env, &|env| env.bind(var, ty.clone(), false));
            }
            Stmt::Try { body, catch_var, catch_body } => {
                let start = env.clone();
                let done = self.branch(body, env);
                // The error may leave the body between any two assignments.
                let mut caught = start.clone().join(Env { dead: false, ..done.clone() });
                for name in assigned(body) {
                    if !caught.declared.contains(&name) {
                        caught.types.insert(name, Type::Unknown);
                    }
                }
                caught.bind(catch_var, Type::Unknown, false);
                self.block(catch_body, &mut caught);
                *env = done.join(caught);
            }
            Stmt::Unsafe(b) => self.block(b, env),
            Stmt::Defer(b) | Stmt::ErrDefer(b) => {
                self.branch(b, &env.later());
            }
            Stmt::Break | Stmt::Continue | Stmt::Yield(None) => {}
        }
    }

    /// `obj.name = value`.
    fn store(&mut self, obj: &Expr, name: &str, value: &Expr, env: &mut Env) {
        let owner = self.infer(obj, env);
        if let Type::Named(s) = &owner {
            let field = self.structs.get(s).and_then(|d| d.fields.iter().find(|f| f.name == name));
            if let Some(field) = field {
                let (ty, place) = (field.ty.clone(), self.inside(format!("assignment to '{s}.{name}'")));
                self.fits(&ty, value, env, &|| place.clone());
                return;
            }
        }
        let have = self.infer(value, env);
        if !matches!(owner, Type::Unknown | Type::Dynamic | Type::Optional(_)) || self.is_low_level || self.probing > 0 {
            return;
        }
        // Any struct with such a field may be meant.
        let mut owners: Vec<(String, Type)> = Vec::new();
        for (s, d) in self.structs.iter().filter(|(_, d)| !contracts::is_c_memory(d)) {
            if let Some(f) = d.fields.iter().find(|f| f.name == name) {
                if self.fit_types(&f.ty, &have) != Fit::Yes && self.descriptor(&f.ty).is_some() {
                    owners.push((s.clone(), f.ty.clone()));
                }
            }
        }
        if !owners.is_empty() {
            owners.sort_by(|a, b| a.0.cmp(&b.0));
            let place = crate::imports::demangle_message(&self.inside(format!("assignment to '{name}'")));
            self.found.sites.insert(contracts::address(value), Site::Field { owners, place });
        }
    }

    // ----- expressions -----

    /// Visit the arguments of a call of `name`, whose parameters have the types
    /// `params`.
    fn arguments(&mut self, params: &[Type], args: &[Expr], env: &mut Env, place: &dyn Fn() -> String) {
        for (i, a) in args.iter().enumerate() {
            match params.get(i) {
                Some(want) => self.fits(want, a, env, place),
                None => drop(self.infer(a, env)),
            }
        }
    }

    /// A C function takes some values that the annotation does not name, such
    /// as nil or a buffer for a word.
    fn foreign_arguments(&mut self, name: &str, params: &[Type], args: &[Expr], env: &mut Env) {
        for (i, a) in args.iter().enumerate() {
            let ty = self.infer(a, env);
            if let Some(want) = params.get(i).filter(|p| !crate::ffi_descriptor::accepts_type(p, &ty)) {
                self.fits(want, a, env, &|| format!("call to '{name}'"));
            }
        }
    }

    /// Visit `e` and return the type of its value, as far as it is known. Of
    /// an instance of `Box` with unknown types, nothing is.
    fn infer(&mut self, e: &Expr, env: &mut Env) -> Type {
        match self.infer_exact(e, env) {
            ty if is_any_instance(&ty) => Type::Unknown,
            Type::Optional(inner) if is_any_instance(&inner) => Type::Unknown,
            ty => ty,
        }
    }

    fn infer_exact(&mut self, e: &Expr, env: &mut Env) -> Type {
        let named = |n: &str| Type::Named(n.to_string());
        match e {
            Expr::Int(_) | Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => named("i64"),
            Expr::Float(_) => named("f64"),
            Expr::Str(_) => named("str"),
            Expr::FStr(_) => {
                self.visit(e, env);
                named("str")
            }
            Expr::Bool(_) => named("bool"),
            Expr::Nil => Type::Nil,
            Expr::ByteStr(_) | Expr::Utf16Str(_) => Type::Ptr(Box::new(named("u8"))),
            Expr::Ident(name) => match env.types.get(name) {
                Some(ty) => ty.clone(),
                None => {
                    if let Some(f) = self.fns.get(name) {
                        // Its callers are not known from here on.
                        (0..f.params.len()).for_each(|i| self.found.unproven(None, name, i));
                    }
                    Type::Unknown
                }
            },
            Expr::SelfExpr => env.types.get("self").cloned().unwrap_or(Type::Unknown),
            Expr::Cast { expr, ty } => {
                self.infer(expr, env);
                ty.clone()
            }
            Expr::Unary { op, expr } => {
                let ty = self.infer(expr, env);
                match op {
                    UnOp::Not => named("bool"),
                    UnOp::Neg | UnOp::BitNot if is_number(&ty) => ty,
                    UnOp::Neg | UnOp::BitNot => Type::Unknown,
                }
            }
            Expr::Deref(ptr) => match self.infer(ptr, env) {
                Type::Ptr(inner) => *inner,
                _ => Type::Unknown,
            },
            Expr::AddrOf(inner) => Type::Ptr(Box::new(self.infer(inner, env))),
            Expr::Binary { op, lhs, rhs } => {
                let (l, r) = (self.infer(lhs, env), self.infer(rhs, env));
                match (op, &l) {
                    (BinOp::Coalesce, Type::Optional(inner)) if self.fit_types(inner, &r) == Fit::Yes => (**inner).clone(),
                    _ => binary_type(*op, &l, &r, rhs),
                }
            }
            Expr::Field { obj, name } => {
                if let Expr::Ident(en) = &**obj {
                    if self.enums.contains_key(en) {
                        return named(en);
                    }
                    let is_module = !env.types.contains_key(en) && crate::builtins::is_module(en) && en != "async";
                    if is_module && self.is_hosted && !self.is_low_level && crate::builtins::lookup(en, name).is_none() {
                        self.fail(crate::builtins::unknown_module_fn(en, name));
                    }
                }
                let Type::Named(owner) = self.infer(obj, env) else {
                    return Type::Unknown;
                };
                let Some(def) = self.structs.get(&owner) else {
                    return Type::Unknown;
                };
                def.fields.iter().find(|f| &f.name == name).map_or(Type::Unknown, |f| f.ty.clone())
            }
            Expr::Method { obj, name, args } => self.method(obj, name, args, env),
            Expr::Call { callee, args } => self.call(callee, args, env),
            Expr::NamedCall { callee, args } => {
                if let Expr::Ident(name) = &**callee {
                    if let Some(def) = self.structs.get(name).copied() {
                        for (field, a) in args {
                            match def.fields.iter().find(|f| &f.name == field) {
                                Some(f) => self.fits(&f.ty, a, env, &|| format!("{name}.{field}")),
                                None => drop(self.infer(a, env)),
                            }
                        }
                        return named(name);
                    }
                }
                self.visit(e, env);
                Type::Unknown
            }
            Expr::List(_) => {
                self.visit(e, env);
                named("list")
            }
            Expr::Map(_) => {
                self.visit(e, env);
                named("map")
            }
            Expr::ListComp { elem, var, iter, cond } => {
                self.infer(iter, env);
                let mut inner = env.clone();
                inner.bind(var, Type::Unknown, false);
                if let Some(c) = cond {
                    self.infer(c, &mut inner);
                }
                self.infer(elem, &mut inner);
                named("list")
            }
            Expr::IfElse { cond, then, els } => {
                self.infer(cond, env);
                let (a, b) = (self.infer(then, env), self.infer(els, env));
                if a == b {
                    a
                } else {
                    Type::Unknown
                }
            }
            Expr::Slice { obj, lo, hi } => {
                let ty = self.infer(obj, env);
                for bound in [lo, hi].into_iter().flatten() {
                    self.infer(bound, env);
                }
                match ty {
                    Type::Named(n) if n == "str" || n == "list" => Type::Named(n),
                    Type::Slice(item) | Type::Array(item, _) => Type::Slice(item),
                    _ => Type::Unknown,
                }
            }
            Expr::Range { lo, hi } => {
                let (lo, hi) = (self.infer(lo, env), self.infer(hi, env));
                match lo == hi && lo == named("i64") {
                    true => Type::Generic("#range".into(), vec![lo]),
                    false => Type::Unknown,
                }
            }
            Expr::Lambda { params, body } => {
                let mut inner = env.later();
                params.iter().for_each(|p| inner.bind(p, Type::Unknown, false));
                let ret = std::mem::replace(&mut self.ret, Type::Unknown);
                let line = self.line;
                self.block(body, &mut inner);
                self.line = line;
                self.ret = ret;
                Type::Unknown
            }
            Expr::TypeApp { callee, .. } => self.infer(callee, env),
            Expr::Zeroed => Type::Unknown,
            Expr::Index { obj, index } => {
                self.infer(index, env);
                match self.infer(obj, env) {
                    // A struct in C memory: a place, like the pointer itself.
                    Type::Ptr(to) if matches!(&*to, Type::Named(s) if self.structs.contains_key(s)) => Type::Ptr(to),
                    _ => Type::Unknown,
                }
            }
            Expr::Await(_) | Expr::InlineAsm { .. } | Expr::Closure { .. } => {
                self.visit(e, env);
                Type::Unknown
            }
        }
    }

    fn visit(&mut self, e: &Expr, env: &mut Env) {
        e.for_each_child(&mut |c| drop(self.infer(c, env)));
    }

    fn method(&mut self, obj: &Expr, name: &str, args: &[Expr], env: &mut Env) -> Type {
        if let Expr::Ident(en) = obj {
            if let Some(def) = self.enums.get(en).copied() {
                let Some(v) = def.variants.iter().find(|v| v.name == name) else {
                    self.fail(format!("{en} has no variant {name}"));
                    return Type::Unknown;
                };
                if v.fields.len() != args.len() {
                    self.fail(super::variant_arguments(en, v, args.len()));
                }
                let types: Vec<Type> = v.fields.iter().map(|f| f.ty.clone()).collect();
                self.arguments(&types, args, env, &|| format!("{en}.{name}"));
                return Type::Named(en.clone());
            }
            // A module of the standard library.
            if !env.types.contains_key(en) && crate::builtins::is_module(en) {
                self.count_module(en, name, args.len());
                args.iter().for_each(|a| drop(self.infer(a, env)));
                return Type::Unknown;
            }
        }
        let owner = self.infer(obj, env);
        if let Type::Named(s) = &owner {
            let method = self.methods.get(s).and_then(|all| all.iter().find(|m| m.name == name));
            if let Some(m) = method.copied() {
                let own = |ty: &Type| match ty {
                    Type::Named(n) if n == "Self" => owner.clone(),
                    _ => ty.clone(),
                };
                let params: Vec<Type> = m.params.iter().filter(|p| p.name != "self").map(|p| own(&p.ty)).collect();
                let ret = if m.is_async { Type::Unknown } else { own(&m.ret) };
                if let Err(e) = arity::check_struct_method(s, m, args.len()) {
                    self.fail(e);
                }
                self.arguments(&params, args, env, &|| format!("call to '{s}.{name}'"));
                return ret;
            }
        }
        let have: Vec<Type> = args.iter().map(|a| self.infer(a, env)).collect();
        self.count_method(&owner, name, args);
        match &owner {
            Type::Unknown | Type::Dynamic | Type::Optional(_) => {}
            Type::Named(n) if n == "str" => {
                return str_method_result(name).unwrap_or(Type::Unknown);
            }
            Type::Named(n) | Type::Generic(n, _) if (n == "list" || n == "map") && name == "len" => {
                return Type::Named("i64".into())
            }
            _ => return Type::Unknown,
        }
        // Any struct with such a method may be meant.
        let mut open = Vec::new();
        for (s, all) in &self.methods {
            let Some(m) = all.iter().find(|m| m.name == name) else { continue };
            let first = usize::from(m.params.first().is_some_and(|p| p.name == "self"));
            for (i, p) in m.params.iter().enumerate().skip(first) {
                if have.get(i - first).map_or(true, |h| self.fit_types(&p.ty, h) != Fit::Yes) {
                    open.push((s.clone(), i));
                }
            }
        }
        open.into_iter().for_each(|(s, i)| self.found.unproven(Some(&s), name, i));
        Type::Unknown
    }

    /// The number of arguments for a method of a builtin type.
    fn count_method(&mut self, owner: &Type, name: &str, args: &[Expr]) {
        let kind = match owner {
            Type::Named(n) | Type::Generic(n, _) => arity::Kind::ALL.into_iter().find(|k| k.name() == n),
            _ => None,
        };
        if let Some(e) = self.missing_method(owner, kind, name) {
            return self.fail(e);
        }
        let is_open = matches!(owner, Type::Unknown | Type::Dynamic | Type::Optional(_));
        let error = match kind {
            Some(kind) => arity::check(kind, name, args.len()).err(),
            None if is_open && !self.has_method(name) => arity::check_unknown(name, args.len()),
            None => return,
        };
        if let Some(e) = error {
            return self.fail(e);
        }
        if kind != Some(arity::Kind::List) {
            return;
        }
        if let (Some(want), Some(Expr::Lambda { params, .. })) = (arity::callback(name), args.first()) {
            if params.len() != want {
                let have = params.len();
                self.fail(format!("'{name}' calls its function with {want} argument(s), but this one takes {have}"));
            }
        }
    }

    /// A struct has the method, or a function in a field of that name.
    fn has_method(&self, name: &str) -> bool {
        crate::async_lower::GENERATOR_METHODS.contains(&name)
            || self.generic_methods.contains(name)
            || self.methods.values().flatten().any(|m| m.name == name)
            || self.fields(name).any(|(_, ty)| !self.is_no_function(ty))
    }

    /// The structs with a field of that name.
    fn fields<'s>(&'s self, name: &'s str) -> impl Iterator<Item = (&'s str, &'s Type)> {
        let field = move |s: &&'s StructDef| s.fields.iter().find(|f| f.name == name).map(|f| (s.name.as_str(), &f.ty));
        self.structs.values().copied().filter_map(move |s| field(&s))
    }

    /// Whether no value of this type can be called.
    fn is_no_function(&self, ty: &Type) -> bool {
        match ty {
            Type::Optional(inner) => self.is_no_function(inner),
            Type::Named(n) => {
                is_int_name(n)
                    || is_float_name(n)
                    || matches!(n.as_str(), "bool" | "str" | "list" | "map")
                    || self.structs.contains_key(n)
                    || self.enums.contains_key(n)
            }
            Type::Generic(n, _) => matches!(n.as_str(), "list" | "map") || self.structs.contains_key(n),
            Type::Slice(_) | Type::Array(..) | Type::Tuple(_) => true,
            _ => false,
        }
    }

    /// The error for a method that the value has not, if its type is known, or
    /// that nothing in the program and no builtin type has. Any other is a
    /// matter of the running program.
    fn missing_method(&self, owner: &Type, kind: Option<arity::Kind>, name: &str) -> Option<String> {
        let is_builtin = arity::Kind::ALL.into_iter().any(|k| arity::method(k, name).is_some());
        let is_checked = self.is_hosted && !self.is_interactive && !self.is_low_level && !name.starts_with('#');
        if !is_checked {
            return None;
        }
        if let Some(kind) = kind {
            return arity::method(kind, name).is_none().then(|| arity::no_method(kind, name));
        }
        let own = match owner {
            Type::Named(n) | Type::Generic(n, _) if self.structs.contains_key(n) => Some(n.as_str()),
            Type::Named(n) if is_int_name(n) => return Some(format!("no method '{name}' on int")),
            Type::Named(n) if is_float_name(n) => return Some(format!("no method '{name}' on float")),
            Type::Named(n) if n == "bool" => return Some(format!("no method '{name}' on bool")),
            _ => None,
        };
        let is_known = match own {
            Some(s) => {
                crate::async_lower::GENERATOR_METHODS.contains(&name)
                    || self.methods.get(s).into_iter().flatten().any(|m| m.name == name)
                    || self.fields(name).any(|(of, ty)| of == s && !self.is_no_function(ty))
            }
            None => is_builtin || self.has_method(name),
        };
        if is_known {
            return None;
        }
        // The same struct every time, of several.
        let field = self.fields(name).filter(|(s, _)| own.map_or(true, |o| o == *s)).min_by_key(|(s, _)| *s);
        if let Some((s, ty)) = field {
            let ty = match fmt_ty(ty) {
                n if n.starts_with(['i', 'e', 'a', 'o']) => format!("an {n}"),
                n => format!("a {n}"),
            };
            return Some(format!("field '{name}' of struct '{s}' holds {ty} and is no function; read it without ()"));
        }
        let what = match own {
            Some(s) => format!("no method '{name}' on struct '{s}'"),
            None => format!("no type has a method '{name}'"),
        };
        let functions = self.structs.values().flat_map(|s| &s.fields).filter(|f| !self.is_no_function(&f.ty));
        let known = functions.map(|f| f.name.as_str());
        let known = known.chain(self.methods.values().flatten().map(|m| m.name.as_str()));
        let known = known.chain(crate::interp::STR_METHODS.iter().copied());
        let known = known.chain(crate::interp::LIST_METHODS.iter().chain(crate::interp::MAP_METHODS).copied());
        let own_known = own.and_then(|s| self.methods.get(s)).into_iter().flatten().map(|m| m.name.as_str());
        let close = match own {
            Some(_) => crate::interp::closest_name(name, own_known),
            None => crate::interp::closest_name(name, known),
        };
        let foreign = match own {
            Some(_) => String::new(),
            None => crate::other_languages::method(None, name),
        };
        Some(match close {
            Some(c) if foreign.is_empty() => format!("{what}; did you mean '{c}'?"),
            _ => what + &foreign,
        })
    }

    /// The number of arguments for a function of a module.
    fn count_module(&mut self, module: &str, name: &str, got: usize) {
        if self.is_low_level || !self.is_hosted {
            return;
        }
        if let Some(f) = crate::builtins::lookup(module, name) {
            if !crate::builtins::accepts_arity(module, name, f.arity, got) {
                let want = usize::from(f.arity);
                self.fail(arity::mismatch(&format!("function '{module}.{name}'"), (want, want), got));
            }
        } else if module != "async" {
            self.fail(crate::builtins::unknown_module_fn(module, name));
        }
    }

    fn call(&mut self, callee: &Expr, args: &[Expr], env: &mut Env) -> Type {
        let Expr::Ident(name) = callee else {
            self.infer(callee, env);
            args.iter().for_each(|a| drop(self.infer(a, env)));
            return Type::Unknown;
        };
        if name == "#enum_is" {
            // The rest names the variant.
            args.first().map(|subject| self.infer(subject, env));
            return Type::Named("bool".into());
        }
        if !env.own.contains(name) {
            if let Some(def) = self.structs.get(name).copied() {
                let types: Vec<Type> = def.fields.iter().map(|f| f.ty.clone()).collect();
                self.arguments(&types, args, env, &|| format!("constructor '{name}'"));
                if args.len() > types.len() {
                    let (have, given) = (types.len(), args.len());
                    self.fail(format!(
                        "too many arguments for struct '{name}': it has {have} field(s) but {given} were given"
                    ));
                }
                return Type::Named(name.clone());
            }
            if let Some(f) = self.fns.get(name) {
                let (params, ret) = (f.params.clone(), f.ret.clone());
                let count = arity::check_count(&format!("function '{name}'"), (f.least, params.len()), args.len());
                if let (Err(e), false) = (count, self.foreign.contains(name)) {
                    self.fail(e);
                }
                let is_low_level = self.is_low_level;
                self.is_low_level |= self.foreign.contains(name);
                if self.foreign.contains(name) && !is_low_level {
                    self.foreign_arguments(name, &params, args, env);
                } else {
                    self.arguments(&params, args, env, &|| format!("call to '{name}'"));
                }
                self.is_low_level = is_low_level;
                return ret;
            }
        }
        args.iter().for_each(|a| drop(self.infer(a, env)));
        if env.types.contains_key(name) {
            return Type::Unknown;
        }
        if let (Some(want), false) = (arity::function(name), self.is_low_level || !self.is_hosted) {
            if let Err(e) = arity::check_count(&format!("function '{name}'"), want, args.len()) {
                self.fail(e);
            }
        }
        function_result(name).unwrap_or(Type::Unknown)
    }
}

/// The type of `l op r`, or `Unknown`. `rhs` is the right side.
pub(crate) fn binary_type(op: BinOp, l: &Type, r: &Type, rhs: &Expr) -> Type {
    let int = Type::Named("i64".into());
    let ints = is_int(l) && is_int(r);
    let numbers = is_number(l) && is_number(r);
    match op {
        BinOp::Eq
        | BinOp::Ne
        | BinOp::Lt
        | BinOp::Le
        | BinOp::Gt
        | BinOp::Ge
        | BinOp::And
        | BinOp::Or
        | BinOp::In
        | BinOp::NotIn => Type::Named("bool".into()),
        BinOp::Add | BinOp::AddAssign if matches!((l, r), (Type::Named(a), Type::Named(b)) if a == "str" && b == "str") => l.clone(),
        // `2 ** -1` is a float.
        BinOp::Pow if ints => match rhs {
            Expr::Int(_) => int,
            _ => Type::Unknown,
        },
        BinOp::Add
        | BinOp::AddAssign
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::Div
        | BinOp::FloorDiv
        | BinOp::Mod
        | BinOp::Pow => {
            match numbers {
                true if ints => int,
                true => Type::Named("f64".into()),
                false => Type::Unknown,
            }
        }
        BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr if ints => int,
        BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr | BinOp::MatMul | BinOp::Coalesce => {
            Type::Unknown
        },
    }
}

/// The type of what a builtin function gives.
pub(crate) fn function_result(name: &str) -> Option<Type> {
    let ty = match name {
        "len" | "int" | "ord" => "i64",
        "str" | "chr" | "type" => "str",
        "float" => "f64",
        "range" | "sorted" | "reversed" => "list",
        _ => return None,
    };
    Some(Type::Named(ty.into()))
}

/// The type of what a method of a string gives.
pub(crate) fn str_method_result(name: &str) -> Option<Type> {
    let ty = match name {
        "upper" | "lower" | "trim" | "replace" | "join" | "strip" => "str",
        "len" | "find" => "i64",
        "starts_with" | "ends_with" | "startswith" | "endswith" | "contains" => "bool",
        "split" => "list",
        _ => return None,
    };
    Some(Type::Named(ty.into()))
}

/// Whether a `break` ends the loop with this body.
fn has_break(block: &[Stmt]) -> bool {
    block.iter().any(|s| match s {
        Stmt::Break => true,
        Stmt::If { then, elifs, els, .. } => {
            has_break(then) || elifs.iter().any(|(_, b)| has_break(b)) || els.as_ref().is_some_and(|b| has_break(b))
        }
        Stmt::Try { body, catch_body, .. } => has_break(body) || has_break(catch_body),
        Stmt::Unsafe(b) => has_break(b),
        _ => false,
    })
}

/// The variables that a block assigns.
fn assigned(block: &[Stmt]) -> Vec<String> {
    let mut out = Vec::new();
    for s in block {
        match s {
            Stmt::Let { name, .. } | Stmt::Assign { target: Expr::Ident(name), .. } => out.push(name.clone()),
            Stmt::If { then, elifs, els, .. } => {
                out.extend(assigned(then));
                elifs.iter().for_each(|(_, b)| out.extend(assigned(b)));
                els.iter().for_each(|b| out.extend(assigned(b)));
            }
            Stmt::For { var, body, .. } => {
                out.push(var.clone());
                out.extend(assigned(body));
            }
            Stmt::Try { body, catch_var, catch_body } => {
                out.push(catch_var.clone());
                out.extend(assigned(body));
                out.extend(assigned(catch_body));
            }
            Stmt::While { body, .. } | Stmt::Unsafe(body) => out.extend(assigned(body)),
            _ => {}
        }
    }
    out
}

fn is_int(ty: &Type) -> bool {
    matches!(ty, Type::Named(n) if is_int_name(n))
}

pub(crate) fn is_number(ty: &Type) -> bool {
    matches!(ty, Type::Named(n) if is_int_name(n) || is_float_name(n))
}

/// `Box[any]` or `Box` as `mono` leaves them: any instance.
pub(super) fn is_any_instance(ty: &Type) -> bool {
    matches!(ty, Type::Generic(n, types) if types.is_empty() && n != "list" && n != "map")
}

/// How to allow nil, if that is what was found, or how to make the instance of
/// a generic type that the place wants.
fn fix_help(want: &Type, found: &str) -> String {
    let instance = |ty: &Type| match ty {
        Type::Named(n) if crate::imports::generic_name(n) != n => Some(n.clone()),
        _ => None,
    };
    let wanted = match want {
        Type::Optional(inner) => instance(inner),
        _ => instance(want),
    };
    if let Some(n) = wanted {
        let generic = crate::imports::generic_name(&n);
        if found.trim_matches('\'').strip_prefix(generic).is_some_and(|types| types.starts_with(crate::imports::INSTANCE)) {
            return format!("; write `{n}` where the value is made");
        }
    }
    match found {
        "'nil'" => format!("; write `{}?` for a value that may be nil", fmt_ty(want)),
        _ => String::new(),
    }
}

pub(super) fn is_int_name(n: &str) -> bool {
    matches!(
        n,
        "int"
            | "i8"
            | "u8"
            | "i16"
            | "u16"
            | "i32"
            | "u32"
            | "i64"
            | "u64"
            | "i128"
            | "u128"
            | "isize"
            | "usize"
            // C-width aliases for extern declarations (docs/lumen/ffi.md).
            | "c_char"
            | "c_schar"
            | "c_uchar"
            | "c_short"
            | "c_ushort"
            | "c_int"
            | "c_uint"
            | "c_long"
            | "c_ulong"
            | "size_t"
            | "ssize_t"
            | "c_size_t"
            | "c_ssize_t"
    )
}

pub(crate) fn is_float_name(n: &str) -> bool {
    matches!(n, "float" | "f16" | "bf16" | "f32" | "f64" | "c_float" | "c_double")
}

fn is_ptr_name(n: &str) -> bool {
    matches!(n, "ptr" | "usize" | "u64" | "i64" | "int")
}

pub(crate) fn fmt_ty(ty: &Type) -> String {
    match ty {
        Type::Named(s) => s.clone(),
        Type::Generic(n, args) if args.is_empty() => n.clone(),
        Type::Generic(n, args) => {
            let ps: Vec<String> = args.iter().map(fmt_ty).collect();
            format!("{n}[{}]", ps.join(", "))
        }
        Type::Ptr(t) => format!("*{}", fmt_ty(t)),
        Type::Array(t, ArrayLen::Lit(n)) => format!("[{}; {n}]", fmt_ty(t)),
        Type::Array(t, ArrayLen::Const(c)) => format!("[{}; {c}]", fmt_ty(t)),
        Type::Slice(t) => format!("[]{}", fmt_ty(t)),
        Type::Optional(t) => format!("{}?", fmt_ty(t)),
        Type::Tuple(elems) => {
            let ps: Vec<String> = elems.iter().map(fmt_ty).collect();
            format!("({})", ps.join(", "))
        }
        Type::FnPtr { .. } => "fn(...)".into(),
        Type::Dynamic => "dynamic".into(),
        Type::Nil => "nil".into(),
        Type::Unknown => "unknown".into(),
    }
}

fn types_compatible(expected: &Type, actual: &Type) -> bool {
    if matches!(
        expected,
        Type::Unknown | Type::Dynamic
    ) || matches!(actual, Type::Unknown | Type::Dynamic)
    {
        return true;
    }
    match (expected, actual) {
        // A DLL `handle` is an opaque token for any managed value: an export
        // declared `-> handle` returns a struct, list or map, and the runtime
        // registers it (docs/lumen/dlls.md).
        (Type::Named(e), _) if e == "handle" => true,
        (Type::Optional(inner), Type::Nil) => {
            let _ = inner;
            true
        }
        (Type::Optional(e_inner), Type::Optional(a_inner)) => types_compatible(e_inner, a_inner),
        (Type::Optional(e_inner), a) => types_compatible(e_inner, a),
        (Type::Nil, Type::Nil) => true,
        // NULL is a valid pointer, including "no callback".
        (Type::Ptr(_) | Type::FnPtr { .. }, Type::Nil) => true,
        (Type::Ptr(_), Type::Ptr(_)) => true,
        (Type::Ptr(_), Type::Named(n)) | (Type::Named(n), Type::Ptr(_)) if is_ptr_name(n) => true,
        (Type::Named(e), Type::Nil) => e == "ptr",
        (Type::Named(e), Type::Named(a)) => {
            if e == a {
                return true;
            }
            if is_int_name(e) && is_int_name(a) {
                return true;
            }
            // Addresses from `cffi.addr`, `cffi.callback` and C calls are
            // integers, and C APIs such as Win32 `AppendMenuW` take handles in
            // integer slots. The runtime passes both as machine words
            // (`lumen_ffi_argint`), so `ptr` and integer types interconvert.
            if (e == "ptr" && is_int_name(a)) || (is_int_name(e) && a == "ptr") {
                return true;
            }
            if is_float_name(e) && (is_float_name(a) || is_int_name(a)) {
                return true;
            }
            false
        }
        (Type::Named(e), Type::FnPtr { .. }) if e == "ptr" => true,
        (Type::FnPtr { .. }, Type::Named(a)) if a == "ptr" || is_int_name(a) => true,
        (Type::FnPtr { .. }, Type::FnPtr { .. }) => true,
        // `&function` has no element type.
        (Type::FnPtr { .. }, Type::Ptr(p)) if matches!(**p, Type::Unknown) => true,
        (Type::Array(e, _), Type::Array(a, _))
        | (Type::Slice(e), Type::Slice(a))
        | (Type::Slice(e), Type::Array(a, _))
        | (Type::Array(e, _), Type::Slice(a)) => types_compatible(e, a),
        (Type::Slice(_), Type::Named(a)) | (Type::Array(_, _), Type::Named(a)) if a == "list" => {
            true
        }
        (Type::Named(e), Type::Slice(_)) | (Type::Named(e), Type::Array(_, _)) if e == "list" => {
            true
        }
        (Type::Tuple(es), Type::Tuple(as_)) => {
            es.len() == as_.len()
                && es
                    .iter()
                    .zip(as_.iter())
                    .all(|(e, a)| types_compatible(e, a))
        }
        (Type::Tuple(_), Type::Named(a)) | (Type::Named(a), Type::Tuple(_)) if a == "list" => true,
        _ => expected == actual,
    }
}
