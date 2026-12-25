//! Compound assignment to an element or a field whose right side or index runs
//! code: `q.xs[i] += f()`.
//!
//! The parser writes `target op= value` as `target = target op value`. An
//! assignment evaluates its right side first and its target last, so if `f`
//! replaces `q.xs` or `i`, that form would read one element and write another.
//! The object and the index are therefore stored in temporaries first, as in
//! Python.
//!
//! The parser only knows that this can matter, and puts a marker before such a
//! statement. This pass, which sees the whole program, removes the markers and
//! adds the temporaries that are needed. A local that no lambda assigns cannot
//! change during a call, so the usual `counts[k] += f(x)` stays as it is.
use crate::ast::*;
use crate::builtin_names::{children, parts, Part};
use crate::cabi::CLayout;
use crate::typecheck::contracts::field_check;
use std::collections::{HashMap, HashSet};

const MARKER: &str = "#compound";
/// Temporaries of the parser, which hold a target's index or object.
pub(crate) const PARSER_TEMP: &str = "#ca";

pub(crate) fn marker() -> Stmt {
    Stmt::Let {
        name: MARKER.to_string(),
        mutable: false,
        ty: Type::Unknown,
        value: Expr::Nil,
    }
}

/// Imported modules prefix the names their top level binds.
fn is_marker(s: &Stmt) -> bool {
    matches!(s, Stmt::Let { name, .. } if name.ends_with(MARKER))
}

/// Whether the statement that comes after `before` has a marker. Only
/// temporaries of the parser are in between.
pub(crate) fn is_compound(before: &[Stmt]) -> bool {
    let temp = |s: &&Stmt| matches!(s, Stmt::Let { name, .. } if name.contains(PARSER_TEMP));
    before.iter().rev().find(|s| !temp(s)).is_some_and(is_marker)
}

/// Whether evaluating `e` can run code that assigns to a variable or a field.
/// Overloaded operators are taken to be free of such effects.
pub(crate) fn runs_code(e: &Expr) -> bool {
    match e {
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Str(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Ident(_)
        | Expr::SelfExpr => false,
        Expr::Unary { expr, .. } | Expr::Cast { expr, .. } | Expr::Deref(expr) => runs_code(expr),
        Expr::Binary { lhs, rhs, .. } => runs_code(lhs) || runs_code(rhs),
        Expr::Index { obj, index } => runs_code(obj) || runs_code(index),
        Expr::Field { obj, .. } => runs_code(obj),
        _ => true,
    }
}

/// What is known about the program.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    Hosted,
    /// No managed values: structs are stored in place.
    Freestanding,
    /// Earlier submissions may hold lambdas that assign any variable.
    Repl,
}

/// Remove the markers and give each marked statement its temporaries.
pub(crate) fn expand_program(prog: &mut Program, mode: Mode) {
    let mut marked = false;
    each_block(prog, &mut |b| marked |= b.iter().any(is_marker));
    if !marked {
        return;
    }
    let mut pass = Pass {
        layout: CLayout::from_program(prog).unwrap_or_default(),
        types: HashMap::new(),
        unstable: HashSet::new(),
        temps: 0,
        managed: mode != Mode::Freestanding,
        any_name: mode == Mode::Repl,
    };
    let mut in_lambda = HashSet::new();
    each_block(prog, &mut |b| {
        for s in b {
            assigned_in_lambdas(s, false, &mut in_lambda);
        }
    });
    pass.unstable = in_lambda;
    let mut statics = HashMap::new();
    for item in prog.iter() {
        if let Item::Static { name, ty, .. } = item {
            pass.unstable.insert(name.clone());
            statics.insert(name.clone(), ty.clone());
        }
    }
    let mut function = |f: &mut FnDef| {
        pass.managed = mode != Mode::Freestanding
            && !["nogc", "gpu", "gpu_device"].iter().any(|a| f.has_attr(a));
        // Hosted code does not use the declared type of a static for access.
        pass.types = if pass.managed {
            HashMap::new()
        } else {
            statics.clone()
        };
        for p in &f.params {
            pass.types.insert(p.name.clone(), p.ty.clone());
        }
        declared_types(&mut f.body, &mut pass.types);
        pass.block(&mut f.body);
    };
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => function(f),
            Item::Struct(s) => s.methods.iter_mut().for_each(&mut function),
            _ => {}
        }
    }
    pass.managed = mode != Mode::Freestanding;
    pass.types = if pass.managed {
        HashMap::new()
    } else {
        statics
    };
    each_top_level_run(prog, &mut |b| declared_types(b, &mut pass.types));
    each_top_level_run(prog, &mut |b| pass.block(b));
}

