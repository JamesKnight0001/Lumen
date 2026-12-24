//! Shared static method-receiver resolution.
//!
//! Both native backends must resolve `receiver.name(...)` the same way the
//! interpreter does at runtime: receiver kind first, struct type second, and
//! never by HashMap iteration order. This module deliberately returns an error
//! instead of guessing when the static receiver kind is unknown and more than
//! one target applies (LB-02/LB-03 Stage A).
//!
//! The local-kind map is populated conservatively by each backend from
//! constructors, literals, `self`, annotated fields/params, and copies of those.

use crate::ast::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The end that native code passes for `xs[lo:]`: more than any length.
pub const NO_SLICE_END: i64 = 1 << 46;

/// The error for `name(field: value)` when no struct has that name.
pub fn not_a_struct(name: &str, is_function: bool) -> String {
    let shown = crate::imports::source_name(name);
    if is_function {
        format!("'{shown}' is a function, so its arguments are named with `=`, as in `{shown}(name=value)`")
    } else {
        format!("no struct named '{shown}'")
    }
}

/// All methods, by struct and method name. The order is fixed, so the generated
/// code is the same in every build.
#[derive(Default)]
pub struct Methods {
    all: BTreeMap<(String, String), FnDef>,
    structs_by_method: HashMap<String, BTreeSet<String>>,
}

impl Methods {
    pub fn insert(&mut self, key: (String, String), method: FnDef) {
        self.structs_by_method.entry(key.1.clone()).or_default().insert(key.0.clone());
        self.all.insert(key, method);
    }

    pub fn has(&self, name: &str) -> bool {
        self.structs_by_method.contains_key(name)
    }

    /// The structs that have a method `name`, sorted.
    pub fn candidates(&self, name: &str) -> Vec<String> {
        self.structs_by_method.get(name).into_iter().flatten().cloned().collect()
    }
}

impl std::ops::Deref for Methods {
    type Target = BTreeMap<(String, String), FnDef>;

    fn deref(&self) -> &Self::Target {
        &self.all
    }
}

/// Where each field name stands in the structs that declare it. A native field
/// access looks there first.
#[derive(Default)]
pub struct FieldHints(HashMap<String, i64>);

