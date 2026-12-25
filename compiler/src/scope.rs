//! What a name means (decision 0003).
//!
//! - Assigning to a new name makes a variable: in the function, or at the top
//!   level for a top-level statement. The engines take an assignment to an
//!   unknown name differently, so this pass turns it into a `let`.
//! - A function reads the variables of the top level and sees their current
//!   value. Each one that a function reads gets a static, which every engine
//!   can reach from a function. The top level keeps its own variable, with the
//!   type an engine finds for it, and copies it to the static after each
//!   assignment. A program whose functions read no such name does not change.
//! - A name that is bound nowhere, and a variable that is read before it can
//!   have a value, are errors.
//!
//! It runs on the merged program, after imports are resolved. The statements
//! left at the top level are then those of the entry file. A module's own
//! variables became statics in `module_variables`.
use crate::ast::*;
use crate::builtin_names::{children, is_builtin_fn, parts, Part};
use crate::builtins;
use crate::imports::source_name;
use crate::srcmap;
use crate::CompileError;
use std::collections::{BTreeSet, HashMap, HashSet};

mod effects;
mod modules;
mod paths;

pub(crate) use modules::{is_module_variable, module_variables};

/// The attribute of a static that holds a copy of a top-level variable. It has
/// no value until the variable gets one.
pub(crate) const TOP_LEVEL: &str = "top level";
/// The argument of `TOP_LEVEL` when a function may read it before that.
const EARLY: &str = "early";
/// The attribute of a static made from a variable of an imported module.
const MODULE_VARIABLE: &str = "module variable";
/// The shape `imports::demangle_message` removes; no module has this number.
const PREFIX: &str = "__lm_m01__";

pub(crate) fn is_top_level_copy(attrs: &[Attr]) -> bool {
    attrs.iter().any(|a| a.name == TOP_LEVEL)
}

/// Whether a function may read this static before it has a value.
pub(crate) fn may_be_unset(attrs: &[Attr]) -> bool {
    attrs.iter().any(|a| a.name == TOP_LEVEL && a.arg.as_deref() == Some(EARLY))
}

fn copy_of(name: &str) -> String {
    format!("{PREFIX}{}", source_name(name))
}

/// The type and first value of a static that replaces a variable with `value`.
fn declaration(value: &Expr) -> String {
    match value {
        Expr::Int(n) => format!("int = {n}"),
        Expr::Float(_) => "float = 0.0".into(),
        Expr::Str(_) | Expr::FStr(_) => "str = \"\"".into(),
        Expr::Bool(b) => format!("bool = {b}"),
        Expr::List(_) | Expr::ListComp { .. } => "list = []".into(),
        Expr::Map(_) => "map = {}".into(),
        _ => "any = nil".into(),
    }
}

/// Functions that the native generators treat apart have their own rules.
fn is_low_level(f: &FnDef) -> bool {
    f.abi.is_some() || ["nogc", "gpu", "gpu_device"].iter().any(|a| f.has_attr(a))
}

pub(crate) fn resolve_program(prog: &mut Program) -> Result<(), CompileError> {
    run(prog, None)
}

/// A prompt: `previous` holds the variables of earlier submissions. A name may
/// be defined later, so only a read without a value is an error.
pub(crate) fn resolve_submission(prog: &mut Program, previous: &HashSet<String>) -> Result<(), CompileError> {
    run(prog, Some(previous))
}

fn run(prog: &mut Program, previous: Option<&HashSet<String>>) -> Result<(), CompileError> {
    let mut pass = Pass::new(prog, previous);
    pass.functions(prog);
    if previous.is_none() {
        pass.reach = effects::Reach::of(prog, &pass.known);
    }
    pass.top_level(prog);
    if let Some((_, message)) = pass.error {
        return Err(CompileError::Name(message));
    }
    if previous.is_none() {
        let early = effects::read_early(prog, &pass.known, &pass.copied);
        let copies = pass.copied.iter().map(|n| Item::Static {
            name: copy_of(n),
            mutable: true,
            ty: Type::Dynamic,
            value: Expr::Nil,
            attrs: vec![Attr { name: TOP_LEVEL.into(), arg: early.contains(&copy_of(n)).then(|| EARLY.into()) }],
            is_pub: false,
        });
        let copies: Vec<Item> = copies.collect();
        prog.splice(0..0, copies);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    /// Set on some paths.
    Maybe,
    Set,
}

/// The state of each variable; one that is missing is not set on any path.
type States = HashMap<String, State>;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Top,
    Function,
    Lambda,
    Comprehension,
}

