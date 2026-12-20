//! Whole-program type analysis proving which variables, params, and returns
//! stay pure i64, f64, or list-of-f64, letting backends pick unboxed reps.
//! Soundness: facts start assumed-true and the greatest fixpoint only ever
//! REMOVES them, so a conservative "no" is safe but a wrong "yes" is not. A bogus
//! float-list verdict is worst: a backend would read boxed values as raw f64 bits.

use crate::ast::{BinOp, Expr, FStrPart, Item, Program, Stmt, Type, UnOp};
use std::collections::{HashMap, HashSet};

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
    vars.retain(|v| match decls.get(v).copied().unwrap_or(DeclNum::Any) {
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
    let mut fns: Vec<FnView> = Vec::new();
    let mut top_stmts: Vec<&Stmt> = Vec::new();
    for item in prog {
        if let Item::Fn(f) = item {
            fns.push(FnView {
                name: f.name.clone(),
                params: f.params.iter().map(|p| p.name.clone()).collect(),
                param_tys: f.params.iter().map(|p| p.ty.clone()).collect(),
                ret: f.ret.clone(),
                body: &f.body,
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

/// One write to a struct field: a constructor argument (`None` when the
/// constructor leaves the field out, so it starts as `nil`), or `x.f = v`.
struct FieldWrite<'a> {
    field: String,
    value: Option<&'a Expr>,
    func: String,
}

/// Field names that every declaration types as a float. Fields of `repr(C)`,
/// packed, union and generic structs, and every enum payload field, are
/// excluded: their values are not built by the constructors scanned below.
fn float_field_seed(prog: &Program) -> HashSet<String> {
    let mut all_float: HashMap<String, bool> = HashMap::new();
    let mut note = |name: &str, float: bool| {
        let e = all_float.entry(name.to_string()).or_insert(true);
        *e = *e && float;
    };
    for item in prog {
        match item {
            Item::Struct(s) => {
                let plain = !s.repr_c && !s.packed && !s.is_union && s.type_params.is_empty();
                for f in &s.fields {
                    note(&f.name, plain && f.bit_width.is_none() && decl_num(&f.ty) == DeclNum::Float);
                }
            }
            Item::Enum(e) => {
                for v in &e.variants {
                    for f in &v.fields {
                        note(&f.name, false);
                    }
                }
            }
            _ => {}
        }
    }
    all_float.into_iter().filter(|(_, ok)| *ok).map(|(n, _)| n).collect()
}

/// Every write to a struct field in the program, in every body: functions,
/// methods, trait default methods, top-level statements and initializers.
fn collect_field_writes<'a>(
    prog: &'a Program,
    structs: &HashMap<&'a str, &'a crate::ast::StructDef>,
) -> Vec<FieldWrite<'a>> {
    let mut out = Vec::new();
    for item in prog {
        match item {
            Item::Fn(f) => fw_stmts(&f.body, &f.name, structs, &mut out),
            Item::Struct(s) => {
                for m in &s.methods {
                    fw_stmts(&m.body, UNTRACKED, structs, &mut out);
                }
            }
            Item::Trait(t) => {
                for m in &t.methods {
                    if let Some(b) = &m.default_body {
                        fw_stmts(b, UNTRACKED, structs, &mut out);
                    }
                }
            }
            Item::Stmt(st) => fw_stmt(st, UNTRACKED, structs, &mut out),
            Item::Const { value, .. } | Item::Static { value, .. } => {
                fw_expr(value, UNTRACKED, structs, &mut out)
            }
            Item::Enum(_)
            | Item::TypeAlias { .. }
            | Item::ExternBlock(_)
            | Item::Import(_) => {}
        }
    }
    out
}

type StructDefs<'a> = HashMap<&'a str, &'a crate::ast::StructDef>;

fn fw_stmts<'a>(body: &'a [Stmt], func: &str, sd: &StructDefs<'a>, out: &mut Vec<FieldWrite<'a>>) {
    for st in body {
        fw_stmt(st, func, sd, out);
    }
}

fn fw_stmt<'a>(st: &'a Stmt, func: &str, sd: &StructDefs<'a>, out: &mut Vec<FieldWrite<'a>>) {
    match st {
        Stmt::Let { value, .. } | Stmt::ExprStmt(value) | Stmt::Raise(value) => {
            fw_expr(value, func, sd, out)
        }
        Stmt::Return(v) | Stmt::Yield(v) => {
            if let Some(v) = v {
                fw_expr(v, func, sd, out);
            }
        }
        Stmt::Assign { target, value } => {
            if let Expr::Field { name, .. } = target {
                out.push(FieldWrite {
                    field: name.clone(),
                    value: Some(value),
                    func: func.to_string(),
                });
            }
            fw_expr(target, func, sd, out);
            fw_expr(value, func, sd, out);
        }
        Stmt::DerefAssign { ptr, value } => {
            fw_expr(ptr, func, sd, out);
            fw_expr(value, func, sd, out);
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            fw_expr(cond, func, sd, out);
            fw_stmts(then, func, sd, out);
            for (c, b) in elifs {
                fw_expr(c, func, sd, out);
                fw_stmts(b, func, sd, out);
            }
            if let Some(b) = els {
                fw_stmts(b, func, sd, out);
            }
        }
        Stmt::While { cond, body } => {
            fw_expr(cond, func, sd, out);
            fw_stmts(body, func, sd, out);
        }
        Stmt::For { iter, body, .. } => {
            fw_expr(iter, func, sd, out);
            fw_stmts(body, func, sd, out);
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            fw_stmts(body, func, sd, out);
            fw_stmts(catch_body, func, sd, out);
        }
        Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => fw_stmts(b, func, sd, out),
        Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
    }
}

/// Record that every field of struct `s` may receive an unseen value.
fn fw_all_unknown<'a>(s: &crate::ast::StructDef, func: &str, out: &mut Vec<FieldWrite<'a>>) {
    for f in &s.fields {
        out.push(FieldWrite {
            field: f.name.clone(),
            value: None,
            func: func.to_string(),
        });
    }
}