impl FieldHints {
    pub fn new<'a>(structs: impl Iterator<Item = &'a StructDef>) -> Self {
        let mut hints: HashMap<String, i64> = HashMap::new();
        for sd in structs {
            for (i, f) in sd.fields.iter().enumerate() {
                let at = i as i64;
                hints.entry(f.name.clone()).and_modify(|p| if *p != at { *p = -1 }).or_insert(at);
            }
        }
        FieldHints(hints)
    }

    /// The position if all structs that declare `name` agree on it, else -1.
    pub fn get(&self, name: &str) -> i64 {
        self.0.get(name).copied().unwrap_or(-1)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecvKind {
    Struct(String),
    List,
    Map,
    Str,
}

/// Keep only `(name, value)` pairs present with an identical value in every map.
pub fn intersect_map<V: PartialEq + Clone>(maps: &[HashMap<String, V>]) -> HashMap<String, V> {
    let Some((first, rest)) = maps.split_first() else {
        return HashMap::new();
    };
    first
        .iter()
        .filter(|(k, v)| rest.iter().all(|m| m.get(*k) == Some(*v)))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

pub struct Resolver<'a> {
    pub methods: &'a Methods,
    pub structs: &'a HashMap<String, StructDef>,
    pub fns: &'a HashMap<String, FnDef>,
}

impl<'a> Resolver<'a> {
    pub fn new(
        methods: &'a Methods,
        structs: &'a HashMap<String, StructDef>,
        fns: &'a HashMap<String, FnDef>,
    ) -> Self {
        Self {
            methods,
            structs,
            fns,
        }
    }

    pub fn type_kind(&self, ty: &Type) -> Option<RecvKind> {
        match ty {
            Type::Named(n) if self.structs.contains_key(n) => Some(RecvKind::Struct(n.clone())),
            Type::Named(n) if n == "list" => Some(RecvKind::List),
            Type::Named(n) if n == "map" => Some(RecvKind::Map),
            Type::Named(n) if n == "str" || n == "string" => Some(RecvKind::Str),
            _ => None,
        }
    }

    /// Conservative static receiver-kind inference. `None` means "not proven".
    pub fn infer(&self, e: &Expr, locals: &HashMap<String, RecvKind>) -> Option<RecvKind> {
        match e {
            Expr::SelfExpr => locals.get("self").cloned(),
            Expr::Ident(n) => locals.get(n).cloned(),
            Expr::List(_) | Expr::ListComp { .. } => Some(RecvKind::List),
            Expr::Map(_) => Some(RecvKind::Map),
            Expr::Str(_) | Expr::FStr(_) => Some(RecvKind::Str),
            Expr::Call { callee, .. } | Expr::NamedCall { callee, .. } => match &**callee {
                Expr::Ident(n) if self.structs.contains_key(n) => Some(RecvKind::Struct(n.clone())),
                Expr::Ident(n) => self.fns.get(n).and_then(|f| self.type_kind(&f.ret)),
                _ => None,
            },
            Expr::Method { obj, name, .. } => {
                if let Some(RecvKind::Struct(sname)) = self.infer(obj, locals) {
                    if let Some(m) = self.methods.get(&(sname, name.clone())) {
                        return self.type_kind(&m.ret);
                    }
                }
                None
            }
            Expr::Field { obj, name } => {
                if let Some(RecvKind::Struct(sname)) = self.infer(obj, locals) {
                    if let Some(sdef) = self.structs.get(&sname) {
                        if let Some(f) = sdef.fields.iter().find(|f| f.name == *name) {
                            return self.type_kind(&f.ty);
                        }
                    }
                }
                None
            }
            Expr::IfElse { then, els, .. } => {
                let a = self.infer(then, locals);
                let b = self.infer(els, locals);
                (a == b).then_some(a).flatten()
            }
            _ => None,
        }
    }

    pub fn user_candidates(&self, name: &str) -> Vec<String> {
        self.methods.candidates(name)
    }

    pub fn is_builtin_method(name: &str, nargs: usize) -> bool {
        match name {
            "get" => (1..=2).contains(&nargs),
            "len" => nargs == 0,
            "push" => nargs == 1,
            "reverse" | "sort" => nargs == 0,
            "insert" => nargs == 2,
            _ => crate::llvmgen::builtin_method_is_public(name, nargs),
        }
    }

    /// `Ok(Some(struct))` -> call that struct's method; `Ok(None)` -> builtin
    /// (or a later unknown-method error); `Err` -> do not guess.
    pub fn resolve(
        &self,
        obj: &Expr,
        name: &str,
        nargs: usize,
        locals: &HashMap<String, RecvKind>,
    ) -> Result<Option<String>, String> {
        let recv = self.infer(obj, locals);
        match recv {
            Some(RecvKind::Struct(sname)) => {
                if self
                    .methods
                    .contains_key(&(sname.clone(), name.to_string()))
                {
                    Ok(Some(sname))
                } else {
                    Err(format!("struct '{sname}' has no method '{name}'"))
                }
            }
            Some(RecvKind::List | RecvKind::Map | RecvKind::Str) => Ok(None),
            None => resolve_unknown(name, nargs, &self.user_candidates(name)),
        }
    }
}

/// Built-in methods of values that came after programs could have methods of
/// their own with these names: name, argument count and runtime symbol. A
/// struct method of the same name stays the one that is called.
pub const ADDED_METHODS: &[(&str, usize, &str)] = &[
    ("pop", 1, "lumen_map_pop"),
    ("pop", 2, "lumen_map_pop_or"),
    ("update", 1, "lumen_map_update"),
    ("setdefault", 2, "lumen_map_setdefault"),
    ("chars", 0, "lumen_str_chars"),
    ("char_count", 0, "lumen_str_char_count"),
    ("splitlines", 0, "lumen_str_splitlines"),
    ("split", 2, "lumen_str_split_max"),
    ("rsplit", 1, "lumen_str_rsplit"),
    ("rsplit", 2, "lumen_str_rsplit_max"),
    ("partition", 1, "lumen_str_partition"),
    ("rpartition", 1, "lumen_str_rpartition"),
    ("isalnum", 0, "lumen_str_isalnum"),
    ("isalpha", 0, "lumen_str_isalpha"),
    ("isdigit", 0, "lumen_str_isdigit"),
    ("islower", 0, "lumen_str_islower"),
    ("isspace", 0, "lumen_str_isspace"),
    ("isupper", 0, "lumen_str_isupper"),
];

pub fn added_method(name: &str, nargs: usize) -> Option<&'static str> {
    ADDED_METHODS
        .iter()
        .find(|(n, a, _)| *n == name && *a == nargs)
        .map(|(_, _, symbol)| *symbol)
}

