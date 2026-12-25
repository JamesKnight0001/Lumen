//! Which types the parameters of a generic call stand for.
//!
//! In code for a machine (`@nogc`, `@gpu`, freestanding) every type must be
//! known. Elsewhere a parameter that nothing tells, or that gets values of
//! several types, is `any`: the call works with whatever the variables hold.

use super::*;
use crate::typecheck::{binary_type, function_result, is_number, str_method_result};

/// What the variables hold. `Type::Dynamic` is a variable that can hold
/// anything; a name that is missing is no variable of the function.
pub(super) type Types = HashMap<String, Type>;

/// Deeper nested types become `any`, so that a function which calls itself
/// with a `Box` of its argument ends.
const MAX_DEPTH: usize = 4;

/// Literals: they fit into every int or float type, and a list from a literal
/// can get items of another type later, once a variable holds it.
const INT: &str = "#int";
const FLOAT: &str = "#float";
const LIST: &str = "#list";
const MAP: &str = "#map";

fn named(n: &str) -> Type {
    Type::Named(n.to_string())
}

fn is_named(ty: &Type, names: &[&str]) -> bool {
    matches!(ty, Type::Named(n) if names.contains(&n.as_str()))
}

fn is_int(ty: &Type) -> bool {
    is_number(ty) && !is_float(ty)
}

fn is_float(ty: &Type) -> bool {
    matches!(ty, Type::Named(n) if crate::typecheck::is_float_name(n))
}

/// Whether `ty` says nothing about a value, or not all: `any`, or `Box` of
/// anything.
fn is_open(ty: &Type) -> bool {
    match ty {
        Type::Dynamic | Type::Unknown => true,
        Type::Generic(_, args) => args.is_empty(),
        _ => false,
    }
}

/// The type of a variable that holds the value.
pub(super) fn seal(ty: &Type) -> Type {
    match ty {
        Type::Named(n) if n == INT => named("i64"),
        Type::Named(n) if n == FLOAT => named("f64"),
        Type::Generic(n, _) if n == LIST => named("list"),
        Type::Generic(n, _) if n == MAP => named("map"),
        Type::Optional(inner) => Type::Optional(Box::new(seal(inner))),
        _ => ty.clone(),
    }
}

/// `list` for all types of lists, and the same for maps.
fn container(ty: &Type) -> Option<&'static str> {
    match ty {
        Type::Named(n) | Type::Generic(n, _) => match n.trim_start_matches('#') {
            "list" => Some("list"),
            "map" => Some("map"),
            _ => None,
        },
        _ => None,
    }
}

/// The type of a variable that holds a value of either type.
pub(super) fn join(a: &Type, b: &Type) -> Type {
    if a == b {
        return a.clone();
    }
    match (a, b) {
        (Type::Dynamic | Type::Unknown, _) | (_, Type::Dynamic | Type::Unknown) => Type::Dynamic,
        (Type::Nil, t @ Type::Optional(_)) | (t @ Type::Optional(_), Type::Nil) => t.clone(),
        (Type::Nil, t) | (t, Type::Nil) => Type::Optional(Box::new(t.clone())),
        (Type::Optional(x), Type::Optional(y)) => optional(join(x, y)),
        (Type::Optional(x), y) | (y, Type::Optional(x)) => optional(join(x, y)),
        (lit, t) | (t, lit) if is_named(lit, &[INT]) && is_int(t) => t.clone(),
        (lit, t) | (t, lit) if is_named(lit, &[FLOAT]) && is_float(t) => t.clone(),
        (Type::Generic(x, xs), Type::Generic(y, ys)) if x == y && x.starts_with('#') => {
            if xs.is_empty() || ys.is_empty() {
                return if xs.is_empty() { b.clone() } else { a.clone() };
            }
            Type::Generic(x.clone(), xs.iter().zip(ys).map(|(x, y)| join(x, y)).collect())
        }
        _ => match (container(a), container(b)) {
            (Some(x), Some(y)) if x == y => named(x),
            _ => Type::Dynamic,
        },
    }
}

fn optional(ty: Type) -> Type {
    match ty {
        Type::Dynamic | Type::Optional(_) => ty,
        _ => Type::Optional(Box::new(ty)),
    }
}

fn join_all(types: impl Iterator<Item = Type>) -> Option<Type> {
    types.reduce(|a, b| join(&a, &b))
}

