//! The name of a struct or an enum variant in a program: `P(1, 2)`, `P` as a
//! function that makes a value, and `P.origin()`.
use super::dynamic::internal_name;
use super::known::{shown, Kind, Signature, Signatures};
use super::{NAMED, Pass};
use crate::ast::*;
use std::collections::HashMap;

/// The error for a call that leaves out fields of a struct. `places` holds the
/// fields that have a value, `count` is the number of values in the call.
pub(super) fn missing_fields<T>(sig: &Signature, places: &[Option<T>], count: usize) -> String {
    let what = shown(&sig.name);
    let names: Vec<&str> = sig.params.iter().map(|p| p.name.as_str()).collect();
    let missing: Vec<&str> =
        places.iter().zip(&sig.params).filter(|(v, p)| v.is_none() && !p.optional).map(|(_, p)| p.name.as_str()).collect();
    let values = if names.len() == 1 { "value" } else { "values" };
    let missing = missing.join(", ");
    format!(
        "`{what}` needs {} {values} ({}), got {count}; give {missing}, or a default value in the struct",
        names.len(),
        names.join(", ")
    )
}

/// Make functions of the methods without a `self`, which `P.name()` calls.
pub(super) fn take_statics(prog: &mut Program, known: &mut Signatures) {
    let mut functions = Vec::new();
    let mut declared = HashMap::new();
    for item in prog.iter() {
        let (owner, params) = match item {
            Item::Struct(s) => (&s.name, &s.type_params),
            Item::Enum(e) => (&e.name, &e.type_params),
            _ => continue,
        };
        for p in params {
            declared.insert((owner.clone(), p.name.clone()), p.clone());
        }
    }
    for item in prog.iter_mut() {
        let Item::Struct(s) = item else { continue };
        let (methods, statics) = std::mem::take(&mut s.methods)
            .into_iter()
            .partition::<Vec<_>, _>(|m: &FnDef| s.trait_name.is_some() || m.params.iter().any(|p| p.name == "self"));
        s.methods = methods;
        for mut f in statics {
            let internal = internal_name(&s.name, &f.name);
            known.statics.insert((s.name.clone(), f.name), internal.clone());
            f.name = internal;
            f.is_method = false;
            // `impl Box[T]` gives its functions the parameter `T`.
            let of_struct = s.target_type_args.iter().filter_map(|t| match t {
                Type::Named(t) => declared.get(&(s.name.clone(), t.clone())).cloned(),
                _ => None,
            });
            f.type_params.splice(0..0, of_struct);
            functions.push(Item::Fn(f));
        }
    }
    prog.splice(0..0, functions);
}

/// `fn(a, b) = call([a, b])`.
fn maker(count: usize, call: impl FnOnce(Vec<Expr>) -> Expr) -> Expr {
    let params: Vec<String> = (0..count).map(|i| format!("#value_{i}")).collect();
    let args = params.iter().cloned().map(Expr::Ident).collect();
    Expr::Lambda { params, body: vec![Stmt::Return(Some(call(args)))] }
}

/// The name in `P`, `P[int]` and `P[int, str]`.
fn base(e: &mut Expr) -> Option<&mut String> {
    match e {
        Expr::Ident(name) => Some(name),
        Expr::Index { obj, .. } => base(obj),
        Expr::TypeApp { callee, .. } => base(callee),
        _ => None,
    }
}