struct Frame {
    kind: Kind,
    /// The names that belong to this scope.
    locals: HashSet<String>,
    states: States,
    /// The locals bound above the current place in the source. A lambda can
    /// capture these.
    seen: HashSet<String>,
    /// The code from here on does not run.
    dead: bool,
}

/// What a name means at some place.
#[derive(PartialEq)]
enum Meaning {
    /// A variable of this scope or one around it.
    Local,
    /// A variable of this scope that has no value yet.
    Unset,
    /// A variable of an enclosing function that gets its value further down.
    Late,
    /// A variable of the top level, read from a function.
    Top,
    /// A function, type, static, constant, builtin or module.
    Global,
    Unknown,
}

/// Names that the whole program can use.
pub(crate) struct Known {
    fns: HashSet<String>,
    /// Everything declared at the top level except functions and variables.
    items: HashSet<String>,
    /// Those that can take types in brackets, as `Box[int]`.
    types: HashSet<String>,
    /// Methods of the program's structs.
    methods: HashSet<String>,
}

impl Known {
    fn new(prog: &[Item]) -> Self {
        let mut k = Known { fns: HashSet::new(), items: HashSet::new(), types: HashSet::new(), methods: HashSet::new() };
        for item in prog {
            match item {
                Item::Fn(f) => {
                    k.fns.insert(f.name.clone());
                }
                Item::Struct(StructDef { name, methods, .. }) => {
                    k.items.insert(name.clone());
                    k.methods.extend(methods.iter().map(|m| m.name.clone()));
                }
                Item::Trait(t) => {
                    k.items.insert(t.name.clone());
                    k.methods.extend(t.methods.iter().map(|m| m.name.clone()));
                }
                Item::Enum(EnumDef { name, .. })
                | Item::TypeAlias { name, .. }
                | Item::Const { name, .. }
                | Item::Static { name, .. } => {
                    k.items.insert(name.clone());
                }
                Item::ExternBlock(b) => {
                    k.items.extend(b.fns.iter().map(|f| f.local.clone()));
                    k.items.extend(b.statics.iter().map(|s| s.name.clone()));
                }
                Item::Import(_) | Item::Stmt(_) => {}
            }
            if let Item::Struct(StructDef { name, .. }) | Item::Enum(EnumDef { name, .. }) | Item::TypeAlias { name, .. } = item
            {
                k.types.insert(name.clone());
            }
        }
        k
    }

    fn contains(&self, name: &str) -> bool {
        self.fns.contains(name)
            || self.items.contains(name)
            || is_builtin_fn(name)
            || builtins::is_module(name)
            || name == "self"
            || name == "Self"
            // Names that the compiler makes.
            || name.starts_with('#')
    }
}

struct Pass {
    known: Known,
    /// The parameters beside a default value, which cannot use them.
    siblings: Vec<String>,
    /// Whether `self` has a meaning here.
    has_self: bool,
    /// Statics and constants, which an assignment in a function reaches.
    assignable: HashSet<String>,
    /// Statics made from a module's variables, which it does not.
    module_variables: HashSet<String>,
    /// The variables of the top level.
    top: HashSet<String>,
    /// Their names in the source.
    top_shown: HashSet<String>,
    /// The declared type of those that hold a C pointer.
    pointers: HashMap<String, Type>,
    /// Those that hold a function wherever they are bound.
    callable: HashSet<String>,
    /// How to declare each as a static, and each of `module_variables`.
    as_static: HashMap<String, String>,
    /// Variables of the current function that share the name of its module's.
    renamed: HashSet<String>,
    /// Those that a function reads.
    copied: BTreeSet<String>,
    /// Those whose copy waits until the current statement ends.
    waiting: HashSet<String>,
    /// Copy every variable, for functions of later submissions.
    copy_all: bool,
    interactive: bool,
    /// The current code belongs to the entry file.
    in_entry: bool,
    frames: Vec<Frame>,
    type_params: HashSet<String>,
    reach: effects::Reach,
    in_static: bool,
    /// Inside a `try` body, which an error can leave anywhere.
    tries: usize,
    line: u32,
    /// The error with the lowest line.
    error: Option<(u32, String)>,
}

