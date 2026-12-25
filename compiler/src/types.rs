//! Whole-program type analysis proving which variables, params, and returns
//! stay pure i64, f64, or list-of-f64, letting backends pick unboxed reps.
//! Soundness: facts start assumed-true and the greatest fixpoint only ever
//! REMOVES them, so a conservative "no" is safe but a wrong "yes" is not. A bogus
//! float-list verdict is worst: a backend would read boxed values as raw f64 bits.

use crate::ast::{BinOp, Expr, FStrPart, Item, Program, Stmt, Type, UnOp};
use std::collections::{HashMap, HashSet};

mod fields;
mod values;
mod binders;
mod lists;
mod escapes;
use fields::*;
pub use values::*;
use binders::*;
pub(crate) use binders::binders_stmts;
use lists::*;
use escapes::*;

#[derive(Default)]
pub struct IntInfo {
    pub int_vars: HashMap<String, HashSet<String>>,

    pub int_ret: HashSet<String>,

    pub float_vars: HashMap<String, HashSet<String>>,

    pub float_ret: HashSet<String>,

    pub flvars: HashMap<String, HashSet<String>>,

    pub flret: HashSet<String>,

    pub ilvars: HashMap<String, HashSet<String>>,

    pub ilret: HashSet<String>,

    /// Struct field names whose every value is a float: each struct that
    /// declares the field types it `f64`, and every write to it (constructor
    /// argument or `x.f = v`) is provably a float. Reading `x.f` therefore
    /// yields a float or raises (when `x` is not a struct with field `f`).
    pub float_fields: HashSet<String>,

    /// Struct and enum names: `S.f` on one of these is a static member, not a
    /// field read.
    pub type_names: HashSet<String>,
}

impl IntInfo {
    pub fn is_ivar(&self, func: &str, name: &str) -> bool {
        self.int_vars.get(func).is_some_and(|s| s.contains(name))
    }
    pub fn is_fvar(&self, func: &str, name: &str) -> bool {
        self.float_vars.get(func).is_some_and(|s| s.contains(name))
    }
    pub fn is_flist(&self, func: &str, name: &str) -> bool {
        self.flvars.get(func).is_some_and(|s| s.contains(name))
    }
    pub fn is_ilist(&self, func: &str, name: &str) -> bool {
        self.ilvars.get(func).is_some_and(|s| s.contains(name))
    }
    /// `obj.name` reads a proven float field (see `float_fields`).
    pub fn is_float_field_read(&self, obj: &Expr, name: &str) -> bool {
        self.float_fields.contains(name) && !names_static_scope(obj, &self.type_names)
    }
}

/// `X` in `X.f` names a builtin module or a type, so `X.f` is not a read of
/// a struct value's field.
fn names_static_scope(obj: &Expr, type_names: &HashSet<String>) -> bool {
    matches!(obj, Expr::Ident(n) if type_names.contains(n) || crate::builtins::is_module(n))
}

struct FnView<'a> {
    name: String,
    params: Vec<String>,
    param_tys: Vec<Type>,
    ret: Type,
    body: &'a [Stmt],
    statics: &'a HashMap<String, DeclNum>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeclNum {
    Int,
    Float,
    Other,
    Any,
}

fn decl_num(ty: &Type) -> DeclNum {
    match ty {
        Type::Named(t) if t == "i64" || t == "int" => DeclNum::Int,
        Type::Named(t) if t == "f64" || t == "float" => DeclNum::Float,
        Type::Unknown | Type::Dynamic => DeclNum::Any,
        // str/bool/struct/nil and any other named type are not numeric. Do not
        // let an optimistic proof put them in a raw numeric slot.
        _ => DeclNum::Other,
    }
}

fn note_decl(map: &mut HashMap<String, DeclNum>, name: &str, n: DeclNum) {
    match map.get(name).copied() {
        None => {
            map.insert(name.to_string(), n);
        }
        Some(old) if old == n => {}
        Some(DeclNum::Any) => {
            map.insert(name.to_string(), n);
        }
        Some(_) if n == DeclNum::Any => {}
        // Conflicting declarations in different blocks: stay conservative and
        // let the normal fixpoint decide, but never seed a raw numeric slot.
        Some(_) => {
            map.insert(name.to_string(), DeclNum::Other);
        }
    }
}

fn collect_decl_types(body: &[Stmt], out: &mut HashMap<String, DeclNum>) {
    for st in body {
        match st {
            Stmt::Let { name, ty, .. } => note_decl(out, name, decl_num(ty)),
            Stmt::If {
                then, elifs, els, ..
            } => {
                collect_decl_types(then, out);
                for (_, b) in elifs {
                    collect_decl_types(b, out);
                }
                if let Some(b) = els {
                    collect_decl_types(b, out);
                }
            }
            Stmt::While { body, .. } => collect_decl_types(body, out),
            Stmt::For { body, .. } => collect_decl_types(body, out),
            Stmt::Try {
                body, catch_body, ..
            } => {
                collect_decl_types(body, out);
                collect_decl_types(catch_body, out);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                collect_decl_types(body, out)
            }
            _ => {}
        }
    }
}