/// What the arguments of a call tell about its type parameters.
pub(super) struct Learned<'a> {
    params: &'a [TypeParam],
    found: HashMap<String, Type>,
    /// All known types for a parameter with a bound, since each must have it.
    seen: HashMap<String, Vec<Type>>,
    /// The type must be known: the first one counts.
    strict: bool,
    /// The callee is for a machine, and its instances have the machine's types.
    is_machine: bool,
}

impl<'a> Learned<'a> {
    /// `in_strict` is for a call in low-level code.
    pub(super) fn new(params: &'a [TypeParam], is_machine: bool, in_strict: bool) -> Self {
        let strict = is_machine || in_strict;
        Learned { params, found: HashMap::new(), seen: HashMap::new(), strict, is_machine }
    }

    pub(super) fn count(&self) -> usize {
        self.params.len()
    }

    fn add(&mut self, param: &str, ty: &Type) {
        if !matches!(ty, Type::Dynamic | Type::Unknown | Type::Nil) {
            let ty = match seal(ty) {
                Type::Optional(inner) => *inner,
                ty => ty,
            };
            self.seen.entry(param.to_string()).or_default().push(ty);
        }
        let both = match self.found.get(param) {
            None => ty.clone(),
            Some(first) => match join(first, ty) {
                Type::Dynamic | Type::Optional(_) if self.strict => first.clone(),
                both => both,
            },
        };
        self.found.insert(param.to_string(), both);
    }

    /// The parameters in `pattern` can be anything.
    fn give_up(&mut self, pattern: &Type) {
        match pattern {
            Type::Named(n) if self.params.iter().any(|p| &p.name == n) && !self.strict => self.add(n, &Type::Dynamic),
            Type::Optional(p) | Type::Slice(p) | Type::Array(p, _) => self.give_up(p),
            Type::Generic(n, ps) if matches!(n.as_str(), "list" | "map") => ps.iter().for_each(|p| self.give_up(p)),
            Type::Tuple(ps) => ps.iter().for_each(|p| self.give_up(p)),
            // The value has its own types, which the callee checks.
            _ => {}
        }
    }
}

impl MonoCtx {
    /// `actual` is the type of an argument for a parameter of type `pattern`.
    pub(super) fn learn(&self, pattern: &Type, actual: &Type, to: &mut Learned) {
        if let Type::Named(n) = pattern {
            if to.params.iter().any(|p| &p.name == n) && !(to.strict && matches!(actual, Type::Dynamic | Type::Nil)) {
                to.add(n, actual);
            }
            return;
        }
        match (pattern, actual) {
            (_, Type::Dynamic | Type::Unknown) => to.give_up(pattern),
            (Type::Optional(_), Type::Nil) => {}
            (Type::Optional(p), Type::Optional(a)) => self.learn(p, a, to),
            (Type::Optional(p), a) => self.learn(p, a, to),
            // The program may have tested it for nil.
            (p, Type::Optional(a)) => self.learn(p, a, to),
            (Type::Ptr(p), Type::Ptr(a)) | (Type::Slice(p), Type::Slice(a) | Type::Array(a, _)) => self.learn(p, a, to),
            (Type::Array(p, pl), Type::Array(a, al)) if pl == al => self.learn(p, a, to),
            (Type::Tuple(ps), Type::Tuple(xs)) if ps.len() == xs.len() => {
                ps.iter().zip(xs).for_each(|(p, a)| self.learn(p, a, to));
            }
            (Type::FnPtr { params: ps, ret: pr, .. }, Type::FnPtr { params: xs, ret: ar, .. }) if ps.len() == xs.len() => {
                ps.iter().zip(xs).for_each(|(p, a)| self.learn(p, a, to));
                self.learn(pr, ar, to);
            }
            (Type::Slice(p), Type::Generic(n, xs)) if container(actual) == Some("list") => match xs.first() {
                Some(a) => self.learn(p, a, to),
                None if n == LIST => {}
                None => to.give_up(pattern),
            },
            (Type::Generic(pn, ps), Type::Generic(an, xs)) if an.trim_start_matches('#') == pn => {
                if ps.len() == xs.len() {
                    ps.iter().zip(xs).for_each(|(p, a)| self.learn(p, a, to));
                }
            }
            (Type::Generic(pn, ps), Type::Named(an)) => {
                if container(actual) == Some(pn) {
                    return to.give_up(pattern);
                }
                let instance = self.instances.borrow().get(an).cloned();
                if let Some((_, xs)) = instance.filter(|(base, _)| base == pn) {
                    ps.iter().zip(&xs).for_each(|(p, a)| self.learn(p, a, to));
                }
            }
            _ => {}
        }
    }

