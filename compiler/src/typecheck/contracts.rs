//! Checks of annotations that wait until the program runs.
//!
//! `check` decides which values need one. This module writes the calls into the
//! program: `#types.check(value, want, place, expected)` returns the value or
//! raises, and `#types.field(value, struct, owners, place)` does the same for a
//! field of a struct that is only known then. `want` is the type in a short
//! form that `fits` here and `lumen_types_check` in the C runtime read:
//!
//! | Form | Type |
//! | --- | --- |
//! | `i` `f` `s` `b` `n` | int, float (or int), str, bool, nil |
//! | `l` `m` | a list or map with any items |
//! | `L` item, `M` key value | `list[T]`, `map[K, V]` |
//! | `T` item... `)` | a tuple |
//! | `S` name `;` | a struct |
//! | `?` type | the type or nil |
//! | `*` | anything |
use super::check::{fmt_ty, is_float_name, is_int_name};
use crate::ast::*;
use crate::compound::is_compound;
use crate::builtin_names::{children, parts, Part};
use crate::interp::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(super) enum Site {
    Value { want: Type, place: String },
    /// A field of one of these structs, each with the type of the field.
    Field { owners: Vec<(String, Type)>, place: String },
}

/// A function or a method of the struct.
type Function = (Option<String>, String);

/// What `check` found.
#[derive(Default)]
pub(super) struct Found {
    /// By the address of the value. The program does not move in between.
    pub(super) sites: HashMap<usize, Site>,
    /// Parameters that some caller may give a wrong value.
    parameters: HashSet<(Function, usize)>,
    /// Functions that may end without a `return`, and their declared result.
    pub(super) open_ends: HashMap<Function, Type>,
    /// Any function may get a wrong value.
    pub(super) all_functions: bool,
}

/// The arguments of the check of a stored field: the value, the struct, the
/// structs that have the field, and the place for the error.
pub(crate) fn field_check(value: &mut Expr) -> Option<&mut Vec<Expr>> {
    match value {
        Expr::Method { obj, name, args } if name == "field" && matches!(&**obj, Expr::Ident(m) if m == "#types") => Some(args),
        _ => None,
    }
}

impl Found {
    pub(super) fn unproven(&mut self, owner: Option<&str>, name: &str, parameter: usize) {
        self.parameters.insert(((owner.map(str::to_string), name.to_string()), parameter));
    }
}

pub(super) fn address(e: &Expr) -> usize {
    e as *const Expr as usize
}

/// A value of such a struct may also be C memory: a cbuf or a returned struct.
pub(super) fn is_c_memory(s: &StructDef) -> bool {
    s.repr_c || s.packed || s.is_union
}

/// The short form of `ty`, or `None` if every value may stand there. `is_struct`
/// says whether a name is a struct (or an enum with payloads, which becomes
/// one) or an enum without, whose values are strings.
pub(super) fn descriptor(ty: &Type, is_struct: &dyn Fn(&str) -> Option<bool>) -> Option<String> {
    let any = |ty: &Type| descriptor(ty, is_struct).unwrap_or_else(|| "*".into());
    Some(match ty {
        Type::Named(n) if is_int_name(n) => "i".into(),
        Type::Named(n) if is_float_name(n) => "f".into(),
        Type::Named(n) => match (n.as_str(), is_struct(n)) {
            (_, Some(true)) => format!("S{n};"),
            (_, Some(false)) | ("str", _) => "s".into(),
            ("bool", _) => "b".into(),
            ("list", _) => "l".into(),
            ("map", _) => "m".into(),
            _ => return None,
        },
        Type::Generic(n, items) if items.is_empty() => match is_struct(n) {
            Some(false) => "s".into(),
            _ => format!("G{n};"),
        },
        Type::Optional(inner) => format!("?{}", descriptor(inner, is_struct)?),
        Type::Tuple(items) => format!("T{})", items.iter().map(any).collect::<String>()),
        Type::Generic(n, items) if n == "list" && items.len() == 1 => format!("L{}", any(&items[0])),
        Type::Generic(n, items) if n == "map" && items.len() == 2 => format!("M{}{}", any(&items[0]), any(&items[1])),
        Type::Nil => "n".into(),
        _ => return None,
    })
}

// ----- writing the checks -----