/// The statics. Every function can change one, so what a single function assigns
/// says nothing about its type, and one without a number type is no number.
fn static_types(prog: &Program) -> HashMap<String, DeclNum> {
    let of = |ty| match decl_num(ty) {
        DeclNum::Any => DeclNum::Other,
        number => number,
    };
    prog.iter()
        .filter_map(|item| match item {
            Item::Static { name, ty, .. } => Some((name.clone(), of(ty))),
            _ => None,
        })
        .collect()
}

fn seed_numeric(f: &FnView, mode: DeclNum) -> HashSet<String> {
    let mut vars = HashSet::new();
    let mut decls: HashMap<String, DeclNum> = HashMap::new();
    for (name, ty) in f.params.iter().zip(f.param_tys.iter()) {
        let n = decl_num(ty);
        note_decl(&mut decls, name, n);
        if n == DeclNum::Any || n == mode {
            vars.insert(name.clone());
        }
    }
    seed_vars(f.body, &mut vars);
    collect_decl_types(f.body, &mut decls);
    vars.retain(|v| match decls.get(v).or(f.statics.get(v)).copied().unwrap_or(DeclNum::Any) {
        DeclNum::Any => true,
        n => n == mode,
    });
    vars
}

fn ret_allows(ty: &Type, mode: DeclNum) -> bool {
    match decl_num(ty) {
        DeclNum::Any => true,
        n => n == mode,
    }
}

struct CallSite<'a> {
    callee: String,
    caller: String,
    args: Vec<&'a Expr>,
}

struct TypeEnv<'a> {
    fns: &'a HashSet<String>,
    cabi: Option<&'a crate::cabi::CLayout>,
    ptr_vars: &'a HashMap<String, HashMap<String, Type>>,
    /// Field names still assumed float (`IntInfo::float_fields`); the float
    /// fixpoint only removes names from it.
    ffields: std::cell::RefCell<HashSet<String>>,
    type_names: HashSet<String>,
    /// No binding anywhere in the program is named `math` / `float` /
    /// `int`, so `math.f(...)` is always the builtin module and `float(x)` /
    /// `int(x)` always the builtin conversion, on both native backends.
    math_free: bool,
    float_free: bool,
    int_free: bool,
}

fn collect_ptr_vars(f: &FnView) -> HashMap<String, Type> {
    let mut map: HashMap<String, Option<Type>> = HashMap::new();
    let mut note = |name: &str, ty: &Type| {
        let want = if matches!(ty, Type::Ptr(_)) {
            Some(ty.clone())
        } else {
            None
        };
        match map.get(name) {
            None => {
                map.insert(name.to_string(), want);
            }
            Some(Some(prev)) if want.as_ref() == Some(prev) => {}
            _ => {
                map.insert(name.to_string(), None);
            }
        }
    };
    for (name, ty) in f.params.iter().zip(f.param_tys.iter()) {
        note(name, ty);
    }
    fn walk(body: &[Stmt], note: &mut dyn FnMut(&str, &Type)) {
        for st in body {
            match st {
                Stmt::Let { name, ty, .. } => note(name, ty),
                Stmt::If {
                    then, elifs, els, ..
                } => {
                    walk(then, note);
                    for (_, b) in elifs {
                        walk(b, note);
                    }
                    if let Some(b) = els {
                        walk(b, note);
                    }
                }
                Stmt::While { body, .. }
                | Stmt::Unsafe(body)
                | Stmt::Defer(body)
                | Stmt::ErrDefer(body) => walk(body, note),
                Stmt::For { var, body, .. } => {
                    note(var, &Type::Unknown);
                    walk(body, note);
                }
                Stmt::Try {
                    catch_var,
                    body,
                    catch_body,
                } => {
                    note(catch_var, &Type::Unknown);
                    walk(body, note);
                    walk(catch_body, note);
                }
                _ => {}
            }
        }
    }
    walk(f.body, &mut note);
    map.into_iter()
        .filter_map(|(k, v)| v.map(|t| (k, t)))
        .collect()
}