/// Maximum argument count (including padded defaults) handled by the runtime
/// dispatch helpers. Larger calls fall back to the static policy below.
pub const DYN_MAX_ARGS: usize = 8;

/// How one struct candidate can be called for a given number of supplied
/// arguments.
#[derive(Debug, Clone)]
pub enum DynPlan {
    /// The method's arity matches the call exactly: pass the supplied args.
    Exact,
    /// The method needs more args and every missing one has a literal default.
    /// The vector is the padding, evaluated at the call site.
    Defaults(Vec<Expr>),
    /// The method needs fewer args than supplied; selecting it is a runtime
    /// arity error (the other candidates may still match).
    ArityError,
}

/// Defaults usable by runtime dispatch. The call site evaluates padded args
/// before the target is known, so only side-effect-free literals are allowed:
/// eager evaluation of any other expression could be observable.
pub fn literal_default(e: &Expr) -> bool {
    match e {
        Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Nil => true,
        Expr::FStr(parts) => parts.iter().all(|p| matches!(p, FStrPart::Lit(_))),
        Expr::Unary { op, expr } => {
            matches!(op, UnOp::Neg | UnOp::Not | UnOp::BitNot) && literal_default(expr)
        }
        _ => false,
    }
}

/// Plan a candidate for vector dispatch. `None` means this call site must stay
/// on the static policy (for example a non-literal default).
pub fn plan_method_call(method: &FnDef, nargs: usize) -> Option<DynPlan> {
    let need = method.params.len().saturating_sub(1);
    if need < nargs {
        // Selecting this struct is an arity error, but a builtin receiver can
        // still take the call.
        return Some(DynPlan::ArityError);
    }
    if need == nargs {
        return Some(DynPlan::Exact);
    }
    if need > DYN_MAX_ARGS {
        return None;
    }
    let mut pad = Vec::new();
    for p in method.params.iter().skip(nargs + 1) {
        match &p.default {
            Some(d) if literal_default(d) => pad.push(d.clone()),
            // A non-literal default cannot be evaluated eagerly: keep the
            // whole site on the static policy instead of changing semantics.
            Some(_) => return None,
            None => return Some(DynPlan::ArityError),
        }
    }
    Some(DynPlan::Defaults(pad))
}

/// Whether every candidate can be reached through runtime dispatch.
pub fn dyn_candidates_eligible(
    methods: &Methods,
    name: &str,
    nargs: usize,
    candidates: &[String],
) -> bool {
    if nargs > DYN_MAX_ARGS {
        return false;
    }
    candidates.iter().all(|s| {
        methods
            .get(&(s.clone(), name.to_string()))
            .and_then(|m| plan_method_call(m, nargs))
            .is_some()
    })
}

/// Runtime symbol to use when a dynamically dispatched receiver is not a
/// struct (the builtin implementation). `None` means "no builtin applies", in
/// which case the helper reports that the value has no such method.
pub fn dyn_builtin(name: &str, nargs: usize) -> Option<&'static str> {
    match (name, nargs) {
        ("len", 0) => Some("lumen_builtin_len"),
        ("push", 0) => Some("lumen_builtin_push0"),
        ("push", 1) => Some("lumen_builtin_push1"),
        ("push", 2) => Some("lumen_builtin_push2"),
        ("push", 3) => Some("lumen_builtin_push3"),
        ("push", 4) => Some("lumen_builtin_push4"),
        ("push", 5) => Some("lumen_builtin_push5"),
        ("push", 6) => Some("lumen_builtin_push6"),
        ("push", 7) => Some("lumen_builtin_push7"),
        ("push", 8) => Some("lumen_builtin_push8"),
        ("reverse", 0) => Some("lumen_builtin_reverse"),
        ("sort", 0) => Some("lumen_builtin_sort"),
        ("insert", 2) => Some("lumen_builtin_insert"),
        ("get", 1) => Some("lumen_map_get"),
        ("get", 2) => Some("lumen_map_get_or"),
        _ => crate::llvmgen::builtin_method_symbol(name, nargs),
    }
}