struct Insert<'a> {
    found: &'a Found,
    /// Structs and enums, see `descriptor`.
    types: HashMap<String, bool>,
    /// For names of temporaries.
    count: usize,
}

pub(super) fn insert(prog: &mut Program, found: &Found) {
    let mut types = HashMap::new();
    for item in prog.iter() {
        match item {
            Item::Struct(s) if !s.fields.is_empty() && !is_c_memory(s) => {
                types.insert(s.name.clone(), true);
            }
            Item::Enum(e) => {
                types.insert(e.name.clone(), e.variants.iter().any(|v| !v.fields.is_empty()));
            }
            _ => {}
        }
    }
    let mut pass = Insert { found, types, count: 0 };
    let mut out = Vec::with_capacity(prog.len());
    // First all values, while they are where `check` saw them.
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => pass.values(&mut f.body),
            Item::Struct(s) => s.methods.iter_mut().for_each(|m| pass.values(&mut m.body)),
            Item::Static { value, .. } => pass.value(value),
            Item::Stmt(s) => pass.values(std::slice::from_mut(s)),
            _ => {}
        }
    }
    for mut item in prog.drain(..) {
        match &mut item {
            Item::Fn(f) => pass.function(f, None),
            Item::Struct(s) => {
                let StructDef { name, methods, .. } = s;
                methods.iter_mut().for_each(|m| pass.function(m, Some(name)));
            }
            Item::Stmt(_) => {
                let Item::Stmt(s) = item else { unreachable!("matched above") };
                let mut run = vec![s];
                pass.stores(&mut run);
                out.extend(run.into_iter().map(Item::Stmt));
                continue;
            }
            _ => {}
        }
        out.push(item);
    }
    *prog = out;
}

fn text(s: String) -> Expr {
    Expr::Str(Arc::new(s.into()))
}

fn call(name: &str, args: Vec<Expr>) -> Expr {
    Expr::Method { obj: Box::new(Expr::Ident("#types".into())), name: name.into(), args }
}

impl Insert<'_> {
    fn descriptor(&self, ty: &Type) -> Option<String> {
        descriptor(ty, &|n| self.types.get(n).copied())
    }

    /// `value`, checked.
    fn checked(&self, value: Expr, want: &Type, place: &str) -> Expr {
        match self.descriptor(want) {
            Some(form) => {
                let shown = crate::imports::demangle_message(&fmt_ty(want));
                call("check", vec![value, text(form), text(place.to_string()), text(shown)])
            }
            None => value,
        }
    }

    fn values(&mut self, block: &mut [Stmt]) {
        for s in block {
            for part in parts(s) {
                match part {
                    Part::Expr(e) => self.value(e),
                    Part::Block(b) => self.values(b),
                }
            }
        }
    }

    fn value(&mut self, e: &mut Expr) {
        let site = self.found.sites.get(&address(e));
        match e {
            Expr::Lambda { body, .. } => self.values(body),
            _ => children(e, &mut |c| self.value(c)),
        }
        match site {
            Some(Site::Value { want, place }) => {
                let value = std::mem::replace(e, Expr::Nil);
                *e = self.checked(value, want, place);
            }
            Some(Site::Field { owners, place }) => {
                let owners: String = owners
                    .iter()
                    .filter_map(|(s, ty)| {
                        let shown = crate::imports::demangle_message(&fmt_ty(ty));
                        Some(format!("{s};{};{shown};", self.descriptor(ty)?))
                    })
                    .collect();
                let value = std::mem::replace(e, Expr::Nil);
                // `stores` puts the struct in the place of the nil.
                *e = call("field", vec![value, Expr::Nil, text(owners), text(place.clone())]);
            }
            None => {}
        }
    }

    /// Give the checks of fields the struct that the statement assigns to.
    fn stores(&mut self, block: &mut Vec<Stmt>) {
        let mut out = Vec::with_capacity(block.len());
        for mut s in block.drain(..) {
            for part in blocks(&mut s) {
                self.stores(part);
            }
            if let Stmt::Assign { target: Expr::Field { obj, .. }, value } = &mut s {
                self.store(obj, value, &mut out);
            }
            out.push(s);
        }
        *block = out;
    }

    /// `obj.name = value`. Statements that must come first go to `out`.
    fn store(&mut self, obj: &mut Expr, value: &mut Expr, out: &mut Vec<Stmt>) {
        let Some(args) = field_check(value) else { return };
        // `obj.name += value` finds its struct first, see compound.rs.
        if !is_compound(out) && !matches!(obj, Expr::Ident(_) | Expr::SelfExpr) {
            // The value comes first, then the struct, once.
            let names = [format!("#value{}", self.count), format!("#struct{}", self.count)];
            self.count += 1;
            for (name, e) in names.into_iter().zip([&mut args[0], &mut *obj]) {
                let value = std::mem::replace(e, Expr::Ident(name.clone()));
                out.push(Stmt::Let { name, mutable: false, ty: Type::Unknown, value });
            }
        }
        args[1] = obj.clone();
    }

    fn function(&mut self, f: &mut FnDef, owner: Option<&String>) {
        self.stores(&mut f.body);
        if f.abi.is_some() || ["nogc", "gpu", "gpu_device"].iter().any(|a| f.has_attr(a)) {
            return;
        }
        let place = owner.map_or_else(|| f.name.clone(), |s| format!("{s}.{}", f.name));
        let place = crate::imports::demangle_message(&place);
        let key = (owner.cloned(), f.name.clone());
        if let Some(want) = self.found.open_ends.get(&key) {
            let end = self.checked(Expr::Nil, want, &format!("return from '{place}'"));
            if !matches!(end, Expr::Nil) {
                f.body.push(Stmt::Return(Some(end)));
            }
        }
        let mut first = Vec::new();
        for (i, p) in f.params.iter().enumerate().filter(|(_, p)| p.name != "self") {
            if !self.found.all_functions && !self.found.parameters.contains(&(key.clone(), i)) {
                continue;
            }
            let want = match (&p.ty, owner) {
                (Type::Named(n), Some(s)) if n == "Self" => Type::Named(s.clone()),
                (ty, _) => ty.clone(),
            };
            let place = format!("'{}' of '{place}'", crate::imports::source_name(&p.name));
            let check = self.checked(Expr::Ident(p.name.clone()), &want, &place);
            if !matches!(check, Expr::Ident(_)) {
                first.push(Stmt::ExprStmt(check));
            }
        }
        f.body.splice(0..0, first);
    }
}