/// The names that the statements of `block` bind, without nested functions.
#[derive(Default)]
struct Bindings {
    /// By `let`, `for` or `catch`.
    declared: HashSet<String>,
    assigned: HashSet<String>,
}

impl Bindings {
    fn of(block: &mut [Stmt]) -> Self {
        let mut b = Bindings::default();
        b.block(block);
        b
    }

    fn block(&mut self, block: &mut [Stmt]) {
        for s in block {
            match s {
                Stmt::Let { name, .. } | Stmt::For { var: name, .. } | Stmt::Try { catch_var: name, .. } => {
                    self.declared.insert(name.clone());
                }
                Stmt::Assign { target: Expr::Ident(name), .. } => {
                    self.assigned.insert(name.clone());
                }
                _ => {}
            }
            for part in parts(s) {
                if let Part::Block(b) = part {
                    self.block(b);
                }
            }
        }
    }
}

impl Pass {
    fn new(prog: &mut Program, previous: Option<&HashSet<String>>) -> Self {
        let mut pass = Pass {
            known: Known::new(prog),
            siblings: Vec::new(),
            has_self: false,
            assignable: HashSet::new(),
            module_variables: HashSet::new(),
            top: previous.into_iter().flatten().map(|n| source_name(n).to_string()).collect(),
            top_shown: HashSet::new(),
            pointers: HashMap::new(),
            callable: HashSet::new(),
            as_static: HashMap::new(),
            renamed: HashSet::new(),
            copied: BTreeSet::new(),
            waiting: HashSet::new(),
            copy_all: previous.is_some(),
            interactive: previous.is_some(),
            in_entry: true,
            frames: Vec::new(),
            type_params: HashSet::new(),
            reach: effects::Reach::default(),
            in_static: false,
            tries: 0,
            line: 0,
            error: None,
        };
        let mut top = Bindings::default();
        let mut values = HashSet::new();
        for item in prog.iter_mut() {
            match item {
                Item::Static { name, attrs, value, .. } if is_module_variable(attrs) => {
                    pass.module_variables.insert(name.clone());
                    pass.as_static.insert(source_name(name).to_string(), declaration(value));
                }
                Item::Static { name, .. } | Item::Const { name, .. } => {
                    pass.assignable.insert(name.clone());
                }
                Item::Stmt(s) => {
                    pass.describe(s, &mut values);
                    top.block(std::slice::from_mut(s));
                }
                _ => {}
            }
        }
        pass.top.extend(top.declared);
        pass.top.extend(top.assigned);
        pass.top.retain(|n| !pass.assignable.contains(n) && !n.starts_with('#'));
        pass.top_shown = pass.top.iter().map(|n| source_name(n).to_string()).collect();
        pass.callable.retain(|n| !values.contains(n));
        pass
    }

    /// Note what the bindings of a top-level statement say about their names.
    /// `values` gets the names that hold something other than a function.
    fn describe(&mut self, s: &mut Stmt, values: &mut HashSet<String>) {
        match s {
            Stmt::Let { name, value, .. } | Stmt::Assign { target: Expr::Ident(name), value } => {
                let is_function = match value {
                    Expr::Lambda { .. } => true,
                    Expr::Ident(n) => self.known.fns.contains(n) || is_builtin_fn(n),
                    _ => false,
                };
                if is_function {
                    self.callable.insert(name.clone());
                } else {
                    values.insert(name.clone());
                }
                self.as_static.entry(source_name(name).to_string()).or_insert_with(|| declaration(value));
            }
            Stmt::For { var: name, .. } | Stmt::Try { catch_var: name, .. } => {
                values.insert(name.clone());
            }
            _ => {}
        }
        if let Stmt::Let { name, ty: ty @ Type::Ptr(_), .. } = s {
            self.pointers.insert(name.clone(), ty.clone());
        }
        for part in parts(s) {
            if let Part::Block(b) = part {
                b.iter_mut().for_each(|s| self.describe(s, values));
            }
        }
    }