// Exhaustive on purpose: a new expression kind must decide here whether it
// can construct a struct, or a field could be proven float unsoundly.
fn fw_expr<'a>(e: &'a Expr, func: &str, sd: &StructDefs<'a>, out: &mut Vec<FieldWrite<'a>>) {
    let is_type = |x: &Expr| matches!(x, Expr::Ident(n) if sd.contains_key(n.as_str()));
    match e {
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Str(_)
        | Expr::ByteStr(_)
        | Expr::Utf16Str(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Zeroed
        | Expr::SelfExpr
        | Expr::SizeOf(_)
        | Expr::AlignOf(_)
        | Expr::OffsetOf { .. } => {}
        // A struct name used as a value could construct it out of sight.
        Expr::Ident(n) => {
            if let Some(s) = sd.get(n.as_str()) {
                fw_all_unknown(s, func, out);
            }
        }
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(x) = p {
                    fw_expr(x, func, sd, out);
                }
            }
        }
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Await(expr)
        | Expr::Cast { expr, .. } => fw_expr(expr, func, sd, out),
        Expr::InlineAsm { inputs, .. } => {
            for x in inputs {
                fw_expr(x, func, sd, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            fw_expr(lhs, func, sd, out);
            fw_expr(rhs, func, sd, out);
        }
        Expr::Call { callee, args } => {
            match &**callee {
                Expr::Ident(n) if sd.contains_key(n.as_str()) => {
                    for (i, f) in sd[n.as_str()].fields.iter().enumerate() {
                        out.push(FieldWrite {
                            field: f.name.clone(),
                            value: args.get(i),
                            func: func.to_string(),
                        });
                    }
                }
                other => fw_expr(other, func, sd, out),
            }
            for a in args {
                fw_expr(a, func, sd, out);
            }
        }
        Expr::NamedCall { callee, args } => {
            match &**callee {
                Expr::Ident(n) if sd.contains_key(n.as_str()) => {
                    for f in &sd[n.as_str()].fields {
                        out.push(FieldWrite {
                            field: f.name.clone(),
                            value: args.iter().find(|(k, _)| k == &f.name).map(|(_, v)| v),
                            func: func.to_string(),
                        });
                    }
                }
                other => fw_expr(other, func, sd, out),
            }
            for (_, a) in args {
                fw_expr(a, func, sd, out);
            }
        }
        // `S[T](...)` and other type applications: unproven construction.
        Expr::TypeApp { callee, .. } => fw_expr(callee, func, sd, out),
        // `S.x` and `S.m(...)` name static members, not a construction.
        Expr::Field { obj, .. } => {
            if !is_type(obj) {
                fw_expr(obj, func, sd, out);
            }
        }
        Expr::Method { obj, args, .. } => {
            if !is_type(obj) {
                fw_expr(obj, func, sd, out);
            }
            for a in args {
                fw_expr(a, func, sd, out);
            }
        }
        Expr::List(xs) => {
            for x in xs {
                fw_expr(x, func, sd, out);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                fw_expr(k, func, sd, out);
                fw_expr(v, func, sd, out);
            }
        }
        Expr::Range { lo, hi } => {
            fw_expr(lo, func, sd, out);
            fw_expr(hi, func, sd, out);
        }
        Expr::IfElse { cond, then, els } => {
            fw_expr(cond, func, sd, out);
            fw_expr(then, func, sd, out);
            fw_expr(els, func, sd, out);
        }
        // The comprehension variable may shadow a float local of `func`.
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            fw_expr(iter, func, sd, out);
            fw_expr(elem, UNTRACKED, sd, out);
            if let Some(c) = cond {
                fw_expr(c, UNTRACKED, sd, out);
            }
        }
        Expr::Index { obj, index } => {
            fw_expr(obj, func, sd, out);
            fw_expr(index, func, sd, out);
        }
        Expr::Slice { obj, lo, hi } => {
            fw_expr(obj, func, sd, out);
            if let Some(x) = lo {
                fw_expr(x, func, sd, out);
            }
            if let Some(x) = hi {
                fw_expr(x, func, sd, out);
            }
        }
        Expr::Lambda { body, .. } => fw_stmts(body, UNTRACKED, sd, out),
        Expr::Closure { captures, .. } => {
            for x in captures {
                fw_expr(x, func, sd, out);
            }
        }
    }
}

enum ValSrc<'a> {
    Expr(&'a Expr),

    IntRange,

    NonInt,
}

fn resolve_caccess_ty(e: &Expr, func: &str, env: &TypeEnv) -> Option<crate::cabi::CType> {
    let cabi = env.cabi?;
    let vts = env.ptr_vars.get(func)?;
    if vts.is_empty() {
        return None;
    }
    crate::cabi::resolve_access(e, cabi, vts)
        .ok()
        .flatten()
        .map(|acc| acc.ty)
}

fn ctype_is_int(ty: &crate::cabi::CType) -> bool {
    use crate::cabi::CType;
    matches!(
        ty,
        CType::I8
            | CType::I16
            | CType::I32
            | CType::I64
            | CType::U8
            | CType::U16
            | CType::U32
            | CType::U64
            | CType::Ptr(_)
    )
}

fn val_int(
    src: &ValSrc,
    func: &str,
    vars: &HashMap<String, HashSet<String>>,
    ret: &HashSet<String>,
    ilist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    match src {
        ValSrc::IntRange => true,
        ValSrc::NonInt => false,
        ValSrc::Expr(e) => is_iexpr(e, func, vars, ret, ilist, env),
    }
}