    /// The types for the parameters, or the one that stays unknown where all
    /// must be known.
    pub(super) fn learned(&self, learned: &Learned) -> Result<Vec<Type>, String> {
        let types = learned.params.iter().map(|p| match learned.found.get(&p.name).map(seal) {
            Some(Type::Dynamic | Type::Nil) | None if learned.strict => Err(p.name.clone()),
            Some(Type::Nil) | None => Ok(Type::Dynamic),
            // Nil has no methods, so only the running program can tell.
            Some(Type::Optional(_)) if !learned.strict && !p.bounds.is_empty() => Ok(Type::Dynamic),
            Some(ty) => Ok(ty),
        });
        Ok(self.type_args(&types.collect::<Result<Vec<_>, _>>()?, learned.is_machine))
    }

    /// Every type that was seen for a parameter must have its bounds, also if
    /// the parameter is `any` in the end.
    pub(super) fn check_seen(&mut self, learned: &Learned, who: &str) -> Result<(), String> {
        for p in learned.params.iter().filter(|p| !p.bounds.is_empty()) {
            for ty in learned.seen.get(&p.name).into_iter().flatten().filter(|ty| !is_open(ty)) {
                let ty = self.resolve_concrete_type(ty)?;
                self.check_bounds(std::slice::from_ref(p), &[ty], who)?;
            }
        }
        Ok(())
    }

    // ----- names of types -----

    /// How deep instances of generic types are nested in `ty`.
    fn depth(&self, ty: &Type) -> usize {
        let deepest = |types: &[Type]| types.iter().map(|t| self.depth(t)).max().unwrap_or(0);
        match ty {
            Type::Named(n) => {
                let args = self.instances.borrow().get(n).map(|(_, args)| args.clone());
                args.map_or(0, |args| 1 + deepest(&args))
            }
            Type::Generic(_, args) | Type::Tuple(args) => 1 + deepest(args),
            Type::Ptr(t) | Type::Slice(t) | Type::Optional(t) | Type::Array(t, _) => self.depth(t),
            _ => 0,
        }
    }

    /// The types of an instance as its name has them.
    pub(super) fn type_args(&self, args: &[Type], is_machine: bool) -> Vec<Type> {
        // `int` and `i64` are one type, so they have one instance.
        let (int, float) = if is_machine { ("i64", "f64") } else { ("int", "float") };
        let one = |ty: &Type| match self.normal(ty) {
            ty if !is_machine && (is_open(&ty) || self.depth(&ty) > MAX_DEPTH) => Type::Dynamic,
            ty if is_named(&ty, &["int", "i64"]) => named(int),
            ty if is_named(&ty, &["float", "f64"]) => named(float),
            ty => ty,
        };
        args.iter().map(one).collect()
    }

    pub(super) fn is_generic_type(&self, name: &str) -> bool {
        self.generic_structs.contains_key(name) || self.generic_enums.contains_key(name)
    }

    /// The name of an instance, which `instances` leads back to its types.
    pub(super) fn instance(&self, name: &str, args: &[Type]) -> String {
        let mangled = mangle_name(name, args);
        self.instances.borrow_mut().entry(mangled.clone()).or_insert_with(|| (name.to_string(), args.to_vec()));
        mangled
    }