impl Pass<'_> {
    /// The struct or enum that `P`, `P[int]` or `P[int, str]` names.
    pub(super) fn type_name<'e>(&self, e: &'e Expr) -> Option<&'e str> {
        match e {
            Expr::Ident(name) => (self.known.is_type(name) && self.binding(name).is_none()).then_some(name),
            Expr::Index { obj, .. } => match &**obj {
                Expr::Ident(_) => self.type_name(obj),
                _ => None,
            },
            Expr::TypeApp { callee, .. } => self.type_name(callee),
            _ => None,
        }
    }

    /// The name of a struct as a value: a function of its fields without a
    /// default.
    pub(super) fn struct_value(&mut self, e: &mut Expr) {
        let Some(name) = self.type_name(e).filter(|name| *name != NAMED) else { return };
        self.enum_alone(name);
        let Some(sig) = self.global(name).filter(|s| s.kind == Kind::Struct).cloned() else { return };
        let needed: Vec<usize> = (0..sig.params.len()).filter(|i| sig.params[*i].default.is_none()).collect();
        let callee = Box::new(e.clone());
        *e = maker(needed.len(), |values| Expr::NamedCall {
            callee,
            args: needed.iter().map(|i| sig.params[*i].name.clone()).zip(values).collect(),
        });
        let Expr::Lambda { body, .. } = e else { return };
        let Some(Stmt::Return(Some(call))) = body.first_mut() else { return };
        self.named_call(call);
    }

    /// `Shape` and `Shape(1)`: only its variants are values.
    pub(super) fn enum_alone(&mut self, name: &str) {
        let Some(variants) = self.known.enums.get(name).filter(|_| self.binding(name).is_none()) else { return };
        let what = shown(name);
        let forms: Vec<String> = variants.iter().map(|v| format!("`{what}.{v}`")).collect();
        self.fail(format!("`{what}` is an enum and not a value; write one of its variants: {}", forms.join(", ")));
    }

    /// `Shape.Circle` as a value, and `P.origin` without a call.
    pub(super) fn member_value(&mut self, e: &mut Expr) {
        let Expr::Field { obj, name } = &*e else { return };
        let Some(owner) = self.type_name(obj) else { return };
        if let Some(function) = self.static_function(obj, name) {
            *e = function;
            return;
        }
        let Some(sig) = self.known.variant(owner, name) else {
            self.fail(self.no_member(owner, name));
            return;
        };
        if sig.params.is_empty() {
            return;
        }
        let (obj, name) = (obj.clone(), name.clone());
        *e = maker(sig.params.len(), |args| Expr::Method { obj, name, args });
    }

    /// Why a comparison with `e` is a mistake, if `e` stands for a function
    /// that makes values and not for a value.
    pub(super) fn not_comparable(&self, e: &Expr) -> Option<String> {
        match e {
            Expr::Ident(name) if self.global(name)?.kind == Kind::Struct => {
                let what = shown(name);
                Some(format!("`{what}` is a struct and not a value; compare the name of the type: `type(v) == \"{what}\"`"))
            }
            Expr::Field { obj, name } => {
                let Expr::Ident(owner) = &**obj else { return None };
                let sig = self.known.variant(owner, name).filter(|s| self.binding(owner).is_none() && !s.params.is_empty())?;
                let fields: Vec<&str> = sig.params.iter().map(|p| p.name.as_str()).collect();
                let variant = format!("{}.{name}", shown(owner));
                Some(format!(
                    "`{variant}` holds values, so `==` needs them as well; test for the variant with `if let {variant}({}) = v:`",
                    fields.join(", ")
                ))
            }
            _ => None,
        }
    }

    /// `P.origin()`, where `P` is a struct.
    pub(super) fn static_call(&mut self, e: &mut Expr) {
        let Expr::Method { obj, name, args } = e else { return };
        let Some(owner) = self.type_name(obj) else { return };
        if let Some(function) = self.static_function(obj, name) {
            *e = Expr::Call { callee: Box::new(function), args: std::mem::take(args) };
            self.call(e);
            return;
        }
        let message = self.no_member(owner, name);
        self.fail(message);
    }

    /// The function `of` in `P.of`, and with the types in `P[int].of`.
    fn static_function(&self, of: &Expr, name: &str) -> Option<Expr> {
        let internal = self.known.statics.get(&(self.type_name(of)?.to_string(), name.to_string()))?;
        let mut function = of.clone();
        *base(&mut function)? = internal.clone();
        Some(function)
    }

    /// The error for `owner.name`, where `owner` is a struct or an enum.
    fn no_member(&self, owner: &str, name: &str) -> String {
        let what = shown(owner);
        if self.known.method_of(owner, name).is_some() {
            format!("`{name}` needs a value of `{what}` before the `.`, as in `p.{name}()` after `let p = …`")
        } else if let Some(variants) = self.known.enums.get(owner) {
            crate::variants::unknown(what, name, &variants.iter().map(String::as_str).collect::<Vec<_>>())
        } else {
            format!("`{what}` has no function `{name}`; its name makes a value: write `{what}(…)`")
        }
    }
}