// is_iexpr with int-list awareness: a[i] on a proven int-list var is an int.
// The int-list verdict co-evolves with scalar-int in the same fixpoint, so
// `ilist` is the in-progress ilvars snapshot. Conservative on every other shape.
fn is_iexpr(
    e: &Expr,
    func: &str,
    vars: &HashMap<String, HashSet<String>>,
    ret: &HashSet<String>,
    ilist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    match e {
        Expr::Int(_) | Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => true,
        Expr::Ident(n) => vars.get(func).is_some_and(|s| s.contains(n)),
        Expr::Unary {
            op: UnOp::Neg | UnOp::BitNot,
            expr,
        } => is_iexpr(expr, func, vars, ret, ilist, env),
        Expr::Binary { op, lhs, rhs } => {
            int_arith(*op)
                && is_iexpr(lhs, func, vars, ret, ilist, env)
                && is_iexpr(rhs, func, vars, ret, ilist, env)
        }
        Expr::Call { callee, args } => match &**callee {
            // The builtin conversion returns an int or raises (LANG-37).
            Expr::Ident(n) if n == "int" => env.int_free && args.len() == 1,
            Expr::Ident(n) => env.fns.contains(n) && ret.contains(n),
            _ => false,
        },
        Expr::Field { .. } | Expr::Deref(_) => {
            resolve_caccess_ty(e, func, env).is_some_and(|t| ctype_is_int(&t))
        }
        Expr::Index { obj, index } => {
            resolve_caccess_ty(e, func, env).is_some_and(|t| ctype_is_int(&t))
                || (matches!(&**obj, Expr::Ident(n) if ilist.get(func).is_some_and(|s| s.contains(n)))
                    && idx_intish(index, func, vars, ret, env.fns))
        }
        _ => false,
    }
}

fn int_arith(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Mod
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::BitXor
            | BinOp::Shl
            | BinOp::Shr
    )
}

fn all_iret(
    body: &[Stmt],
    func: &str,
    vars: &HashMap<String, HashSet<String>>,
    ret: &HashSet<String>,
    ilist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    let mut any = false;
    let mut ok = true;
    walk_returns(body, &mut |e: &Option<Expr>| {
        any = true;
        match e {
            Some(val) => {
                if !is_iexpr(val, func, vars, ret, ilist, env) {
                    ok = false;
                }
            }
            None => ok = false,
        }
    });
    ok && any && matches!(body.last(), Some(Stmt::Return(_)))
}

// flist_bad marks a var as "used in a way that may leak a non-float element":
// any appearance outside the safe positions (indexing, len, push) poisons it.
fn val_float(
    src: &ValSrc,
    func: &str,
    vars: &HashMap<String, HashSet<String>>,
    ret: &HashSet<String>,
    flist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    match src {
        ValSrc::IntRange | ValSrc::NonInt => false,
        ValSrc::Expr(e) => is_fexpr(e, func, vars, ret, flist, env),
    }
}

fn is_fexpr(
    e: &Expr,
    func: &str,
    vars: &HashMap<String, HashSet<String>>,
    ret: &HashSet<String>,
    flist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    match e {
        Expr::Float(_) => true,
        Expr::Ident(n) => vars.get(func).is_some_and(|s| s.contains(n)),
        Expr::Unary {
            op: UnOp::Neg,
            expr,
        } => is_fexpr(expr, func, vars, ret, flist, env),
        Expr::Binary { op, lhs, rhs } => {
            float_arith(*op)
                && is_fexpr(lhs, func, vars, ret, flist, env)
                && is_fexpr(rhs, func, vars, ret, flist, env)
        }
        Expr::Call { callee, args } => match &**callee {
            // The builtin conversion returns a float or raises.
            Expr::Ident(n) if n == "float" => env.float_free && args.len() == 1,
            Expr::Ident(n) => env.fns.contains(n) && ret.contains(n),
            _ => false,
        },
        Expr::Method { obj, name, args } => {
            env.math_free
                && matches!(&**obj, Expr::Ident(m) if m == "math")
                && is_float_math(name, args.len())
        }
        Expr::Field { obj, name } => match resolve_caccess_ty(e, func, env) {
            Some(t) => matches!(t, crate::cabi::CType::F32 | crate::cabi::CType::F64),
            None => {
                env.ffields.borrow().contains(name) && !names_static_scope(obj, &env.type_names)
            }
        },
        Expr::Deref(_) => matches!(
            resolve_caccess_ty(e, func, env),
            Some(crate::cabi::CType::F32 | crate::cabi::CType::F64)
        ),

        // An element read from a proven float-list or float C-access yields a float.
        Expr::Index { obj, .. } => {
            matches!(
                resolve_caccess_ty(e, func, env),
                Some(crate::cabi::CType::F32 | crate::cabi::CType::F64)
            ) || matches!(&**obj, Expr::Ident(n) if flist.get(func).is_some_and(|s| s.contains(n)))
        }
        _ => false,
    }
}

fn idx_intish(
    e: &Expr,
    func: &str,
    ivars: &HashMap<String, HashSet<String>>,
    iret: &HashSet<String>,
    fns: &HashSet<String>,
) -> bool {
    matches!(e, Expr::Int(_))
        || match e {
            Expr::Ident(n) => ivars.get(func).is_some_and(|s| s.contains(n)),
            Expr::Unary {
                op: UnOp::Neg | UnOp::BitNot,
                expr,
            } => idx_intish(expr, func, ivars, iret, fns),
            Expr::Binary { op, lhs, rhs } => {
                int_arith(*op)
                    && idx_intish(lhs, func, ivars, iret, fns)
                    && idx_intish(rhs, func, ivars, iret, fns)
            }
            Expr::Call { callee, .. } => {
                matches!(&**callee, Expr::Ident(n) if fns.contains(n) && iret.contains(n))
            }
            _ => false,
        }
}

/// `math` functions, with their arity, that return a float for every numeric
/// argument and raise for anything else on the native backends: each runtime
/// body is `return lumen_from_double(...)` (a test below checks this).
pub const FLOAT_MATH: &[(&str, usize)] = &[
    ("sqrt", 1),
    ("sin", 1),
    ("cos", 1),
    ("tan", 1),
    ("abs", 1),
    ("floor", 1),
    ("ceil", 1),
    ("pow", 2),
    ("log", 1),
    ("log10", 1),
    ("exp", 1),
    ("log2", 1),
    ("cbrt", 1),
    ("asin", 1),
    ("acos", 1),
    ("atan", 1),
    ("atan2", 2),
    ("sinh", 1),
    ("cosh", 1),
    ("tanh", 1),
    ("hypot", 2),
    ("round", 1),
    ("trunc", 1),
    ("min", 2),
    ("max", 2),
    ("sign", 1),
    ("fmod", 2),
    ("copysign", 2),
    ("log1p", 1),
    ("expm1", 1),
    ("deg", 1),
    ("rad", 1),
];