/// With a struct method of the same name, a later builtin does not count:
/// programs that call their own method keep doing so.
fn has_builtin(name: &str, nargs: usize, candidates: &[String]) -> bool {
    Resolver::is_builtin_method(name, nargs) && (candidates.is_empty() || added_method(name, nargs).is_none())
}

/// `kind` if that type has the method. Otherwise `None`, as for a value whose
/// type is not known: the running program then names the type in its error.
pub fn kind_with_method(methods: &Methods, kind: Option<RecvKind>, name: &str) -> Option<RecvKind> {
    use crate::arity::{method, Kind};
    let is_builtin = |k| method(k, name).is_some();
    let has = match kind.as_ref()? {
        RecvKind::Struct(s) => methods.contains_key(&(s.clone(), name.to_string())),
        // An internal name is in no table.
        _ if !Kind::ALL.into_iter().any(is_builtin) => methods.candidates(name).is_empty(),
        RecvKind::List => is_builtin(Kind::List),
        RecvKind::Map => is_builtin(Kind::Map),
        RecvKind::Str => is_builtin(Kind::Str),
    };
    kind.filter(|_| has)
}

/// `obj` with a check of its type, for a call of method `name` on a value
/// whose type is not known. `is_dynamic` says that the runtime chooses between
/// the structs in `candidates`.
pub fn checked_receiver(
    methods: &Methods,
    obj: &Expr,
    name: &str,
    nargs: usize,
    candidates: &[String],
    is_dynamic: bool,
) -> Expr {
    // As in `resolve_unknown`.
    let is_only = candidates.len() == 1 && !has_builtin(name, nargs, candidates);
    let structs: Vec<(&str, &FnDef)> = candidates
        .iter()
        .filter(|_| is_dynamic || is_only)
        .filter_map(|s| methods.get(&(s.clone(), name.to_string())).map(|m| (s.as_str(), m)))
        .collect();
    crate::arity::receiver(obj, name, nargs, &structs)
}

/// Resolution when the receiver's static kind is not proven.
///
/// A single user method with no builtin of the same arity is unambiguous. When
/// a builtin also matches, native code cannot tell `list.len()` from
/// `Struct.len()` without a runtime tag check (P3-02 Stage B), so prefer the
/// builtin and warn: this keeps every valid program compiling (the previous
/// hard error rejected unrelated structs anywhere in the program) and matches
/// the interpreter for collection receivers. A receiver that actually holds a
/// struct with that method still diverges and is documented in
/// docs/lumen/limitations.md.
pub fn resolve_unknown(
    name: &str,
    nargs: usize,
    candidates: &[String],
) -> Result<Option<String>, String> {
    match (candidates.len(), has_builtin(name, nargs, candidates)) {
        (0, _) => Ok(None),
        (1, false) => Ok(Some(candidates[0].clone())),
        (_, true) => {
            eprintln!(
                "warning: method '{name}' matches a builtin and struct method(s) {}; an unproven receiver uses the builtin",
                candidates.join(", ")
            );
            Ok(None)
        }
        _ => Err(format!(
            "cannot resolve method '{name}': receiver type is unknown and multiple struct targets apply ({})",
            candidates.join(", ")
        )),
    }
}