/// Call `f` on every function body and on each run of top-level statements.
fn each_block(prog: &mut Program, f: &mut dyn FnMut(&mut Vec<Stmt>)) {
    for item in prog.iter_mut() {
        match item {
            Item::Fn(def) => nested_blocks(&mut def.body, f),
            Item::Struct(s) => {
                for m in &mut s.methods {
                    nested_blocks(&mut m.body, f);
                }
            }
            _ => {}
        }
    }
    each_top_level_run(prog, &mut |b| nested_blocks(b, f));
}

/// Call `f` on each run of consecutive top-level statements.
fn each_top_level_run(prog: &mut Program, f: &mut dyn FnMut(&mut Vec<Stmt>)) {
    let mut out = Vec::with_capacity(prog.len());
    let mut run = Vec::new();
    for item in prog.drain(..) {
        match item {
            Item::Stmt(s) => run.push(s),
            other => {
                f(&mut run);
                out.extend(run.drain(..).map(Item::Stmt));
                out.push(other);
            }
        }
    }
    f(&mut run);
    out.extend(run.drain(..).map(Item::Stmt));
    *prog = out;
}

fn blocks_of(s: &mut Stmt) -> Vec<&mut Vec<Stmt>> {
    match s {
        Stmt::If {
            then, elifs, els, ..
        } => {
            let mut out = vec![then];
            out.extend(elifs.iter_mut().map(|(_, b)| b));
            out.extend(els);
            out
        }
        Stmt::While { body, .. } | Stmt::For { body, .. } => vec![body],
        Stmt::Try {
            body, catch_body, ..
        } => vec![body, catch_body],
        Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => vec![b],
        _ => Vec::new(),
    }
}

/// Call `f` on `block` and on every block inside it, lambda bodies included.
fn nested_blocks(block: &mut Vec<Stmt>, f: &mut dyn FnMut(&mut Vec<Stmt>)) {
    f(block);
    for s in block {
        for b in blocks_of(s) {
            nested_blocks(b, f);
        }
        for part in parts(s) {
            if let Part::Expr(e) = part {
                lambda_bodies(e, &mut |b| nested_blocks(b, f));
            }
        }
    }
}

fn lambda_bodies(e: &mut Expr, f: &mut dyn FnMut(&mut Vec<Stmt>)) {
    if let Expr::Lambda { body, .. } = e {
        f(body);
    }
    children(e, &mut |c| lambda_bodies(c, f));
}

/// Collect the variables that some lambda assigns: a call may change them.
fn assigned_in_lambdas(s: &mut Stmt, in_lambda: bool, out: &mut HashSet<String>) {
    if let (
        true,
        Stmt::Assign {
            target: Expr::Ident(n),
            ..
        },
    ) = (in_lambda, &*s)
    {
        out.insert(n.clone());
    }
    for part in parts(s) {
        match part {
            Part::Expr(e) => lambda_bodies(e, &mut |b| {
                b.iter_mut().for_each(|s| assigned_in_lambdas(s, true, out));
            }),
            Part::Block(b) => b
                .iter_mut()
                .for_each(|s| assigned_in_lambdas(s, in_lambda, out)),
        }
    }
}

/// Record the types that `let` statements declare, as the engines do.
fn declared_types(block: &mut Vec<Stmt>, types: &mut HashMap<String, Type>) {
    nested_blocks(block, &mut |b| {
        for s in b {
            if let Stmt::Let {
                name, ty, value, ..
            } = s
            {
                if !matches!(ty, Type::Unknown) {
                    types.insert(name.clone(), ty.clone());
                } else if let Expr::Cast { ty, .. } = value {
                    types.insert(name.clone(), ty.clone());
                }
            }
        }
    });
}

struct Pass {
    layout: CLayout,
    /// Declared types of the variables in scope.
    types: HashMap<String, Type>,
    /// Variables that a call may assign.
    unstable: HashSet<String>,
    /// Any variable may be assigned by a call.
    any_name: bool,
    temps: usize,
    /// Objects are references, so a temporary can hold one.
    managed: bool,
}

impl Pass {
    fn block(&mut self, block: &mut Vec<Stmt>) {
        nested_blocks(block, &mut |b| {
            if b.iter().any(is_marker) {
                self.expand(b);
            }
        });
    }

    fn expand(&mut self, block: &mut Vec<Stmt>) {
        let mut out = Vec::with_capacity(block.len() + 2);
        let mut start = None;
        for mut s in block.drain(..) {
            if is_marker(&s) {
                start = Some(out.len());
                continue;
            }
            if let (Some(at), Stmt::Assign { target, value }) = (start, &mut s) {
                start = None;
                self.assignment(at, &mut out, target, value);
            }
            out.push(s);
        }
        *block = out;
    }