pub fn is_float_math(name: &str, arity: usize) -> bool {
    FLOAT_MATH.contains(&(name, arity))
}

/// Every name the program binds: functions, types, statics, constants,
/// externs, import aliases, parameters, `let`, loop and catch variables,
/// assignment targets, and comprehension and lambda variables. A builtin
/// whose name is absent cannot be shadowed anywhere.
fn program_binders(prog: &Program) -> HashSet<String> {
    let mut b = HashSet::new();
    let fn_def = |f: &crate::ast::FnDef, b: &mut HashSet<String>| {
        b.insert(f.name.clone());
        for p in &f.params {
            b.insert(p.name.clone());
            if let Some(d) = &p.default {
                binders_expr(d, b);
            }
        }
        binders_stmts(&f.body, b);
    };
    for item in prog {
        match item {
            Item::Fn(f) => fn_def(f, &mut b),
            Item::Struct(s) => {
                b.insert(s.name.clone());
                for m in &s.methods {
                    fn_def(m, &mut b);
                }
            }
            Item::Enum(e) => {
                b.insert(e.name.clone());
            }
            Item::TypeAlias { name, .. } => {
                b.insert(name.clone());
            }
            Item::Trait(t) => {
                b.insert(t.name.clone());
                for m in &t.methods {
                    b.insert(m.name.clone());
                    for p in &m.params {
                        b.insert(p.name.clone());
                    }
                    if let Some(body) = &m.default_body {
                        binders_stmts(body, &mut b);
                    }
                }
            }
            Item::Const { name, value, .. } | Item::Static { name, value, .. } => {
                b.insert(name.clone());
                binders_expr(value, &mut b);
            }
            Item::ExternBlock(x) => {
                for f in &x.fns {
                    b.insert(f.name.clone());
                }
                for s in &x.statics {
                    b.insert(s.name.clone());
                }
            }
            Item::Import(i) => {
                if let Some(a) = &i.alias {
                    b.insert(a.clone());
                }
                for n in &i.names {
                    b.insert(n.clone());
                }
                for (n, a) in &i.name_aliases {
                    b.insert(n.clone());
                    b.insert(a.clone());
                }
            }
            Item::Stmt(st) => binders_stmt(st, &mut b),
        }
    }
    b
}

fn binders_stmts(body: &[Stmt], b: &mut HashSet<String>) {
    for st in body {
        binders_stmt(st, b);
    }
}

fn binders_stmt(st: &Stmt, b: &mut HashSet<String>) {
    match st {
        Stmt::Let { name, value, .. } => {
            b.insert(name.clone());
            binders_expr(value, b);
        }
        Stmt::Assign { target, value } => {
            if let Expr::Ident(n) = target {
                b.insert(n.clone());
            }
            binders_expr(target, b);
            binders_expr(value, b);
        }
        Stmt::DerefAssign { ptr, value } => {
            binders_expr(ptr, b);
            binders_expr(value, b);
        }
        Stmt::ExprStmt(e) | Stmt::Raise(e) => binders_expr(e, b),
        Stmt::Return(v) | Stmt::Yield(v) => {
            if let Some(e) = v {
                binders_expr(e, b);
            }
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            binders_expr(cond, b);
            binders_stmts(then, b);
            for (c, body) in elifs {
                binders_expr(c, b);
                binders_stmts(body, b);
            }
            if let Some(body) = els {
                binders_stmts(body, b);
            }
        }
        Stmt::While { cond, body } => {
            binders_expr(cond, b);
            binders_stmts(body, b);
        }
        Stmt::For { var, iter, body } => {
            b.insert(var.clone());
            binders_expr(iter, b);
            binders_stmts(body, b);
        }
        Stmt::Try {
            body,
            catch_var,
            catch_body,
        } => {
            b.insert(catch_var.clone());
            binders_stmts(body, b);
            binders_stmts(catch_body, b);
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => binders_stmts(body, b),
        Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
    }
}

// Exhaustive on purpose: a new expression kind that binds a name must add it.
fn binders_expr(e: &Expr, b: &mut HashSet<String>) {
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
        | Expr::OffsetOf { .. } => {}
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(x) = p {
                    binders_expr(x, b);
                }
            }
        }
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Await(expr)
        | Expr::Cast { expr, .. } => binders_expr(expr, b),
        Expr::TypeApp { callee, .. } => binders_expr(callee, b),
        Expr::Field { obj, .. } => binders_expr(obj, b),
        Expr::InlineAsm { inputs: xs, .. }
        | Expr::List(xs)
        | Expr::Closure { captures: xs, .. } => {
            for x in xs {
                binders_expr(x, b);
            }
        }
        Expr::Binary { lhs, rhs, .. } | Expr::Range { lo: lhs, hi: rhs } => {
            binders_expr(lhs, b);
            binders_expr(rhs, b);
        }
        Expr::Index { obj, index } => {
            binders_expr(obj, b);
            binders_expr(index, b);
        }
        Expr::Call { callee: f, args } | Expr::Method { obj: f, args, .. } => {
            binders_expr(f, b);
            for a in args {
                binders_expr(a, b);
            }
        }
        Expr::NamedCall { callee, args } => {
            binders_expr(callee, b);
            for (_, a) in args {
                binders_expr(a, b);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                binders_expr(k, b);
                binders_expr(v, b);
            }
        }
        Expr::IfElse { cond, then, els } => {
            binders_expr(cond, b);
            binders_expr(then, b);
            binders_expr(els, b);
        }
        Expr::ListComp {
            elem,
            var,
            iter,
            cond,
        } => {
            b.insert(var.clone());
            binders_expr(elem, b);
            binders_expr(iter, b);
            if let Some(c) = cond {
                binders_expr(c, b);
            }
        }
        Expr::Slice { obj, lo, hi } => {
            binders_expr(obj, b);
            for x in [lo, hi].into_iter().flatten() {
                binders_expr(x, b);
            }
        }
        Expr::Lambda { params, body } => {
            for p in params {
                b.insert(p.clone());
            }
            binders_stmts(body, b);
        }
    }
}