/// Fill omitted trailing method arguments from the method's default
/// expressions. `args` excludes the receiver; `method.params` includes `self`.
/// The caller still performs the final arity check.
pub fn pad_method_args(method: &FnDef, args: &[Expr]) -> Result<Vec<Expr>, String> {
    let want = method.params.len().saturating_sub(1);
    if args.len() > want {
        return Ok(args.to_vec());
    }
    let mut out = args.to_vec();
    for p in method.params.iter().skip(args.len() + 1) {
        match &p.default {
            Some(d) => out.push(d.clone()),
            None => break,
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_program;

    type Tables = (
        Methods,
        HashMap<String, StructDef>,
        HashMap<String, FnDef>,
    );

    fn tables(src: &str) -> Tables {
        let prog = parse_program(src).unwrap();
        let mut methods = Methods::default();
        let mut structs = HashMap::new();
        let mut fns = HashMap::new();
        for item in prog {
            match item {
                Item::Fn(f) => {
                    fns.insert(f.name.clone(), f);
                }
                Item::Struct(s) => {
                    for m in &s.methods {
                        methods.insert((s.name.clone(), m.name.clone()), m.clone());
                    }
                    structs.insert(s.name.clone(), s);
                }
                _ => {}
            }
        }
        (methods, structs, fns)
    }

    #[test]
    fn constructor_receiver_is_struct() {
        let (methods, structs, fns) = tables(
            "struct A:\n    v: int\nimpl A:\n    fn tag(self):\n        return 1\n",
        );
        let r = Resolver::new(&methods, &structs, &fns);
        let e = Expr::Call {
            callee: Box::new(Expr::Ident("A".into())),
            args: Vec::new(),
        };
        assert_eq!(
            r.infer(&e, &HashMap::new()),
            Some(RecvKind::Struct("A".into()))
        );
    }

    #[test]
    fn ambiguous_unknown_receiver_errors() {
        let (methods, structs, fns) = tables(
            "struct A:\n    v: int\nimpl A:\n    fn tag(self):\n        return 1\nstruct B:\n    v: int\nimpl B:\n    fn tag(self):\n        return 2\n",
        );
        let r = Resolver::new(&methods, &structs, &fns);
        let e = Expr::Ident("x".into());
        assert!(r.resolve(&e, "tag", 0, &HashMap::new()).is_err());
    }

    #[test]
    fn dynamic_builtin_fallbacks_cover_special_arity_cases() {
        assert_eq!(dyn_builtin("len", 0), Some("lumen_builtin_len"));
        assert_eq!(dyn_builtin("push", 2), Some("lumen_builtin_push2"));
        assert_eq!(dyn_builtin("insert", 2), Some("lumen_builtin_insert"));
        assert_eq!(dyn_builtin("map", 1), Some("lumen_list_map"));
        assert_eq!(dyn_builtin("tag", 0), None);
    }

    #[test]
    fn literal_defaults_plan_padding_and_arity_errors() {
        let (methods, _, _) = tables(
            "struct S:\n    v: int\nimpl S:\n    fn f(self, a, b = 1, c = 2):\n        return self.v + a + b + c\n",
        );
        let m = methods.get(&("S".into(), "f".into())).unwrap();
        match plan_method_call(m, 1) {
            Some(DynPlan::Defaults(pad)) => assert_eq!(pad.len(), 2),
            other => panic!("expected default padding, got {other:?}"),
        }
        assert!(matches!(plan_method_call(m, 3), Some(DynPlan::Exact)));
        assert!(matches!(plan_method_call(m, 4), Some(DynPlan::ArityError)));
    }

    #[test]
    fn non_literal_default_stays_static() {
        let (methods, _, _) = tables(
            "struct S:\n    v: int\nimpl S:\n    fn f(self, a, b = a + 1):\n        return self.v + a + b\n",
        );
        let m = methods.get(&("S".into(), "f".into())).unwrap();
        assert!(plan_method_call(m, 1).is_none());
    }

    #[test]
    fn builtin_collision_prefers_the_builtin() {
        // P3-02: one struct `len` plus the list builtin on an unproven receiver
        // must compile (and use the builtin), not reject the whole program.
        let (methods, structs, fns) = tables(
            "struct Bag:\n    n: int\nimpl Bag:\n    fn len(self):\n        return self.n\n",
        );
        let r = Resolver::new(&methods, &structs, &fns);
        let e = Expr::Ident("xs".into());
        assert_eq!(r.resolve(&e, "len", 0, &HashMap::new()), Ok(None));
    }
}