pub fn analyze(prog: &Program) -> IntInfo {
    let static_types = static_types(prog);
    let mut fns: Vec<FnView> = Vec::new();
    // A static is set by a top-level assignment. The functions that its value
    // names or calls are used there as in any other statement.
    let statics: Vec<Stmt> = prog
        .iter()
        .filter_map(|item| match item {
            Item::Static { name, value, .. } => Some(Stmt::Assign {
                target: Expr::Ident(name.clone()),
                value: value.clone(),
            }),
            _ => None,
        })
        .collect();
    let mut top_stmts: Vec<&Stmt> = statics.iter().collect();
    for item in prog {
        if let Item::Fn(f) = item {
            fns.push(FnView {
                name: f.name.clone(),
                params: f.params.iter().map(|p| p.name.clone()).collect(),
                param_tys: f.params.iter().map(|p| p.ty.clone()).collect(),
                ret: f.ret.clone(),
                body: &f.body,
                statics: &static_types,
            });
        } else if let Item::Stmt(s) = item {
            top_stmts.push(s);
        }
    }
    let fn_names: HashSet<String> = fns.iter().map(|f| f.name.clone()).collect();
    let cabi = crate::cabi::CLayout::from_program(prog).ok();
    let mut fn_var_types: HashMap<String, HashMap<String, Type>> = HashMap::new();
    for f in &fns {
        fn_var_types.insert(f.name.clone(), collect_ptr_vars(f));
    }
    let mut type_names: HashSet<String> = HashSet::new();
    let mut struct_defs: HashMap<&str, &crate::ast::StructDef> = HashMap::new();
    for item in prog {
        match item {
            Item::Struct(s) => {
                type_names.insert(s.name.clone());
                struct_defs.insert(s.name.as_str(), s);
            }
            Item::Enum(e) => {
                type_names.insert(e.name.clone());
            }
            _ => {}
        }
    }
    let field_writes = collect_field_writes(prog, &struct_defs);
    let binders = program_binders(prog);
    let env = TypeEnv {
        fns: &fn_names,
        cabi: cabi.as_ref(),
        ptr_vars: &fn_var_types,
        ffields: std::cell::RefCell::new(float_field_seed(prog)),
        type_names,
        math_free: !binders.contains("math"),
        float_free: !binders.contains("float"),
        int_free: !binders.contains("int"),
    };

    // Seed optimistically: assume every param and assigned var is int, then let
    // the fixpoint below remove any that can be disproven.
    let mut int_vars: HashMap<String, HashSet<String>> = HashMap::new();
    for f in &fns {
        int_vars.insert(f.name.clone(), seed_numeric(f, DeclNum::Int));
    }

    // Functions reached via a struct method: method dispatch can pass any boxed
    // value, so their typed-param assumption is unsound and we drop it below.
    let mut method_reached: HashSet<String> = HashSet::new();
    for item in prog {
        if let Item::Struct(s) = item {
            for m in &s.methods {
                fn_refs(&m.body, &fn_names, &mut method_reached);
            }
        }
    }

    let mut int_ret: HashSet<String> = fns
        .iter()
        .filter(|f| ret_allows(&f.ret, DeclNum::Int))
        .map(|f| f.name.clone())
        .collect();

    // Same hazard for escaped functions (used as values/closures): an unseen
    // caller may pass non-int args, so their params lose the int guarantee.
    let escaped = escaped_fns(&fns, &top_stmts, &fn_names);
    for fname in escaped.iter().chain(method_reached.iter()) {
        if let Some(set) = int_vars.get_mut(fname) {
            if let Some(f) = fns.iter().find(|f| &f.name == fname) {
                for p in &f.params {
                    set.remove(p);
                }
            }
        }
    }

    let mut calls: Vec<CallSite> = Vec::new();
    for f in &fns {
        collect_calls(f.body, &f.name, &mut calls);
    }
    for st in &top_stmts {
        collect_calls(std::slice::from_ref(*st), "<top>", &mut calls);
    }
    let params_of: HashMap<&str, &Vec<String>> =
        fns.iter().map(|f| (f.name.as_str(), &f.params)).collect();

    // Int-list candidates co-evolve WITH scalar-int below: an index into a proven
    // int-list (a[i]) is itself an int feeding scalar-int facts. Both are greatest
    // fixpoints (seed optimistic, only ever remove), so a shared loop converges
    // soundly. Seeded here so the first round can see them.
    let mut ilvars: HashMap<String, HashSet<String>> = HashMap::new();
    for f in &fns {
        ilvars.insert(f.name.clone(), seed_numeric(f, DeclNum::Int));
    }
    for fname in escaped.iter().chain(method_reached.iter()) {
        if let Some(set) = ilvars.get_mut(fname) {
            if let Some(f) = fns.iter().find(|f| &f.name == fname) {
                for p in &f.params {
                    set.remove(p);
                }
            }
        }
    }
    let mut ilret: HashSet<String> = fns
        .iter()
        .filter(|f| ret_allows(&f.ret, DeclNum::Int))
        .map(|f| f.name.clone())
        .collect();
    // Shared per-function use facts (bad_use / pushes / index_stores). Element-type
    // agnostic, so int-list and float-list both read them.
    let mut ilist_facts: HashMap<String, FlistFacts> = HashMap::new();
    for f in &fns {
        ilist_facts.insert(f.name.clone(), flist_collect(f.body));
    }

    // Int fixpoint: shrink until nothing changes. Snapshots taken at the top so
    // every test reads a consistent state within the round.
    loop {
        let mut changed = false;
        let vsnap = int_vars.clone();
        let rsnap = int_ret.clone();
        let ilsnap = ilvars.clone();

        for f in &fns {
            let mut assigns: Vec<(String, ValSrc)> = Vec::new();
            assignments(f.body, &mut assigns);
            let cur = int_vars.get_mut(&f.name).unwrap();
            // A var stays int only if EVERY assignment to it is provably int.
            let drop: Vec<String> = cur
                .iter()
                .filter(|v| {
                    !assigns
                        .iter()
                        .filter(|(name, _)| &name == v)
                        .all(|(_, src)| val_int(src, &f.name, &vsnap, &rsnap, &ilsnap, &env))
                })
                .cloned()
                .collect();
            for v in drop {
                cur.remove(&v);
                changed = true;
            }
        }

        // Interprocedural: a callee param can only stay int if every call passes
        // a provably int argument. Drop the param at the callee on any bad arg.
        for cs in &calls {
            let Some(params) = params_of.get(cs.callee.as_str()) else {
                continue;
            };
            for (k, pname) in params.iter().enumerate() {
                if !int_vars
                    .get(&cs.callee)
                    .map(|s| s.contains(pname))
                    .unwrap_or(false)
                {
                    continue;
                }
                let arg_ok = cs
                    .args
                    .get(k)
                    .map(|a| is_iexpr(a, &cs.caller, &vsnap, &rsnap, &ilsnap, &env))
                    .unwrap_or(false);
                if !arg_ok {
                    int_vars.get_mut(&cs.callee).unwrap().remove(pname);
                    changed = true;
                }
            }
        }

        // Int-list verdict, co-evolving here. A var keeps it only if it never escapes
        // (bad_use) and every write (assign/push/index-store) is provably int. Reads
        // via a[i] feed scalar-int above through ilsnap, closing the cycle. A wrong
        // "yes" lets the backend read boxed words as raw i64, as unsound as float-list.
        for f in &fns {
            let facts = ilist_facts.get(&f.name).unwrap();
            let mut assigns: Vec<(String, ValSrc)> = Vec::new();
            assignments(f.body, &mut assigns);
            let cur = ilvars.get(&f.name).unwrap().clone();
            let mut to_drop: Vec<String> = Vec::new();
            for v in &cur {
                if facts.bad_use.contains(v) {
                    to_drop.push(v.clone());
                    continue;
                }
                let assigns_ok = assigns
                    .iter()
                    .filter(|(name, _)| name == v)
                    .all(|(_, src)| match src {
                        ValSrc::Expr(e) => ilist_ok(e, &f.name, &vsnap, &rsnap, &ilsnap, &env),
                        // A `for x in lo..hi` loop var is an int scalar, not a
                        // list: IntRange builds the loop variable, never the list.
                        ValSrc::IntRange | ValSrc::NonInt => false,
                    });
                if !assigns_ok {
                    to_drop.push(v.clone());
                    continue;
                }
                let pushes_ok = facts
                    .pushes
                    .iter()
                    .filter(|(name, _)| name == v)
                    .all(|(_, arg)| is_iexpr(arg, &f.name, &vsnap, &rsnap, &ilsnap, &env));
                if !pushes_ok {
                    to_drop.push(v.clone());
                    continue;
                }
                let stores_ok = facts
                    .index_stores
                    .iter()
                    .filter(|(name, _)| name == v)
                    .all(|(_, val)| is_iexpr(val, &f.name, &vsnap, &rsnap, &ilsnap, &env));
                if !stores_ok {
                    to_drop.push(v.clone());
                    continue;
                }
            }
            if !to_drop.is_empty() {
                let m = ilvars.get_mut(&f.name).unwrap();
                for v in to_drop {
                    m.remove(&v);
                    changed = true;
                }
            }
        }

        for cs in &calls {
            let Some(params) = params_of.get(cs.callee.as_str()) else {
                continue;
            };
            for (k, pname) in params.iter().enumerate() {
                if !ilvars
                    .get(&cs.callee)
                    .map(|s| s.contains(pname))
                    .unwrap_or(false)
                {
                    continue;
                }
                let arg_ok = cs
                    .args
                    .get(k)
                    .map(|a| ilist_val(a, &cs.caller, &ilsnap, &ilret, &fn_names))
                    .unwrap_or(false);
                if !arg_ok {
                    ilvars.get_mut(&cs.callee).unwrap().remove(pname);
                    changed = true;
                }
            }
        }

        for f in &fns {
            if ilret.contains(&f.name)
                && !returns_ilist(f.body, &f.name, &ilvars, &ilret, &fn_names)
            {
                ilret.remove(&f.name);
                changed = true;
            }
        }

        for f in &fns {
            if int_ret.contains(&f.name)
                && !all_iret(f.body, &f.name, &vsnap, &rsnap, &ilsnap, &env)
            {
                int_ret.remove(&f.name);
                changed = true;
            }
        }

        if !changed {
            break;
        }
    }

    // Float analysis mirrors the int one. A var already proven int cannot also be
    // float, so exclude the int set from the float seed to keep the domains disjoint.
    let mut float_vars: HashMap<String, HashSet<String>> = HashMap::new();
    for f in &fns {
        // Declared types separate the domains, but an *inferred* int (an untyped
        // local used only in int contexts) can still appear in the optimistic
        // float seed. Keep the domains disjoint: a backend must never see one
        // name as both raw i64 and raw f64.
        let mut vars = seed_numeric(f, DeclNum::Float);
        if let Some(iv) = int_vars.get(&f.name) {
            vars.retain(|v| !iv.contains(v));
        }
        float_vars.insert(f.name.clone(), vars);
    }
    for fname in escaped.iter().chain(method_reached.iter()) {
        if let Some(set) = float_vars.get_mut(fname) {
            if let Some(f) = fns.iter().find(|f| &f.name == fname) {
                for p in &f.params {
                    set.remove(p);
                }
            }
        }
    }
    let mut float_ret: HashSet<String> = fns
        .iter()
        .filter(|f| ret_allows(&f.ret, DeclNum::Float))
        .map(|f| f.name.clone())
        .collect();

    let mut flvars: HashMap<String, HashSet<String>> = HashMap::new();
    for f in &fns {
        flvars.insert(f.name.clone(), seed_numeric(f, DeclNum::Float));
    }

    for fname in escaped.iter().chain(method_reached.iter()) {
        if let Some(set) = flvars.get_mut(fname) {
            if let Some(f) = fns.iter().find(|f| &f.name == fname) {
                for p in &f.params {
                    set.remove(p);
                }
            }
        }
    }
    let mut flret: HashSet<String> = fns
        .iter()
        .filter(|f| ret_allows(&f.ret, DeclNum::Float))
        .map(|f| f.name.clone())
        .collect();

    // Per-function float-list facts (any unsafe use, every push arg, every
    // indexed-store value). Drives the float-list verdict below.
    let mut flist_facts: HashMap<String, FlistFacts> = HashMap::new();
    for f in &fns {
        flist_facts.insert(f.name.clone(), flist_collect(f.body));
    }

    loop {
        let mut changed = false;
        let vsnap = float_vars.clone();
        let rsnap = float_ret.clone();
        let lsnap = flvars.clone();

        for f in &fns {
            let mut assigns: Vec<(String, ValSrc)> = Vec::new();
            assignments(f.body, &mut assigns);
            let cur = float_vars.get_mut(&f.name).unwrap();
            let drop: Vec<String> = cur
                .iter()
                .filter(|v| {
                    !assigns
                        .iter()
                        .filter(|(name, _)| &name == v)
                        .all(|(_, src)| val_float(src, &f.name, &vsnap, &rsnap, &lsnap, &env))
                })
                .cloned()
                .collect();
            for v in drop {
                cur.remove(&v);
                changed = true;
            }
        }

        for cs in &calls {
            let Some(params) = params_of.get(cs.callee.as_str()) else {
                continue;
            };
            for (k, pname) in params.iter().enumerate() {
                if !float_vars
                    .get(&cs.callee)
                    .map(|s| s.contains(pname))
                    .unwrap_or(false)
                {
                    continue;
                }
                let arg_ok = cs
                    .args
                    .get(k)
                    .map(|a| is_fexpr(a, &cs.caller, &vsnap, &rsnap, &lsnap, &env))
                    .unwrap_or(false);
                if !arg_ok {
                    float_vars.get_mut(&cs.callee).unwrap().remove(pname);
                    changed = true;
                }
            }
        }

        for f in &fns {
            if float_ret.contains(&f.name)
                && !all_fret(f.body, &f.name, &vsnap, &rsnap, &lsnap, &env)
            {
                float_ret.remove(&f.name);
                changed = true;
            }
        }

        // Float-list is the strict one: a var keeps the verdict only if it never
        // leaks a non-float element and every write (assign, push, indexed store)
        // is provably a float. A wrong "yes" lets a backend read boxed values as
        // raw f64 bits.
        for f in &fns {
            let facts = flist_facts.get(&f.name).unwrap();
            let mut assigns: Vec<(String, ValSrc)> = Vec::new();
            assignments(f.body, &mut assigns);
            let cur = flvars.get(&f.name).unwrap().clone();
            let mut to_drop: Vec<String> = Vec::new();
            for v in &cur {
                // Any non-allowlisted use (escape, mixed op, etc.) disqualifies it.
                if facts.bad_use.contains(v) {
                    to_drop.push(v.clone());
                    continue;
                }

                let assigns_ok = assigns
                    .iter()
                    .filter(|(name, _)| name == v)
                    .all(|(_, src)| match src {
                        ValSrc::Expr(e) => flist_ok(e, &f.name, &vsnap, &rsnap, &lsnap, &env),

                        ValSrc::IntRange | ValSrc::NonInt => false,
                    });
                if !assigns_ok {
                    to_drop.push(v.clone());
                    continue;
                }

                let pushes_ok = facts
                    .pushes
                    .iter()
                    .filter(|(name, _)| name == v)
                    .all(|(_, arg)| is_fexpr(arg, &f.name, &vsnap, &rsnap, &lsnap, &env));
                if !pushes_ok {
                    to_drop.push(v.clone());
                    continue;
                }

                let stores_ok = facts
                    .index_stores
                    .iter()
                    .filter(|(name, _)| name == v)
                    .all(|(_, val)| is_fexpr(val, &f.name, &vsnap, &rsnap, &lsnap, &env));
                if !stores_ok {
                    to_drop.push(v.clone());
                    continue;
                }
            }
            if !to_drop.is_empty() {
                let m = flvars.get_mut(&f.name).unwrap();
                for v in to_drop {
                    m.remove(&v);
                    changed = true;
                }
            }
        }

        for cs in &calls {
            let Some(params) = params_of.get(cs.callee.as_str()) else {
                continue;
            };
            for (k, pname) in params.iter().enumerate() {
                if !flvars
                    .get(&cs.callee)
                    .map(|s| s.contains(pname))
                    .unwrap_or(false)
                {
                    continue;
                }
                let arg_ok = cs
                    .args
                    .get(k)
                    .map(|a| flist_val(a, &cs.caller, &lsnap, &flret, &fn_names))
                    .unwrap_or(false);
                if !arg_ok {
                    flvars.get_mut(&cs.callee).unwrap().remove(pname);
                    changed = true;
                }
            }
        }

        for f in &fns {
            if flret.contains(&f.name)
                && !returns_flist(f.body, &f.name, &flvars, &flret, &fn_names)
            {
                flret.remove(&f.name);
                changed = true;
            }
        }

        // A field stays float only if every write to it stores a float.
        let mut bad_fields: Vec<String> = Vec::new();
        for w in &field_writes {
            if !env.ffields.borrow().contains(&w.field) || bad_fields.contains(&w.field) {
                continue;
            }
            let ok = w
                .value
                .is_some_and(|v| is_fexpr(v, &w.func, &vsnap, &rsnap, &lsnap, &env));
            if !ok {
                bad_fields.push(w.field.clone());
            }
        }
        if !bad_fields.is_empty() {
            let mut ff = env.ffields.borrow_mut();
            for f in bad_fields {
                ff.remove(&f);
            }
            changed = true;
        }

        if !changed {
            break;
        }
    }

    // An int-LIST var is not a scalar int, yet the int fixpoint may leave a
    // never-assigned list param in int_vars (params seed optimistically; only
    // assignments disqualify). Strip them so codegen does not treat the list
    // handle as a raw scalar when loading it for a[i].
    for (fname, lvars) in &ilvars {
        if let Some(ivars) = int_vars.get_mut(fname) {
            for v in lvars {
                ivars.remove(v);
            }
        }
    }

    let float_fields = env.ffields.take();
    let type_names = env.type_names.clone();
    IntInfo {
        int_vars,
        int_ret,
        float_vars,
        float_ret,
        flvars,
        flret,
        ilvars,
        ilret,
        float_fields,
        type_names,
    }
}