    // ----- functions and the top level -----

    fn functions(&mut self, prog: &mut Program) {
        for item in prog.iter_mut() {
            match item {
                Item::Fn(f) => self.function(f, &[]),
                Item::Struct(s) => {
                    let StructDef { type_params, methods, .. } = s;
                    methods.iter_mut().for_each(|m| self.function(m, type_params));
                }
                Item::Trait(t) => {
                    for m in &mut t.methods {
                        self.line = match m.default_body.as_deref() {
                            Some([Stmt::SrcLine(n), ..]) => *n,
                            _ => 0,
                        };
                        self.in_entry = srcmap::decode(self.line as usize).0.is_none();
                        self.type_params = t.type_params.iter().map(|p| p.name.clone()).collect();
                        self.defaults(&mut m.params);
                        if let Some(body) = &mut m.default_body {
                            self.has_self = m.params.iter().any(|p| p.name == "self");
                            let params = m.params.iter().map(|p| p.name.clone()).collect();
                            self.scope(Kind::Function, params, body);
                        }
                    }
                }
                _ => {}
            }
        }
        self.type_params.clear();
        self.in_entry = true;
    }

    fn function(&mut self, f: &mut FnDef, outer: &[TypeParam]) {
        self.line = match f.start_line() {
            0 => f.line,
            line => line,
        };
        self.in_entry = srcmap::decode(self.line as usize).0.is_none();
        self.renamed.clear();
        self.type_params = f.type_params.iter().chain(outer).map(|p| p.name.clone()).collect();
        self.defaults(&mut f.params);
        if is_low_level(f) {
            return;
        }
        let params = f.params.iter().map(|p| p.name.clone()).collect();
        self.has_self = f.params.iter().any(|p| p.name == "self");
        self.scope(Kind::Function, params, &mut f.body);
        self.has_self = false;
    }

    /// Default values are written at the calls, where the names of the caller
    /// must not get in the way.
    fn defaults(&mut self, params: &mut [Param]) {
        let names: Vec<String> = params.iter().map(|p| p.name.clone()).collect();
        self.siblings = names;
        self.default_values(params);
        self.siblings.clear();
    }

    fn default_values(&mut self, params: &mut [Param]) {
        for p in params {
            if let Some(d) = &mut p.default {
                self.push(Kind::Function, HashSet::new(), HashSet::new());
                self.expr(d);
                self.frames.pop();
            }
        }
    }

    fn top_level(&mut self, prog: &mut Program) {
        self.line = 0;
        let previous = if self.interactive { self.top.clone() } else { HashSet::new() };
        self.push(Kind::Top, self.top.clone(), previous.clone());
        self.in_static = true;
        for item in prog.iter_mut() {
            if let Item::Static { value, .. } = item {
                self.expr(value);
            }
        }
        self.in_static = false;
        self.frames.pop();
        self.push(Kind::Top, self.top.clone(), previous);
        let mut out = Vec::with_capacity(prog.len());
        for item in prog.drain(..) {
            if let Item::Stmt(s) = item {
                let mut run = vec![s];
                self.block(&mut run);
                out.extend(run.into_iter().map(Item::Stmt));
            } else {
                out.push(item);
            }
        }
        *prog = out;
        self.frames.pop();
    }

    fn push(&mut self, kind: Kind, locals: HashSet<String>, set: HashSet<String>) {
        let states = set.iter().map(|n| (n.clone(), State::Set)).collect();
        self.frames.push(Frame { kind, locals, states, seen: set, dead: false });
    }