/// The blocks inside a statement, and those of its lambdas.
fn blocks(s: &mut Stmt) -> Vec<&mut Vec<Stmt>> {
    match s {
        Stmt::If { then, elifs, els, .. } => {
            let mut out = vec![then];
            out.extend(elifs.iter_mut().map(|(_, b)| b));
            out.extend(els.iter_mut());
            out
        }
        Stmt::While { body, .. } | Stmt::For { body, .. } => vec![body],
        Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => vec![b],
        Stmt::Try { body, catch_body, .. } => vec![body, catch_body],
        _ => Vec::new(),
    }
}

// ----- the checks of the interpreters -----

/// The rest of `form` after its first type.
fn skip(form: &str) -> &str {
    let rest = &form[1..];
    match form.as_bytes()[0] {
        b'L' | b'?' => skip(rest),
        b'M' => skip(skip(rest)),
        b'T' => {
            let mut rest = rest;
            while !rest.starts_with(')') {
                rest = skip(rest);
            }
            &rest[1..]
        }
        b'S' | b'G' => &rest[rest.find(';').map_or(rest.len(), |i| i + 1)..],
        _ => rest,
    }
}

/// How many items of lists and maps one check looks at, so that a call with a
/// long list takes no longer than one with a short list. `CHECKED_ITEMS` in
/// contracts.c is the same.
const CHECKED_ITEMS: usize = 8;