fn float_arith(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
    )
}

#[derive(Default)]
struct FlistFacts {
    bad_use: HashSet<String>,

    pushes: Vec<(String, Expr)>,

    index_stores: Vec<(String, Expr)>,
}

fn flist_collect(body: &[Stmt]) -> FlistFacts {
    let mut facts = FlistFacts::default();
    for st in body {
        flist_stmt(st, &mut facts);
    }
    facts
}

fn flist_bad(e: &Expr, facts: &mut FlistFacts) {
    match e {
        Expr::Ident(n) => {
            facts.bad_use.insert(n.clone());
        }
        Expr::Unary { expr, .. } | Expr::Deref(expr) => flist_bad(expr, facts),
        Expr::Binary { lhs, rhs, .. } => {
            flist_bad(lhs, facts);
            flist_bad(rhs, facts);
        }
        Expr::Call { callee, args } => {
            flist_bad(callee, facts);
            for a in args {
                flist_bad(a, facts);
            }
        }
        Expr::NamedCall { callee, args } => {
            flist_bad(callee, facts);
            for (_, a) in args {
                flist_bad(a, facts);
            }
        }
        Expr::Method { obj, args, .. } => {
            flist_bad(obj, facts);
            for a in args {
                flist_bad(a, facts);
            }
        }
        Expr::Field { obj, .. } => flist_bad(obj, facts),
        Expr::Index { obj, index } => {
            if !matches!(&**obj, Expr::Ident(_)) {
                flist_bad(obj, facts);
            }
            flist_bad(index, facts);
        }
        Expr::Slice { obj, lo, hi } => {
            flist_bad(obj, facts);
            if let Some(lo) = lo {
                flist_bad(lo, facts);
            }
            if let Some(hi) = hi {
                flist_bad(hi, facts);
            }
        }
        Expr::List(xs) => {
            for x in xs {
                flist_bad(x, facts);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                flist_bad(k, facts);
                flist_bad(v, facts);
            }
        }
        Expr::Range { lo, hi } => {
            flist_bad(lo, facts);
            flist_bad(hi, facts);
        }
        Expr::IfElse { cond, then, els } => {
            flist_bad(cond, facts);
            flist_bad(then, facts);
            flist_bad(els, facts);
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            flist_bad(elem, facts);
            flist_bad(iter, facts);
            if let Some(c) = cond {
                flist_bad(c, facts);
            }
        }
        Expr::Closure { captures, .. } => {
            for c in captures {
                flist_bad(c, facts);
            }
        }
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(pe) = p {
                    flist_bad(pe, facts);
                }
            }
        }
        Expr::Lambda { .. } => {}
        _ => {}
    }
}

fn flist_visit(e: &Expr, facts: &mut FlistFacts) {
    match e {
        Expr::Index { obj, index } => {
            if let Expr::Ident(_) = &**obj {
                flist_visit(index, facts);
            } else {
                flist_visit(obj, facts);
                flist_visit(index, facts);
            }
        }

        Expr::Method { obj, name, args } => {
            // Only len/push on a bare identifier are safe receivers. push args are
            // recorded so the verdict loop can require floats; anything else poisons it.
            let receiver_safe =
                matches!(&**obj, Expr::Ident(_)) && (name == "len" || name == "push");
            if receiver_safe {
                if name == "push" {
                    if let Expr::Ident(n) = &**obj {
                        for a in args {
                            facts.pushes.push((n.clone(), a.clone()));
                        }
                    }
                }

                for a in args {
                    flist_visit(a, facts);
                }
            } else {
                flist_bad(obj, facts);
                for a in args {
                    flist_bad(a, facts);
                }
            }
        }

        Expr::Ident(n) => {
            facts.bad_use.insert(n.clone());
        }

        Expr::Unary { expr, .. } | Expr::Deref(expr) => flist_visit(expr, facts),
        Expr::Binary { lhs, rhs, .. } => {
            flist_visit(lhs, facts);
            flist_visit(rhs, facts);
        }
        Expr::Call { callee, args } => {
            flist_bad(callee, facts);
            for a in args {
                flist_bad(a, facts);
            }
        }
        Expr::NamedCall { callee, args } => {
            flist_bad(callee, facts);
            for (_, a) in args {
                flist_bad(a, facts);
            }
        }
        Expr::Field { obj, .. } => flist_bad(obj, facts),
        Expr::Slice { obj, lo, hi } => {
            flist_bad(obj, facts);
            if let Some(lo) = lo {
                flist_bad(lo, facts);
            }
            if let Some(hi) = hi {
                flist_bad(hi, facts);
            }
        }
        Expr::List(xs) => {
            for x in xs {
                flist_bad(x, facts);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                flist_bad(k, facts);
                flist_bad(v, facts);
            }
        }
        Expr::Range { lo, hi } => {
            flist_bad(lo, facts);
            flist_bad(hi, facts);
        }
        Expr::IfElse { cond, then, els } => {
            flist_bad(cond, facts);
            flist_bad(then, facts);
            flist_bad(els, facts);
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            flist_bad(elem, facts);
            flist_bad(iter, facts);
            if let Some(c) = cond {
                flist_bad(c, facts);
            }
        }
        Expr::Closure { captures, .. } => {
            for c in captures {
                flist_bad(c, facts);
            }
        }
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(pe) = p {
                    flist_bad(pe, facts);
                }
            }
        }
        _ => {}
    }
}