    /// `ty` with instances by their names, as `rewrite_type` leaves it. A place
    /// for `Box[any]` or `Box` takes every `Box`: `Generic("Box", [])`.
    pub(super) fn normal(&self, ty: &Type) -> Type {
        let all = |types: &[Type]| types.iter().map(|t| self.normal(t)).collect::<Vec<_>>();
        match ty {
            Type::Named(n) if self.hosted && self.is_generic_type(n) => Type::Generic(n.clone(), Vec::new()),
            Type::Generic(n, args) if self.is_generic_type(n) => {
                if args.is_empty() {
                    return ty.clone();
                }
                let is_machine = match self.generic_structs.get(n) {
                    Some(s) => self.is_strict_struct(s),
                    None => !self.hosted,
                };
                let args = self.type_args(args, is_machine);
                if self.hosted && args.contains(&Type::Dynamic) {
                    return Type::Generic(n.clone(), Vec::new());
                }
                Type::Named(self.instance(n, &args))
            }
            Type::Generic(n, args) => Type::Generic(n.clone(), all(args)),
            Type::Tuple(args) => Type::Tuple(all(args)),
            Type::Ptr(t) => Type::Ptr(Box::new(self.normal(t))),
            Type::Slice(t) => Type::Slice(Box::new(self.normal(t))),
            Type::Optional(t) => Type::Optional(Box::new(self.normal(t))),
            Type::Array(t, n) => Type::Array(Box::new(self.normal(t)), n.clone()),
            Type::FnPtr { abi, params, ret } => {
                Type::FnPtr { abi: abi.clone(), params: all(params), ret: Box::new(self.normal(ret)) }
            }
            Type::Unknown => Type::Dynamic,
            Type::Named(_) | Type::Dynamic | Type::Nil => ty.clone(),
        }
    }

    /// Low-level code, or a definition whose layout C or a device sees.
    pub(super) fn is_strict_fn(&self, f: &FnDef) -> bool {
        !self.hosted || crate::typecheck::is_low_level(f)
    }

    pub(super) fn is_strict_struct(&self, s: &StructDef) -> bool {
        !self.hosted || s.repr_c || s.packed || s.is_union || s.align.is_some()
    }

    // ----- types of expressions -----

    /// The type of `e`, before or after its generic names were replaced.
    /// `Dynamic` if it is not known.
    pub(super) fn infer(&self, e: &Expr, types: &Types) -> Type {
        let list = |item: Option<Type>| Type::Generic(LIST.into(), item.into_iter().collect());
        match e {
            Expr::Int(_) => named(INT),
            Expr::Float(_) => named(FLOAT),
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => named("i64"),
            Expr::Str(_) | Expr::FStr(_) => named("str"),
            Expr::Bool(_) => named("bool"),
            Expr::Nil => Type::Nil,
            Expr::Ident(n) => types.get(n).cloned().unwrap_or(Type::Dynamic),
            Expr::SelfExpr => types.get("self").cloned().unwrap_or(Type::Dynamic),
            Expr::Cast { ty, .. } => self.normal(ty),
            Expr::Unary { op: UnOp::Not, .. } => named("bool"),
            Expr::Unary { expr, .. } => match self.infer(expr, types) {
                ty if is_number(&seal(&ty)) => ty,
                _ => Type::Dynamic,
            },
            Expr::Deref(ptr) => match self.infer(ptr, types) {
                Type::Ptr(inner) => *inner,
                _ => Type::Dynamic,
            },
            Expr::Binary { op: BinOp::Coalesce, lhs, rhs } => match self.infer(lhs, types) {
                Type::Nil => self.infer(rhs, types),
                Type::Optional(l) => join(&l, &self.infer(rhs, types)),
                l => l,
            },
            Expr::Binary { op, lhs, rhs } => {
                let (l, r) = (seal(&self.infer(lhs, types)), seal(&self.infer(rhs, types)));
                match binary_type(*op, &l, &r, rhs) {
                    Type::Unknown => Type::Dynamic,
                    ty => ty,
                }
            }
            Expr::IfElse { then, els, .. } => join(&self.infer(then, types), &self.infer(els, types)),
            Expr::List(xs) => list(join_all(xs.iter().map(|x| self.infer(x, types)))),
            Expr::Map(kvs) => {
                let keys = join_all(kvs.iter().map(|(k, _)| self.infer(k, types)));
                let values = join_all(kvs.iter().map(|(_, v)| self.infer(v, types)));
                Type::Generic(MAP.into(), keys.into_iter().chain(values).collect())
            }
            Expr::ListComp { elem, var, iter, .. } => {
                let mut inner = types.clone();
                inner.insert(var.clone(), self.item(iter, types));
                list(Some(self.infer(elem, &inner)))
            }
            Expr::Slice { obj, .. } => match self.infer(obj, types) {
                Type::Array(item, _) => Type::Slice(item),
                ty @ Type::Slice(_) => ty,
                ty if is_named(&ty, &["str"]) || container(&ty) == Some("list") => ty,
                _ => Type::Dynamic,
            },
            Expr::Index { obj, .. } => self.item_of(self.infer(obj, types)),
            Expr::Field { obj, name } => {
                if let Some(ty) = self.variant(obj, name, &[], types) {
                    return ty;
                }
                match self.infer(obj, types) {
                    Type::Named(owner) => self.field(&owner, name),
                    _ => Type::Dynamic,
                }
            }
            Expr::Method { obj, name, args } => {
                if let Some(ty) = self.variant(obj, name, args, types) {
                    return ty;
                }
                match self.infer(obj, types) {
                    ty if is_named(&ty, &["str"]) => str_method_result(name).unwrap_or(Type::Dynamic),
                    ty if container(&ty).is_some() && name == "len" => named("i64"),
                    Type::Named(owner) => self.method(&owner, name).map_or(Type::Dynamic, |(_, ret)| ret),
                    _ => Type::Dynamic,
                }
            }
            Expr::Call { callee, args } => self.call(callee, &mut args.iter().map(|a| (None, a)), types),
            Expr::NamedCall { callee, args } => {
                self.call(callee, &mut args.iter().map(|(name, a)| (Some(name.as_str()), a)), types)
            }
            _ => Type::Dynamic,
        }
    }