/// Function context for code whose locals the analysis does not track
/// (methods, top-level statements, comprehension bodies, lambdas): no
/// identifier there is assumed float.
const UNTRACKED: &str = "\u{0}untracked";

fn all_fret(
    body: &[Stmt],
    func: &str,
    vars: &HashMap<String, HashSet<String>>,
    ret: &HashSet<String>,
    flist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    let mut any = false;
    let mut ok = true;
    walk_returns(body, &mut |e: &Option<Expr>| {
        any = true;
        match e {
            Some(val) => {
                if !is_fexpr(val, func, vars, ret, flist, env) {
                    ok = false;
                }
            }
            None => ok = false,
        }
    });
    ok && any && matches!(body.last(), Some(Stmt::Return(_)))
}

fn walk_returns(body: &[Stmt], f: &mut dyn FnMut(&Option<Expr>)) {
    for st in body {
        match st {
            Stmt::Return(e) => f(e),
            Stmt::If {
                then, elifs, els, ..
            } => {
                walk_returns(then, f);
                for (_, b) in elifs {
                    walk_returns(b, f);
                }
                if let Some(b) = els {
                    walk_returns(b, f);
                }
            }
            Stmt::While { body, .. }
            | Stmt::For { body, .. }
            | Stmt::Unsafe(body)
            | Stmt::Defer(body)
            | Stmt::ErrDefer(body) => walk_returns(body, f),
            Stmt::Try {
                body, catch_body, ..
            } => {
                walk_returns(body, f);
                walk_returns(catch_body, f);
            }
            _ => {}
        }
    }
}