fn flist_stmt(st: &Stmt, facts: &mut FlistFacts) {
    match st {
        Stmt::Let { value, .. } => flist_visit(value, facts),
        Stmt::Assign { target, value } => match target {
            Expr::Index { obj, index } => {
                if let Expr::Ident(n) = &**obj {
                    facts.index_stores.push((n.clone(), value.clone()));
                    flist_visit(index, facts);
                } else {
                    flist_visit(obj, facts);
                    flist_visit(index, facts);
                }
                flist_visit(value, facts);
            }

            Expr::Ident(_) => flist_visit(value, facts),

            other => {
                flist_visit(other, facts);
                flist_visit(value, facts);
            }
        },
        Stmt::DerefAssign { ptr, value } => {
            flist_bad(ptr, facts);
            flist_bad(value, facts);
        }
        Stmt::ExprStmt(e) => flist_visit(e, facts),
        Stmt::Return(Some(e)) => {
            // Returning a value lets it escape this function under an unknown
            // type, so any var in the returned expression is poisoned.
            flist_bad(e, facts);
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            flist_visit(cond, facts);
            for s in then {
                flist_stmt(s, facts);
            }
            for (c, b) in elifs {
                flist_visit(c, facts);
                for s in b {
                    flist_stmt(s, facts);
                }
            }
            if let Some(b) = els {
                for s in b {
                    flist_stmt(s, facts);
                }
            }
        }
        Stmt::While { cond, body } => {
            flist_visit(cond, facts);
            for s in body {
                flist_stmt(s, facts);
            }
        }
        Stmt::For { iter, body, .. } => {
            flist_visit(iter, facts);
            for s in body {
                flist_stmt(s, facts);
            }
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            for s in body {
                flist_stmt(s, facts);
            }
            for s in catch_body {
                flist_stmt(s, facts);
            }
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            for s in body {
                flist_stmt(s, facts);
            }
        }
        Stmt::Raise(e) => flist_visit(e, facts),
        _ => {}
    }
}

fn flist_ok(
    e: &Expr,
    func: &str,
    fvars: &HashMap<String, HashSet<String>>,
    fret: &HashSet<String>,
    flist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    match e {
        Expr::List(elems) => elems
            .iter()
            .all(|el| is_fexpr(el, func, fvars, fret, flist, env)),
        Expr::ListComp { elem, var, .. } => {
            let _ = var;
            is_fexpr(elem, func, fvars, fret, flist, env)
        }
        Expr::Ident(n) => flist.get(func).is_some_and(|s| s.contains(n)),
        Expr::Call { callee, .. } => {
            matches!(&**callee, Expr::Ident(n) if env.fns.contains(n) && fret.contains(n))
        }
        _ => false,
    }
}

// Int analogue of flist_ok: an assignment RHS that produces a valid int-list.
fn ilist_ok(
    e: &Expr,
    func: &str,
    ivars: &HashMap<String, HashSet<String>>,
    iret: &HashSet<String>,
    ilist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    match e {
        Expr::List(elems) => elems
            .iter()
            .all(|el| is_iexpr(el, func, ivars, iret, ilist, env)),
        Expr::ListComp { elem, var, .. } => {
            let _ = var;
            is_iexpr(elem, func, ivars, iret, ilist, env)
        }
        Expr::Ident(n) => ilist.get(func).is_some_and(|s| s.contains(n)),
        Expr::Call { callee, .. } => {
            matches!(&**callee, Expr::Ident(n) if env.fns.contains(n) && iret.contains(n))
        }
        // A bare integer range `lo..hi` builds an int list.
        Expr::Range { .. } => true,
        _ => false,
    }
}

fn flist_val(
    e: &Expr,
    caller: &str,
    flist: &HashMap<String, HashSet<String>>,
    flist_ret: &HashSet<String>,
    fns: &HashSet<String>,
) -> bool {
    match e {
        Expr::Ident(n) => flist.get(caller).is_some_and(|s| s.contains(n)),
        Expr::Call { callee, .. } => {
            matches!(&**callee, Expr::Ident(n) if fns.contains(n) && flist_ret.contains(n))
        }
        _ => false,
    }
}

fn returns_flist(
    body: &[Stmt],
    func: &str,
    flist: &HashMap<String, HashSet<String>>,
    flist_ret: &HashSet<String>,
    fns: &HashSet<String>,
) -> bool {
    let mut any = false;
    let mut ok = true;
    walk_returns(body, &mut |e: &Option<Expr>| {
        any = true;
        match e {
            Some(val) => {
                if !flist_val(val, func, flist, flist_ret, fns) {
                    ok = false;
                }
            }
            None => ok = false,
        }
    });
    ok && any && matches!(body.last(), Some(Stmt::Return(_)))
}

// Int-list analogues of flist_val / returns_flist. Element type is enforced at
// the writes (is_iexpr); here we only track expressions yielding a proven int-list.
fn ilist_val(
    e: &Expr,
    caller: &str,
    ilist: &HashMap<String, HashSet<String>>,
    ilist_ret: &HashSet<String>,
    fns: &HashSet<String>,
) -> bool {
    match e {
        Expr::Ident(n) => ilist.get(caller).is_some_and(|s| s.contains(n)),
        Expr::Call { callee, .. } => {
            matches!(&**callee, Expr::Ident(n) if fns.contains(n) && ilist_ret.contains(n))
        }
        _ => false,
    }
}

fn returns_ilist(
    body: &[Stmt],
    func: &str,
    ilist: &HashMap<String, HashSet<String>>,
    ilist_ret: &HashSet<String>,
    fns: &HashSet<String>,
) -> bool {
    let mut any = false;
    let mut ok = true;
    walk_returns(body, &mut |e: &Option<Expr>| {
        any = true;
        match e {
            Some(val) => {
                if !ilist_val(val, func, ilist, ilist_ret, fns) {
                    ok = false;
                }
            }
            None => ok = false,
        }
    });
    ok && any && matches!(body.last(), Some(Stmt::Return(_)))
}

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