    /// `out[at..]` holds the parser's temporaries for this statement.
    fn assignment(&mut self, at: usize, out: &mut Vec<Stmt>, target: &mut Expr, value: &mut Expr) {
        let typed = !matches!(
            crate::cabi::resolve_access(target, &self.layout, &self.types),
            Ok(None)
        );
        if typed {
            // Raw memory: the address is worked out again for the store, from
            // the same pointer and the same indexes.
            self.stable_names(target, out);
        } else if let Expr::Field { obj, .. } | Expr::Index { obj, .. } = target {
            self.objects_before_indexes(obj, at, out);
            if self.needs_temp(obj) {
                let early = !mentions_parser_temp(obj);
                let pos = if early { at } else { out.len() };
                self.bind(obj, out, pos);
            }
            if let Expr::Index { index, .. } = target {
                if self.needs_temp(index) {
                    let pos = out.len();
                    self.bind(index, out, pos);
                }
            }
        }
        // A check of the stored value looks at the same struct.
        let value = match (field_check(value), &*target) {
            (Some(args), Expr::Field { obj, .. }) => {
                args[1] = (**obj).clone();
                &mut args[0]
            }
            (Some(args), _) => &mut args[0],
            (None, _) => value,
        };
        if let Expr::Binary { lhs, .. } = value {
            **lhs = target.clone();
        }
    }

    /// In `q.rows[f()].n += 1`, `q.rows` is read before `f` runs.
    fn objects_before_indexes(&mut self, e: &mut Expr, at: usize, out: &mut Vec<Stmt>) {
        match e {
            Expr::Field { obj, .. } => self.objects_before_indexes(obj, at, out),
            Expr::Index { obj, index } => {
                self.objects_before_indexes(obj, at, out);
                let Expr::Ident(temp) = &**index else { return };
                let of_index = |s: &Stmt| matches!(s, Stmt::Let { name, value, .. } if name == temp && runs_code(value));
                let Some(pos) = out.iter().skip(at).position(of_index) else { return };
                if self.needs_temp(obj) {
                    self.bind(obj, out, at + pos);
                }
            }
            _ => {}
        }
    }

    fn may_change(&self, name: &str) -> bool {
        (self.any_name && !name.starts_with('#')) || self.unstable.contains(name)
    }

    fn needs_temp(&self, e: &Expr) -> bool {
        match e {
            Expr::Ident(n) => self.may_change(n),
            Expr::Field { .. } | Expr::Index { .. } => self.managed && !self.may_be_a_value(e),
            _ => false,
        }
    }

    /// Whether `e` may name a struct stored inside another one, which a
    /// temporary would copy.
    fn may_be_a_value(&self, e: &Expr) -> bool {
        match e {
            Expr::Field { obj, name } => {
                self.layout.structs.values().any(|s| {
                    s.fields
                        .iter()
                        .chain(&s.promoted_fields)
                        .any(|f| f.name == *name)
                }) || self.may_be_a_value(obj)
            }
            Expr::Index { obj, .. } => self.may_be_a_value(obj),
            _ => false,
        }
    }

    fn stable_names(&mut self, e: &mut Expr, out: &mut Vec<Stmt>) {
        match e {
            Expr::Ident(n) if self.may_change(n) => {
                let pos = out.len();
                self.bind(e, out, pos);
            }
            Expr::Field { obj, .. } | Expr::Deref(obj) => self.stable_names(obj, out),
            Expr::Index { obj, index } => {
                self.stable_names(obj, out);
                self.stable_names(index, out);
            }
            _ => {}
        }
    }

    /// Store `e` in a temporary, inserted at `pos`, and use that instead.
    fn bind(&mut self, e: &mut Expr, out: &mut Vec<Stmt>, pos: usize) {
        let name = format!("#co{}", self.temps);
        self.temps += 1;
        let ty = match e {
            // Pointer arithmetic and native code need the declared type.
            Expr::Ident(n) => match self.types.get(n) {
                Some(ty) if !self.managed || matches!(ty, Type::Ptr(_)) => ty.clone(),
                _ => Type::Unknown,
            },
            _ => Type::Unknown,
        };
        if !matches!(ty, Type::Unknown) {
            self.types.insert(name.clone(), ty.clone());
        }
        let value = std::mem::replace(e, Expr::Ident(name.clone()));
        out.insert(
            pos,
            Stmt::Let {
                name,
                mutable: false,
                ty,
                value,
            },
        );
    }
}

pub(crate) fn mentions_parser_temp(e: &Expr) -> bool {
    match e {
        Expr::Ident(n) => n.contains(PARSER_TEMP),
        Expr::Field { obj, .. } | Expr::Deref(obj) => mentions_parser_temp(obj),
        Expr::Index { obj, index } => mentions_parser_temp(obj) || mentions_parser_temp(index),
        _ => false,
    }
}