    /// Follow the body of a function or lambda.
    fn scope(&mut self, kind: Kind, params: HashSet<String>, body: &mut Vec<Stmt>) {
        let bound = Bindings::of(body);
        let mut locals = &params | &bound.declared;
        for n in bound.assigned {
            if locals.contains(&n) || self.assignable.contains(&n) {
                continue;
            }
            // A lambda assigns to a variable that it captures.
            if kind == Kind::Lambda && self.captures(&n) {
                continue;
            }
            // Its own variable, not the one of the module.
            if self.module_variables.contains(&n) {
                let own = source_name(&n).to_string();
                paths::rename(body, &n, &own);
                self.renamed.insert(own.clone());
                locals.insert(own);
                continue;
            }
            locals.insert(n);
        }
        let tries = std::mem::take(&mut self.tries);
        let waiting = std::mem::take(&mut self.waiting);
        self.push(kind, locals, params);
        self.block(body);
        self.frames.pop();
        self.waiting = waiting;
        self.tries = tries;
    }

    /// Whether a lambda written here shares the variable `name` with the code
    /// around it.
    fn captures(&self, name: &str) -> bool {
        self.frames.iter().rev().any(|f| f.seen.contains(name))
    }

    fn here(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("a scope")
    }

    // ----- names -----

    fn meaning(&self, name: &str) -> Meaning {
        let mut in_lambda = false;
        let is_known = self.known.contains(name) || self.type_params.contains(name);
        for f in self.frames.iter().rev() {
            if f.locals.contains(name) {
                let bound = if in_lambda { f.seen.contains(name) } else { f.states.contains_key(name) || f.dead };
                // A lambda sees the variable around it until its own `let`.
                let bound = bound || f.kind == Kind::Lambda && self.captures(name);
                return match f.kind {
                    _ if bound => Meaning::Local,
                    _ if is_known => Meaning::Global,
                    Kind::Top if in_lambda => Meaning::Top,
                    _ if in_lambda => Meaning::Late,
                    _ => Meaning::Unset,
                };
            }
            in_lambda |= f.kind == Kind::Lambda;
        }
        let in_function = self.frames.first().is_some_and(|f| f.kind == Kind::Function);
        if in_function && self.in_entry && self.top.contains(name) {
            return Meaning::Top;
        }
        if is_known {
            return Meaning::Global;
        }
        Meaning::Unknown
    }

    /// The expression that reads the top-level variable `name` in a function.
    fn copy(&mut self, name: &str) -> Expr {
        self.copied.insert(name.to_string());
        let copy = Expr::Ident(copy_of(name));
        match self.pointers.get(name) {
            Some(ty) => Expr::Cast { expr: Box::new(copy), ty: ty.clone() },
            None => copy,
        }
    }

    fn read(&mut self, e: &mut Expr) {
        let Expr::Ident(name) = e else { return };
        let name = name.clone();
        match self.meaning(&name) {
            // A function called `log` does not hide that `log = [1]` below
            // makes this another variable than the top-level `log`.
            Meaning::Global if self.hides_top_level(&name) => self.unset(&name),
            Meaning::Local | Meaning::Global => {}
            Meaning::Top => *e = self.copy(&name),
            Meaning::Unset => {
                self.unset(&name);
                // The program stops here, so the rest has a value.
                self.here().states.insert(name, State::Set);
            }
            Meaning::Late => self.fail(format!(
                "variable '{}' has no value where this function is created; assign it above this line",
                source_name(&name)
            )),
            Meaning::Unknown if self.interactive => {
                // A later line of the session may assign it.
                if self.frames.iter().any(|f| f.kind != Kind::Top && f.kind != Kind::Comprehension) {
                    *e = Expr::Ident(copy_of(&name));
                }
            }
            Meaning::Unknown => self.undefined("variable", &name, "is it spelled correctly and in scope?"),
        }
    }

    /// Whether the current function has a variable that a top-level one shares
    /// its name with. If a function of the program has the name too, that is
    /// what a read before the variable means.
    fn hides_top_level(&self, name: &str) -> bool {
        if self.known.fns.contains(name) {
            return false;
        }
        let (f, name) = (self.frames.last().expect("a scope"), source_name(name));
        // `shadow` gave both another name if a function or module has this one.
        let own = f.kind != Kind::Top && f.locals.iter().any(|n| source_name(n) == name);
        own && self.in_entry && self.top_shown.contains(name)
    }