fn seed_vars(body: &[Stmt], out: &mut HashSet<String>) {
    for st in body {
        match st {
            Stmt::Let { name, .. } => {
                out.insert(name.clone());
            }
            Stmt::Assign {
                target: Expr::Ident(n),
                ..
            } => {
                out.insert(n.clone());
            }
            Stmt::If {
                then, elifs, els, ..
            } => {
                seed_vars(then, out);
                for (_, b) in elifs {
                    seed_vars(b, out);
                }
                if let Some(b) = els {
                    seed_vars(b, out);
                }
            }
            Stmt::While { body, .. }
            | Stmt::Unsafe(body)
            | Stmt::Defer(body)
            | Stmt::ErrDefer(body) => seed_vars(body, out),
            Stmt::For { var, body, .. } => {
                out.insert(var.clone());
                seed_vars(body, out);
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                seed_vars(body, out);
                out.insert(catch_var.clone());
                seed_vars(catch_body, out);
            }
            _ => {}
        }
    }
}

fn assignments<'a>(body: &'a [Stmt], out: &mut Vec<(String, ValSrc<'a>)>) {
    for st in body {
        match st {
            Stmt::Let { name, value, .. } => out.push((name.clone(), ValSrc::Expr(value))),
            Stmt::Assign {
                target: Expr::Ident(n),
                value,
            } => out.push((n.clone(), ValSrc::Expr(value))),
            Stmt::If {
                then, elifs, els, ..
            } => {
                assignments(then, out);
                for (_, b) in elifs {
                    assignments(b, out);
                }
                if let Some(b) = els {
                    assignments(b, out);
                }
            }
            Stmt::While { body, .. }
            | Stmt::Unsafe(body)
            | Stmt::Defer(body)
            | Stmt::ErrDefer(body) => assignments(body, out),
            Stmt::For { var, iter, body } => {
                let int_elems = matches!(iter, Expr::Range { .. })
                    || matches!(iter, Expr::Call { callee, .. }
                        if matches!(&**callee, Expr::Ident(n) if n == "range"));
                out.push((
                    var.clone(),
                    if int_elems {
                        ValSrc::IntRange
                    } else {
                        ValSrc::NonInt
                    },
                ));
                assignments(body, out);
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                assignments(body, out);

                out.push((catch_var.clone(), ValSrc::NonInt));
                assignments(catch_body, out);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::analyze;

    fn info(src: &str) -> super::IntInfo {
        let prog = crate::parse_program(src).expect("parse");
        analyze(&prog)
    }

    const BODY: &str = "struct B:\n    x: f64\n    m: f64\n";

    #[test]
    fn float_field_needs_float_writes_everywhere() {
        let i = info(&format!(
            "{BODY}fn step(b: B, dt: f64):\n    b.x += dt * b.m\nfn main():\n    let b = B(0.5, 2.0)\n    step(b, 0.1)\n    print(b.x)\n"
        ));
        assert!(i.float_fields.contains("x") && i.float_fields.contains("m"));

        let i = info(&format!("{BODY}fn main():\n    let b = B(1, 2.0)\n    print(b.x)\n"));
        assert!(!i.float_fields.contains("x"), "an int constructor argument");
        assert!(i.float_fields.contains("m"));

        let i = info(&format!("{BODY}fn main():\n    let b = B(m: 2.0)\n    print(b.x)\n"));
        assert!(!i.float_fields.contains("x"), "an omitted field starts as nil");

        let i = info(&format!(
            "{BODY}fn main():\n    let b = B(1.0, 2.0)\n    b.x = \"s\"\n    print(b.x)\n"
        ));
        assert!(!i.float_fields.contains("x"), "a string assignment");

        let i = info(&format!(
            "{BODY}struct C:\n    x: int\nfn main():\n    let b = B(1.0, 2.0)\n    print(b.x)\n"
        ));
        assert!(!i.float_fields.contains("x"), "another struct declares x as int");
    }

    #[test]
    fn float_field_writes_inside_comprehensions_and_methods_count() {
        let i = info(&format!(
            "{BODY}fn main():\n    let xs = [B(k, 1.0) for k in [1, 2]]\n    print(xs[0].x)\n"
        ));
        assert!(!i.float_fields.contains("x"), "comprehension constructor argument");

        let i = info(
            "struct B:\n    x: f64\nimpl B:\n    fn reset(self, v):\n        self.x = v\nfn main():\n    let b = B(1.0)\n    b.reset(1)\n    print(b.x)\n",
        );
        assert!(!i.float_fields.contains("x"), "method writes are not proven float");
    }

    #[test]
    fn math_calls_are_floats_unless_math_is_rebound() {
        let i = info("import math\nfn main():\n    let r = math.sqrt(2.0) * 3.0\n    let k = float(3)\n    print(r, k)\n");
        assert!(i.is_fvar("main", "r") && i.is_fvar("main", "k"));

        let i = info("import math\nfn f(math):\n    return math\nfn main():\n    let r = math.sqrt(2.0)\n    print(r)\n");
        assert!(!i.is_fvar("main", "r"), "a parameter named math anywhere");

        let i = info("fn main():\n    let float = 1\n    let k = float(3)\n    print(k)\n");
        assert!(!i.is_fvar("main", "k"), "a local named float");
    }

    #[test]
    fn float_math_functions_box_a_double_natively() {
        let rt = crate::runtime_source::RUNTIME;
        for &(name, arity) in super::FLOAT_MATH {
            let bf = crate::builtins::lookup("math", name)
                .unwrap_or_else(|| panic!("math.{name} is not a builtin"));
            assert_eq!(bf.arity as usize, arity, "math.{name} arity");
            let head = format!("LumenVal {}(", bf.symbol);
            let def = rt
                .lines()
                .find(|l| l.starts_with(&head))
                .unwrap_or_else(|| panic!("{} is not defined in the runtime", bf.symbol));
            assert!(
                def.contains("return lumen_from_double(") && def.trim_end().ends_with('}'),
                "{} must return lumen_from_double(...) in a one-line body: {def}",
                bf.symbol
            );
        }
    }

    #[test]
    fn fib_int() {
        let src = "fn fib(n):\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\nfn main():\n    print(fib(10))\n";
        let i = info(src);
        assert!(i.is_ivar("fib", "n"), "n should be proven int");
        assert!(
            i.int_ret.contains("fib"),
            "fib should be proven int-returning"
        );
    }

    #[test]
    fn mixed_notint() {
        let src =
            "fn dbl(x):\n    return x + x\nfn main():\n    print(dbl(1))\n    print(dbl(1.5))\n";
        let i = info(src);
        assert!(
            !i.is_ivar("dbl", "x"),
            "x must not be typed int (float arg)"
        );
    }

    #[test]
    fn numeric_domains_are_disjoint() {
        let i = info("fn main():\n    let x = 1\n    print(x)\n");
        assert!(i.is_ivar("main", "x"));
        assert!(
            !i.is_fvar("main", "x"),
            "an inferred-int local must not also be a raw float"
        );
    }

    #[test]
    fn declared_float_is_not_raw_int() {
        let i = info(
            "fn scale(x: f64) -> f64:\n    return x * 2.0\nfn main():\n    print(scale(2.0))\n",
        );
        assert!(i.is_fvar("scale", "x"), "declared f64 param should be float");
        assert!(
            !i.is_ivar("scale", "x"),
            "declared f64 param must never be a raw int"
        );
        assert!(i.float_ret.contains("scale"));
        assert!(!i.int_ret.contains("scale"));
    }

    #[test]
    fn reasn_notint() {
        let src = "fn main():\n    let v = 10\n    v = 2.5\n    print(v)\n";
        let i = info(src);
        assert!(
            !i.is_ivar("main", "v"),
            "v reassigned to float must not be int"
        );
    }

    #[test]
    fn pure_ilocal() {
        let src = "fn main():\n    let a = 5\n    let b = a + 3\n    print(b)\n";
        let i = info(src);
        assert!(i.is_ivar("main", "a"));
        assert!(i.is_ivar("main", "b"));
    }

    #[test]
    fn comp_notint() {
        let src = "fn dbl(x):\n    return x * 2\nfn main():\n    print([dbl(c) for c in \"ab\"])\n";
        let i = info(src);
        assert!(
            !i.is_ivar("dbl", "x"),
            "x must not be int: only call site is dbl(c) over a string"
        );
    }

    fn info_lifted(src: &str) -> super::IntInfo {
        let dir = std::env::temp_dir();
        let prog = crate::compile(src, &dir, true).expect("compile");
        analyze(&prog)
    }

    #[test]
    fn esc_notint() {
        // Keep `inc` escaping as a value through a container: with a direct
        // `apply(inc, 5)`, the (now working) inliner would remove the escape
        // and proving `x: int` would be correct. The analysis property under
        // test still needs a genuine function-value escape.
        let src = "fn inc(x):\n    return x + 1\nfn apply(f, v):\n    return f(v)\nfn main():\n    let fs = [inc]\n    print(apply(fs[0], 5))\n";
        let i = info_lifted(src);
        assert!(
            !i.is_ivar("inc", "x"),
            "inc escapes as a value -> its param must not be proven int"
        );
    }

    #[test]
    fn cap_notint() {
        let src = "fn make_rng(seed):\n    let state = seed\n    return fn():\n        state = state + 1\n        return state\nfn main():\n    let r = make_rng(0)\n    print(r())\n";
        let i = info_lifted(src);
        for (fname, vars) in &i.int_vars {
            if fname.starts_with("__lambda") {
                assert!(
                    !vars.contains("state"),
                    "captured cell param `state` must not be proven int in {fname}"
                );
            }
        }
    }

    #[test]
    fn meth_notint() {
        let src = "fn helper(x):\n    return x + 1\nstruct S:\n    v: int\nimpl S:\n    fn go(self):\n        return helper(self.v)\nfn main():\n    let s = S(v: 3)\n    print(s.go())\n";
        let i = info_lifted(src);
        assert!(
            !i.is_ivar("helper", "x"),
            "helper is reached only from a method body -> param must not be int"
        );
    }

    #[test]
    fn non_integer_index_not_proven_int() {
        let i = info(
            "fn main():\n    let xs = [1, 2]\n    let idx = 1.5\n    let value = xs[idx]\n    print(value)\n",
        );
        assert!(
            !i.is_ivar("main", "value"),
            "float index must not produce a proven raw integer"
        );
    }
}