    /// What a loop over `iter` gives.
    pub(super) fn item(&self, iter: &Expr, types: &Types) -> Type {
        match iter {
            Expr::Range { lo, hi } => {
                let ends = join(&self.infer(lo, types), &self.infer(hi, types));
                match is_int(&seal(&ends)) {
                    true => seal(&ends),
                    false => Type::Dynamic,
                }
            }
            Expr::Call { callee, .. } if matches!(&**callee, Expr::Ident(n) if n == "range" && !types.contains_key(n)) => {
                named("i64")
            }
            _ => match self.infer(iter, types) {
                ty if container(&ty) == Some("map") => Type::Dynamic,
                ty => self.item_of(ty),
            },
        }
    }

    fn item_of(&self, ty: Type) -> Type {
        match ty {
            ty if is_named(&ty, &["str"]) => ty,
            Type::Generic(n, items) if n.trim_start_matches('#') == "list" => items.first().map_or(Type::Dynamic, seal),
            Type::Slice(item) | Type::Array(item, _) => *item,
            _ => Type::Dynamic,
        }
    }

    /// `Reply.Good(x)`: the type of its enum.
    fn variant(&self, obj: &Expr, name: &str, args: &[Expr], types: &Types) -> Option<Type> {
        let (en, given) = named_with_types(obj)?;
        if types.contains_key(en) {
            return None;
        }
        if self.concrete_enum_names.contains(en) {
            return Some(named(en));
        }
        let def = self.generic_enums.get(en)?;
        if let Some(given) = given {
            return Some(self.normal(&Type::Generic(en.to_string(), given)));
        }
        let v = def.variants.iter().find(|v| v.name == name)?;
        let mut learned = Learned::new(&def.type_params, !self.hosted, self.strict);
        for (f, a) in v.fields.iter().zip(args) {
            self.learn(&f.ty, &self.infer(a, types), &mut learned);
        }
        Some(self.of_instance(en, &learned))
    }

    /// The type of a value that the constructor of an instance makes.
    fn of_instance(&self, name: &str, learned: &Learned) -> Type {
        self.learned(learned).map_or(Type::Dynamic, |args| Type::Named(self.instance(name, &args)))
    }