    fn unset(&mut self, name: &str) {
        let shown = source_name(name);
        let in_function = self.frames[0].kind == Kind::Function;
        let is_top_level = in_function && self.in_entry && self.top_shown.contains(shown) || self.renamed.contains(name);
        let message = if self.in_static {
            format!("variable '{shown}' has no value yet: a static gets its value before the top-level statements run")
        } else if is_top_level {
            let example = self.as_static.get(shown).map_or("any = nil", String::as_str);
            format!(
                "variable '{shown}' has no value yet: this function assigns it, so it is local here; to change \
                 the top-level '{shown}' in functions, declare it as `static mut {shown}: {example}`"
            )
        } else {
            format!("variable '{shown}' has no value yet; it is assigned further down")
        };
        self.fail(message);
    }

    fn undefined(&mut self, what: &str, name: &str, otherwise: &str) {
        let shown = source_name(name);
        let mut near: Vec<&str> = self.frames.iter().flat_map(|f| f.seen.iter()).map(String::as_str).collect();
        near.extend(self.known.fns.iter().chain(&self.known.items).map(|n| source_name(n)));
        if self.in_entry {
            near.extend(self.top.iter().map(|n| source_name(n)));
        }
        near.retain(|n| !n.starts_with('#'));
        near.sort_unstable();
        // A short name is close to too many others.
        let close = (shown.len() > 2).then(|| crate::interp::closest_name(shown, near)).flatten();
        let help = match (crate::other_languages::undefined_name(shown), close) {
            _ if self.siblings.iter().any(|s| s == shown) => {
                " in a default value; it cannot use another parameter, so write `= nil` and set it in the function".into()
            }
            (None, Some(close)) => format!(" - did you mean '{close}'?"),
            _ => crate::other_languages::undefined_help(shown, otherwise),
        };
        self.fail(format!("undefined {what} '{shown}'{help}"));
    }

    fn fail(&mut self, message: String) {
        if self.error.as_ref().map_or(true, |(line, _)| self.line < *line) {
            self.error = Some((self.line, srcmap::with_line(message, self.line as usize)));
        }
    }

    // ----- statements -----

    fn bind(&mut self, name: &str) {
        let f = self.here();
        f.states.insert(name.to_string(), State::Set);
        f.seen.insert(name.to_string());
    }

    /// The statement that copies the variable `name`, which was just bound, for
    /// the functions that read it.
    fn update(&self, name: &str) -> Option<Stmt> {
        let owner = self.frames.iter().rev().find(|f| f.locals.contains(name))?;
        let wanted = self.copy_all && !name.starts_with('#') || self.copied.contains(name);
        if owner.kind != Kind::Top || !wanted || self.waiting.contains(name) {
            return None;
        }
        Some(Stmt::Assign { target: Expr::Ident(copy_of(name)), value: Expr::Ident(name.to_string()) })
    }

    fn block(&mut self, block: &mut Vec<Stmt>) {
        let mut out = Vec::with_capacity(block.len());
        for mut s in std::mem::take(block) {
            let waiting = self.wait(&mut s);
            let bound = self.stmt(&mut s);
            let update = bound.and_then(|n| self.update(&n));
            out.push(s);
            out.extend(update);
            for name in waiting {
                self.waiting.remove(&name);
                out.extend(self.update(&name));
            }
        }
        *block = out;
    }

    /// A loop that calls nothing that reads a variable copies it once, at the
    /// end. Returns the names that this holds for.
    fn wait(&mut self, s: &mut Stmt) -> Vec<String> {
        let is_block = matches!(s, Stmt::While { .. } | Stmt::For { .. } | Stmt::If { .. });
        if !is_block || self.copied.is_empty() || self.copy_all || self.tries > 0 {
            return Vec::new();
        }
        if self.frames.len() != 1 || self.frames[0].kind != Kind::Top {
            return Vec::new();
        }
        let bound = Bindings::of(std::slice::from_mut(s));
        let reads = self.reach.of_stmt(s, &self.known);
        let mut names: Vec<String> = (&bound.assigned | &bound.declared)
            .into_iter()
            .filter(|n| self.frames[0].states.get(n) == Some(&State::Set))
            .filter(|n| self.update(n).is_some() && !reads.contains(&copy_of(n)))
            .collect();
        names.sort_unstable();
        self.waiting.extend(names.iter().cloned());
        names
    }