/// What does not fit `form`, and where in `v` it is. `left` counts the items
/// that the check may still look at.
fn misfit(v: &Value, form: &str, left: &mut usize) -> Option<(String, String)> {
    let rest = &form[1..];
    let at = |place: String, inner: Option<(String, String)>| inner.map(|(what, path)| (what, place + &path));
    let fits = match (form.as_bytes()[0], v) {
        (b'*', _) | (b'?' | b'n', Value::Nil) => true,
        (b'?', v) => return misfit(v, rest, left),
        (b'i', Value::Int(_)) | (b'f', Value::Float(_) | Value::Int(_)) => true,
        (b's', Value::Str(_)) | (b'b', Value::Bool(_)) => true,
        (b'l', Value::List(_)) | (b'm', Value::Map(_)) => true,
        (b'S', Value::Struct { name, .. }) => rest.split(';').next() == Some(&**name),
        // Any instance of a generic type.
        (b'G', Value::Struct { name, .. }) => rest.split(';').next() == Some(crate::imports::generic_name(name)),
        (b'L', Value::List(items)) => {
            for (i, x) in items.borrow().iter().enumerate() {
                if *left == 0 {
                    break;
                }
                *left -= 1;
                if let Some(found) = at(format!("[{i}]"), misfit(x, rest, left)) {
                    return Some(found);
                }
            }
            return None;
        }
        (b'T', Value::List(items)) => {
            let (items, mut want) = (items.borrow(), rest);
            for (i, x) in items.iter().enumerate() {
                if want.starts_with(')') {
                    break;
                }
                if let Some(found) = at(format!("[{i}]"), misfit(x, want, left)) {
                    return Some(found);
                }
                want = skip(want);
                if i + 1 == items.len() && want.starts_with(')') {
                    return None;
                }
            }
            if items.is_empty() && want.starts_with(')') {
                return None;
            }
            return Some((format!("{} values", items.len()), String::new()));
        }
        (b'M', Value::Map(entries)) => {
            let values = skip(rest);
            let entries = entries.borrow();
            for (k, x) in entries.iter() {
                if *left == 0 {
                    break;
                }
                *left -= 1;
                if let Some((what, _)) = misfit(k, rest, left) {
                    return Some((format!("{what} as a key"), String::new()));
                }
                let key = match k {
                    Value::Str(s) => format!("[\"{s}\"]"),
                    k => format!("[{k}]"),
                };
                if let Some(found) = at(key, misfit(x, values, left)) {
                    return Some(found);
                }
            }
            return None;
        }
        _ => false,
    };
    (!fits).then(|| {
        let other = match v {
            Value::Struct { name, .. } if form.starts_with('S') => {
                let generic = crate::imports::generic_name(name);
                rest.strip_prefix(generic).is_some_and(|types| types.starts_with(crate::imports::INSTANCE))
            }
            _ => false,
        };
        let types = if other { " with other types" } else { "" };
        (format!("'{}'{types}", type_name(v)), String::new())
    })
}

fn type_name(v: &Value) -> String {
    match v {
        Value::Int(_) => "int".into(),
        Value::Float(_) => "float".into(),
        Value::Str(_) => "str".into(),
        Value::Bool(_) => "bool".into(),
        Value::Nil => "nil".into(),
        Value::List(_) => "list".into(),
        Value::Map(_) => "map".into(),
        Value::Func(..) => "fn".into(),
        Value::Struct { name, .. } => crate::imports::source_name(name).to_string(),
        Value::CBuf(_) => "cbuf".into(),
    }
}

/// `#types.check(value, want, place, expected)`.
pub(crate) fn check(v: &Value, want: &str, place: &dyn Fn() -> String, expected: &dyn Fn() -> String) -> Result<Value, String> {
    match misfit(v, want, &mut { CHECKED_ITEMS }) {
        None => Ok(v.clone()),
        Some((found, path)) => {
            let at = if path.is_empty() { String::new() } else { format!(" at {path}") };
            let help = match found.as_str() {
                "'nil'" if path.is_empty() => format!("; write `{}?` for a value that may be nil", expected()),
                _ => String::new(),
            };
            Err(format!("type error in {}: expected '{}', found {found}{at}{help}", place(), expected()))
        }
    }
}

/// `#types.field(value, struct, owners, place)`.
pub(crate) fn check_field(v: &Value, owner: &Value, owners: &str, place: &dyn Fn() -> String) -> Result<Value, String> {
    if let Value::Struct { name, .. } = owner {
        let mut rest = owners;
        while let Some((s, after)) = rest.split_once(';') {
            let end = skip(after);
            let shown = &end[1..];
            let stop = shown.find(';').unwrap_or(shown.len());
            if s == &**name {
                return check(v, after, place, &|| shown[..stop].to_string());
            }
            rest = &shown[(stop + 1).min(shown.len())..];
        }
    }
    Ok(v.clone())
}