    /// Makes the types of a generic struct from the values of its fields.
    pub(super) fn learn_fields<'e>(
        &self,
        s: &StructDef,
        args: &mut dyn Iterator<Item = (Option<&'e str>, &'e Expr)>,
        types: &Types,
        learned: &mut Learned,
    ) {
        for (i, (name, a)) in args.enumerate() {
            let field = match name {
                Some(name) => s.fields.iter().find(|f| f.name == name),
                None => s.fields.get(i),
            };
            if let Some(f) = field {
                self.learn(&f.ty, &self.infer(a, types), learned);
            }
        }
    }

    fn call<'e>(
        &self,
        callee: &'e Expr,
        args: &mut dyn Iterator<Item = (Option<&'e str>, &'e Expr)>,
        types: &Types,
    ) -> Type {
        let Some((name, given)) = named_with_types(callee) else { return Type::Dynamic };
        if types.contains_key(name) {
            return Type::Dynamic;
        }
        if self.concrete_struct_names.contains(name) || self.instances.borrow().contains_key(name) {
            return named(name);
        }
        if let Some(s) = self.generic_structs.get(name) {
            let mut learned = Learned::new(&s.type_params, self.is_strict_struct(s), self.strict);
            if let Some(given) = given {
                return Type::Named(self.instance(name, &self.type_args(&given, learned.is_machine)));
            }
            self.learn_fields(s, args, types, &mut learned);
            return self.of_instance(name, &learned);
        }
        if let Some(f) = self.generic_fns.get(name) {
            let mut learned = Learned::new(&f.type_params, self.is_strict_fn(f), self.strict);
            for (p, (_, a)) in f.params.iter().zip(args).filter(|_| given.is_none()) {
                self.learn(&p.ty, &self.infer(a, types), &mut learned);
            }
            let Ok(given) = given.map_or_else(|| self.learned(&learned), Ok) else { return Type::Dynamic };
            let env = f.type_params.iter().map(|p| p.name.clone()).zip(given).collect();
            return result_of(f).map_or(Type::Dynamic, |ret| self.normal(&subst_type(ret, &env)));
        }
        match self.fns.get(name) {
            Some((_, ret)) => self.normal(ret),
            None => function_result(name).unwrap_or(Type::Dynamic),
        }
    }

    /// The fields of a struct or an instance, with their types.
    pub(super) fn fields(&self, owner: &str) -> Vec<(String, Type)> {
        let all = |s: &StructDef, env: &HashMap<String, Type>| {
            s.fields.iter().map(|f| (f.name.clone(), self.normal(&subst_type(&f.ty, env)))).collect()
        };
        if let Some(fields) = self.fields_of.get(owner) {
            return fields.iter().map(|(n, ty)| (n.clone(), self.normal(ty))).collect();
        }
        let Some((base, args)) = self.instances.borrow().get(owner).cloned() else { return Vec::new() };
        let Some(s) = self.generic_structs.get(&base) else { return Vec::new() };
        all(s, &s.type_params.iter().map(|p| p.name.clone()).zip(args).collect())
    }

    fn field(&self, owner: &str, name: &str) -> Type {
        self.fields(owner).into_iter().find(|(n, _)| n == name).map_or(Type::Dynamic, |(_, ty)| ty)
    }

    /// The types of the parameters of a method after `self`, and of its result.
    pub(super) fn method(&self, owner: &str, name: &str) -> Option<Signature> {
        let own = HashMap::from([("Self".to_string(), named(owner))]);
        let ty = |ty: &Type| self.normal(&subst_type(ty, &own));
        let (params, ret) = match self.inst_structs.get(owner) {
            Some(s) => signature(s.methods.iter().find(|m| m.name == name)?),
            None => self.methods.get(&(owner.to_string(), name.to_string()))?.clone(),
        };
        Some((params.iter().map(ty).collect(), ty(&ret)))
    }
}

/// The types of the parameters after `self`, and of what a call gives.
pub(super) fn signature(f: &FnDef) -> Signature {
    let params = f.params.iter().filter(|p| p.name != "self").map(|p| p.ty.clone()).collect();
    (params, result_of(f).cloned().unwrap_or(Type::Dynamic))
}

/// `f`, `f[int]` or `f[int, str]`: the name, and the types if they are there.
fn named_with_types(e: &Expr) -> Option<(&str, Option<Vec<Type>>)> {
    match e {
        Expr::Ident(n) => Some((n, None)),
        Expr::TypeApp { callee, type_args } => match &**callee {
            Expr::Ident(n) => Some((n, Some(type_args.clone()))),
            _ => None,
        },
        Expr::Index { obj, index } => match &**obj {
            Expr::Ident(n) => Some((n, Some(vec![expr_to_type(index).ok()?]))),
            _ => None,
        },
        _ => None,
    }
}

/// What a call gives, if the function says so. A call of an async function or
/// a generator gives something else.
fn result_of(f: &FnDef) -> Option<&Type> {
    let is_plain = !f.is_async && !yields(&f.body) && f.ret != Type::Unknown;
    is_plain.then_some(&f.ret)
}

fn yields(block: &[Stmt]) -> bool {
    block.iter().any(|s| matches!(s, Stmt::Yield(_)) || variables::parts(s).1.into_iter().any(yields))
}