    /// Follow one statement. Returns the name it binds as a whole.
    fn stmt(&mut self, s: &mut Stmt) -> Option<String> {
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
                return Some(name.clone());
            }
            Stmt::Assign { target: Expr::Ident(name), value } => {
                let own = self.here().locals.contains(name);
                let was_set = self.here().states.get(name) == Some(&State::Set);
                if own && matches!(value, Expr::Lambda { .. }) {
                    self.bind(name);
                }
                self.expr(value);
                let name = name.clone();
                if own {
                    self.bind(&name);
                    if !was_set {
                        let value = std::mem::replace(value, Expr::Nil);
                        *s = Stmt::Let { name: name.clone(), mutable: true, ty: Type::Unknown, value };
                    }
                }
                return Some(name);
            }
            Stmt::Assign { target, value } | Stmt::DerefAssign { ptr: target, value } => {
                self.expr(value);
                self.expr(target);
            }
            Stmt::ExprStmt(e) | Stmt::Yield(Some(e)) => self.expr(e),
            Stmt::Return(e) => {
                if let Some(e) = e {
                    self.expr(e);
                }
                self.here().dead = true;
            }
            Stmt::Raise(e) => {
                self.expr(e);
                self.here().dead = true;
            }
            Stmt::Break | Stmt::Continue => self.here().dead = true,
            Stmt::Yield(None) => {}
            Stmt::SrcLine(n) => self.line = *n,
            Stmt::If { cond, then, elifs, els } => {
                self.expr(cond);
                let seen = self.here().seen.clone();
                let mut after = HashSet::new();
                let mut ends = Vec::new();
                let start = self.path();
                self.block(then);
                ends.push(self.path());
                for (c, b) in elifs {
                    after.extend(std::mem::replace(&mut self.here().seen, seen.clone()));
                    self.follow(start.clone());
                    self.expr(c);
                    self.block(b);
                    ends.push(self.path());
                }
                after.extend(std::mem::replace(&mut self.here().seen, seen));
                self.follow(start);
                if let Some(b) = els {
                    self.block(b);
                }
                ends.push(self.path());
                self.here().seen.extend(after);
                self.merge(ends);
            }
            Stmt::While { cond, body } => {
                // The first test always runs, and later ones know no less.
                self.expr(cond);
                let start = self.path();
                self.enter_loop(body);
                self.block(body);
                self.leave_loop(start);
            }
            Stmt::For { var, iter, body } => {
                self.expr(iter);
                let start = self.path();
                self.enter_loop(body);
                self.bind(var);
                let update = self.update(var);
                self.block(body);
                body.splice(0..0, update);
                self.leave_loop(start);
            }
            Stmt::Try { body, catch_var, catch_body } => {
                let start = self.path();
                self.tries += 1;
                self.block(body);
                self.tries -= 1;
                let done = self.path();
                // The error can come from anywhere in the body.
                self.merge(vec![start, (done.0.clone(), false)]);
                self.bind(catch_var);
                let update = self.update(catch_var);
                self.block(catch_body);
                catch_body.splice(0..0, update);
                let caught = self.path();
                self.merge(vec![done, caught]);
            }
            Stmt::Unsafe(b) => self.block(b),
            Stmt::Defer(b) | Stmt::ErrDefer(b) => {
                // It runs when the function ends, so any variable may be set.
                let start = self.path();
                let f = self.here();
                for n in &f.locals {
                    f.states.entry(n.clone()).or_insert(State::Maybe);
                }
                self.block(b);
                self.follow(start);
            }
        }
        None
    }

    fn path(&mut self) -> (States, bool) {
        let f = self.here();
        (f.states.clone(), f.dead)
    }

    fn follow(&mut self, path: (States, bool)) {
        let f = self.here();
        (f.states, f.dead) = path;
    }

    /// Continue where the paths `ends` meet.
    fn merge(&mut self, ends: Vec<(States, bool)>) {
        let dead = ends.iter().all(|(_, dead)| *dead);
        let live: Vec<&States> = ends.iter().filter(|(_, d)| dead || !d).map(|(s, _)| s).collect();
        let mut states = States::new();
        for (name, _) in live.iter().flat_map(|s| s.iter()) {
            let always = live.iter().all(|s| s.get(name) == Some(&State::Set));
            states.insert(name.clone(), if always { State::Set } else { State::Maybe });
        }
        self.follow((states, dead));
    }

    /// In the body, a name may have a value from an earlier round, if a round
    /// can assign it without reading it first.
    fn enter_loop(&mut self, body: &mut [Stmt]) {
        let bound = Bindings::of(body);
        for n in &bound.declared | &bound.assigned {
            if self.here().locals.contains(&n) && !self.here().states.contains_key(&n) && paths::can_assign(body, &n) {
                self.here().states.insert(n, State::Maybe);
            }
        }
    }

    fn leave_loop(&mut self, start: (States, bool)) {
        let mut end = self.path();
        end.1 = false;
        let dead = start.1;
        self.merge(vec![(start.0, false), end]);
        self.here().dead = dead;
    }

    // ----- expressions -----

    fn expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Ident(_) => self.read(e),
            Expr::SelfExpr if !self.has_self => {
                self.fail("undefined variable 'self'; in a method, make it the first parameter, as in `fn name(self):`".into());
            }
            Expr::Call { callee, args } => {
                if let Expr::Ident(name) = &**callee {
                    let name = name.clone();
                    self.callee(&name, callee);
                } else {
                    self.expr(callee);
                }
                args.iter_mut().for_each(|a| self.expr(a));
            }
            // `json.parse(text)`, also where `json` is a variable further down.
            Expr::Method { obj, args, .. }
                if matches!(&**obj, Expr::Ident(m) if builtins::is_module(m) && self.meaning(m) == Meaning::Global) =>
            {
                args.iter_mut().for_each(|a| self.expr(a));
            }
            // `Box[int]` names a type, unless a variable has that name.
            Expr::Index { obj, .. } if self.names_type(obj) => {}
            Expr::NamedCall { callee, args } => {
                match &mut **callee {
                    Expr::Ident(name) => {
                        if self.meaning(name) == Meaning::Unknown && !self.interactive {
                            let message = crate::dispatch::not_a_struct(name, false);
                            self.fail(message);
                        }
                    }
                    other => self.expr(other),
                }
                args.iter_mut().for_each(|(_, a)| self.expr(a));
            }
            Expr::Lambda { params, body } => {
                let line = self.line;
                self.scope(Kind::Lambda, params.iter().cloned().collect(), body);
                self.line = line;
            }
            Expr::ListComp { elem, var, iter, cond } => {
                self.expr(iter);
                let var = HashSet::from([var.clone()]);
                self.push(Kind::Comprehension, var.clone(), var);
                if let Some(c) = cond {
                    self.expr(c);
                }
                self.expr(elem);
                self.frames.pop();
            }
            _ => children(e, &mut |c| self.expr(c)),
        }
    }

    fn names_type(&self, e: &Expr) -> bool {
        let Expr::Ident(n) = e else { return false };
        (self.known.types.contains(n) || self.known.fns.contains(n)) && self.meaning(n) == Meaning::Global
    }

    fn callee(&mut self, name: &str, callee: &mut Expr) {
        let is_callable = self.callable.iter().any(|n| source_name(n) == source_name(name));
        match self.meaning(name) {
            // A builtin that the top level replaced is not meant either.
            Meaning::Global if is_callable && self.hides_top_level(name) => self.unset(name),
            Meaning::Local | Meaning::Global => {}
            // `let max = max(xs)` leaves the builtin callable.
            Meaning::Top if is_builtin_fn(name) && !is_callable => {}
            Meaning::Unknown if !self.interactive => {
                self.undefined("function", name, "no such function, method, or builtin")
            }
            Meaning::Unknown => {}
            _ => self.read(callee),
        }
    }
}