// Functions whose name is used as a value (arg, closure capture) not directly
// called: callable with unseen args, so their typed-param assumptions are unsound.
fn escaped_fns(fns: &[FnView], top_stmts: &[&Stmt], fn_names: &HashSet<String>) -> HashSet<String> {
    let mut escaped: HashSet<String> = HashSet::new();
    fn ve(e: &Expr, fn_names: &HashSet<String>, out: &mut HashSet<String>) {
        match e {
            Expr::Ident(n) => {
                if fn_names.contains(n) {
                    out.insert(n.clone());
                }
            }
            Expr::Call { callee, args } => {
                if !matches!(&**callee, Expr::Ident(_)) {
                    ve(callee, fn_names, out);
                }
                for a in args {
                    ve(a, fn_names, out);
                }
            }
            Expr::Closure { fn_name, captures } => {
                if fn_names.contains(fn_name) {
                    out.insert(fn_name.clone());
                }
                for c in captures {
                    ve(c, fn_names, out);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                ve(lhs, fn_names, out);
                ve(rhs, fn_names, out);
            }
            Expr::Unary { expr, .. }
            | Expr::Deref(expr)
            | Expr::AddrOf(expr)
            | Expr::Cast { expr, .. } => ve(expr, fn_names, out),
            Expr::InlineAsm { inputs, .. } => {
                for a in inputs {
                    ve(a, fn_names, out);
                }
            }
            Expr::TypeApp { callee, .. } => ve(callee, fn_names, out),
            Expr::Lambda { body, .. } => {
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Expr::IfElse { cond, then, els } => {
                ve(cond, fn_names, out);
                ve(then, fn_names, out);
                ve(els, fn_names, out);
            }
            Expr::ListComp {
                elem, iter, cond, ..
            } => {
                ve(elem, fn_names, out);
                ve(iter, fn_names, out);
                if let Some(c) = cond {
                    ve(c, fn_names, out);
                }
            }
            Expr::Method { obj, args, .. } => {
                ve(obj, fn_names, out);
                for a in args {
                    ve(a, fn_names, out);
                }
            }
            Expr::Index { obj, index } => {
                ve(obj, fn_names, out);
                ve(index, fn_names, out);
            }
            Expr::List(xs) => {
                for x in xs {
                    ve(x, fn_names, out);
                }
            }
            Expr::NamedCall { callee, args } => {
                ve(callee, fn_names, out);
                for (_, a) in args {
                    ve(a, fn_names, out);
                }
            }
            Expr::Field { obj, .. } => ve(obj, fn_names, out),
            Expr::Range { lo, hi } => {
                ve(lo, fn_names, out);
                ve(hi, fn_names, out);
            }
            Expr::Slice { obj, lo, hi } => {
                ve(obj, fn_names, out);
                if let Some(lo) = lo {
                    ve(lo, fn_names, out);
                }
                if let Some(hi) = hi {
                    ve(hi, fn_names, out);
                }
            }
            Expr::Map(kvs) => {
                for (k, v) in kvs {
                    ve(k, fn_names, out);
                    ve(v, fn_names, out);
                }
            }
            Expr::FStr(parts) => {
                for p in parts {
                    if let FStrPart::Expr(pe) = p {
                        ve(pe, fn_names, out);
                    }
                }
            }
            _ => {}
        }
    }
    fn vs(st: &Stmt, fn_names: &HashSet<String>, out: &mut HashSet<String>) {
        match st {
            Stmt::Let { value, .. } | Stmt::ExprStmt(value) | Stmt::Return(Some(value)) => {
                ve(value, fn_names, out)
            }
            Stmt::Assign { target, value } => {
                ve(target, fn_names, out);
                ve(value, fn_names, out);
            }
            Stmt::DerefAssign { ptr, value } => {
                ve(ptr, fn_names, out);
                ve(value, fn_names, out);
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                ve(cond, fn_names, out);
                for s in then {
                    vs(s, fn_names, out);
                }
                for (c, b) in elifs {
                    ve(c, fn_names, out);
                    for s in b {
                        vs(s, fn_names, out);
                    }
                }
                if let Some(b) = els {
                    for s in b {
                        vs(s, fn_names, out);
                    }
                }
            }
            Stmt::While { cond, body } => {
                ve(cond, fn_names, out);
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::For { iter, body, .. } => {
                ve(iter, fn_names, out);
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                for s in body {
                    vs(s, fn_names, out);
                }
                for s in catch_body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::Raise(e) => ve(e, fn_names, out),
            _ => {}
        }
    }
    for f in fns {
        for st in f.body {
            vs(st, fn_names, &mut escaped);
        }
    }
    for st in top_stmts {
        vs(st, fn_names, &mut escaped);
    }
    escaped
}

fn fn_refs(body: &[Stmt], fn_names: &HashSet<String>, out: &mut HashSet<String>) {
    fn ve(e: &Expr, fn_names: &HashSet<String>, out: &mut HashSet<String>) {
        match e {
            Expr::Ident(n) => {
                if fn_names.contains(n) {
                    out.insert(n.clone());
                }
            }
            Expr::Closure { fn_name, captures } => {
                if fn_names.contains(fn_name) {
                    out.insert(fn_name.clone());
                }
                for c in captures {
                    ve(c, fn_names, out);
                }
            }
            Expr::Call { callee, args } => {
                ve(callee, fn_names, out);
                for a in args {
                    ve(a, fn_names, out);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                ve(lhs, fn_names, out);
                ve(rhs, fn_names, out);
            }
            Expr::Unary { expr, .. }
            | Expr::Deref(expr)
            | Expr::AddrOf(expr)
            | Expr::Cast { expr, .. } => ve(expr, fn_names, out),
            Expr::InlineAsm { inputs, .. } => {
                for a in inputs {
                    ve(a, fn_names, out);
                }
            }
            Expr::TypeApp { callee, .. } => ve(callee, fn_names, out),
            Expr::Lambda { body, .. } => {
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Expr::IfElse { cond, then, els } => {
                ve(cond, fn_names, out);
                ve(then, fn_names, out);
                ve(els, fn_names, out);
            }
            Expr::ListComp {
                elem, iter, cond, ..
            } => {
                ve(elem, fn_names, out);
                ve(iter, fn_names, out);
                if let Some(c) = cond {
                    ve(c, fn_names, out);
                }
            }
            Expr::Method { obj, args, .. } => {
                ve(obj, fn_names, out);
                for a in args {
                    ve(a, fn_names, out);
                }
            }
            Expr::Index { obj, index } => {
                ve(obj, fn_names, out);
                ve(index, fn_names, out);
            }
            Expr::List(xs) => {
                for x in xs {
                    ve(x, fn_names, out);
                }
            }
            Expr::NamedCall { callee, args } => {
                ve(callee, fn_names, out);
                for (_, a) in args {
                    ve(a, fn_names, out);
                }
            }
            Expr::Field { obj, .. } => ve(obj, fn_names, out),
            Expr::Range { lo, hi } => {
                ve(lo, fn_names, out);
                ve(hi, fn_names, out);
            }
            Expr::Slice { obj, lo, hi } => {
                ve(obj, fn_names, out);
                if let Some(lo) = lo {
                    ve(lo, fn_names, out);
                }
                if let Some(hi) = hi {
                    ve(hi, fn_names, out);
                }
            }
            Expr::Map(kvs) => {
                for (k, v) in kvs {
                    ve(k, fn_names, out);
                    ve(v, fn_names, out);
                }
            }
            Expr::FStr(parts) => {
                for p in parts {
                    if let FStrPart::Expr(pe) = p {
                        ve(pe, fn_names, out);
                    }
                }
            }
            _ => {}
        }
    }
    fn vs(st: &Stmt, fn_names: &HashSet<String>, out: &mut HashSet<String>) {
        match st {
            Stmt::Let { value, .. } | Stmt::ExprStmt(value) | Stmt::Return(Some(value)) => {
                ve(value, fn_names, out)
            }
            Stmt::Assign { target, value } => {
                ve(target, fn_names, out);
                ve(value, fn_names, out);
            }
            Stmt::DerefAssign { ptr, value } => {
                ve(ptr, fn_names, out);
                ve(value, fn_names, out);
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                ve(cond, fn_names, out);
                for s in then {
                    vs(s, fn_names, out);
                }
                for (c, b) in elifs {
                    ve(c, fn_names, out);
                    for s in b {
                        vs(s, fn_names, out);
                    }
                }
                if let Some(b) = els {
                    for s in b {
                        vs(s, fn_names, out);
                    }
                }
            }
            Stmt::While { cond, body } => {
                ve(cond, fn_names, out);
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::For { iter, body, .. } => {
                ve(iter, fn_names, out);
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                for s in body {
                    vs(s, fn_names, out);
                }
                for s in catch_body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                for s in body {
                    vs(s, fn_names, out);
                }
            }
            Stmt::Raise(e) => ve(e, fn_names, out),
            _ => {}
        }
    }
    for st in body {
        vs(st, fn_names, out);
    }
}

fn collect_calls<'a>(body: &'a [Stmt], caller: &str, out: &mut Vec<CallSite<'a>>) {
    fn ve<'a>(e: &'a Expr, caller: &str, out: &mut Vec<CallSite<'a>>) {
        match e {
            Expr::Call { callee, args } => {
                if let Expr::Ident(name) = &**callee {
                    out.push(CallSite {
                        callee: name.clone(),
                        caller: caller.to_string(),
                        args: args.iter().collect(),
                    });
                }
                ve(callee, caller, out);
                for a in args {
                    ve(a, caller, out);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                ve(lhs, caller, out);
                ve(rhs, caller, out);
            }
            Expr::Unary { expr, .. } | Expr::Deref(expr) => ve(expr, caller, out),
            Expr::IfElse { cond, then, els } => {
                ve(cond, caller, out);
                ve(then, caller, out);
                ve(els, caller, out);
            }
            Expr::ListComp {
                elem, iter, cond, ..
            } => {
                ve(elem, caller, out);
                ve(iter, caller, out);
                if let Some(c) = cond {
                    ve(c, caller, out);
                }
            }
            Expr::Method { obj, args, .. } => {
                ve(obj, caller, out);
                for a in args {
                    ve(a, caller, out);
                }
            }
            Expr::Index { obj, index } => {
                ve(obj, caller, out);
                ve(index, caller, out);
            }
            Expr::List(xs) => {
                for x in xs {
                    ve(x, caller, out);
                }
            }
            Expr::NamedCall { callee, args } => {
                ve(callee, caller, out);
                for (_, a) in args {
                    ve(a, caller, out);
                }
            }
            Expr::Field { obj, .. } => ve(obj, caller, out),
            Expr::Range { lo, hi } => {
                ve(lo, caller, out);
                ve(hi, caller, out);
            }
            Expr::Slice { obj, lo, hi } => {
                ve(obj, caller, out);
                if let Some(lo) = lo {
                    ve(lo, caller, out);
                }
                if let Some(hi) = hi {
                    ve(hi, caller, out);
                }
            }
            Expr::Map(kvs) => {
                for (k, v) in kvs {
                    ve(k, caller, out);
                    ve(v, caller, out);
                }
            }
            Expr::FStr(parts) => {
                for p in parts {
                    if let FStrPart::Expr(pe) = p {
                        ve(pe, caller, out);
                    }
                }
            }
            _ => {}
        }
    }
    fn vs<'a>(st: &'a Stmt, caller: &str, out: &mut Vec<CallSite<'a>>) {
        match st {
            Stmt::Let { value, .. } | Stmt::ExprStmt(value) | Stmt::Return(Some(value)) => {
                ve(value, caller, out)
            }
            Stmt::Assign { target, value } => {
                ve(target, caller, out);
                ve(value, caller, out);
            }
            Stmt::DerefAssign { ptr, value } => {
                ve(ptr, caller, out);
                ve(value, caller, out);
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                ve(cond, caller, out);
                for s in then {
                    vs(s, caller, out);
                }
                for (c, b) in elifs {
                    ve(c, caller, out);
                    for s in b {
                        vs(s, caller, out);
                    }
                }
                if let Some(b) = els {
                    for s in b {
                        vs(s, caller, out);
                    }
                }
            }
            Stmt::While { cond, body } => {
                ve(cond, caller, out);
                for s in body {
                    vs(s, caller, out);
                }
            }
            Stmt::For { iter, body, .. } => {
                ve(iter, caller, out);
                for s in body {
                    vs(s, caller, out);
                }
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                for s in body {
                    vs(s, caller, out);
                }
                for s in catch_body {
                    vs(s, caller, out);
                }
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                for s in body {
                    vs(s, caller, out);
                }
            }
            Stmt::Raise(e) => ve(e, caller, out),
            _ => {}
        }
    }
    for st in body {
        vs(st, caller, out);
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
        let rt = include_str!("../runtime/lumen_rt.c");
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
