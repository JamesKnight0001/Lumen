//! Calls of a method that several structs have with other parameters, when only
//! the running program knows the receiver: `m.send(text)` where one `send`
//! takes `*lines` and the other `text`.
//!
//! Each struct gets a method for the form of the call, which puts the
//! arguments in order for the struct's own method:
//!
//! ```text
//! fn send'(self, a): return self.send([a])     # in the struct with *lines
//! fn send'(self, a): return self.send(a)       # in the other one
//! ```
//!
//! The call is `m.send'(text)` then, so the engines choose by the receiver as
//! for every method. Where the arguments are wrong for a struct, its method
//! raises the error that a call on a known receiver gets at compile time.
use super::known::{self, Kind, Signature};
use super::{bind, name_of, named, named_value, Pass};
use crate::ast::*;
use crate::interp::{LIST_METHODS, MAP_METHODS, STR_METHODS};
use std::collections::HashMap;

/// How one argument is written.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Form {
    Plain,
    /// `*xs`
    Spread,
    /// `name=value`
    Named(String),
}

/// The method names that calls of one form use, and the methods to add.
#[derive(Default)]
pub(super) struct Adapters {
    names: HashMap<(String, Vec<Form>), String>,
    pub methods: Vec<(String, FnDef)>,
}

/// The kinds of built-in values with a method `name`, as `type(v)` names them.
fn builtin_kinds(name: &str) -> Vec<&'static str> {
    let lists = [("list", LIST_METHODS), ("map", MAP_METHODS), ("str", STR_METHODS)];
    let kinds: Vec<&str> = lists.iter().filter(|(_, m)| m.contains(&name)).map(|(kind, _)| *kind).collect();
    if kinds.is_empty() && (0..=8).any(|n| crate::dispatch::Resolver::is_builtin_method(name, n)) {
        return vec!["list", "map", "str"];
    }
    kinds
}

/// Whether a value of a built-in type has a method `name`.
pub(super) fn is_builtin(name: &str) -> bool {
    !builtin_kinds(name).is_empty()
}

/// A name for the compiler's own function that errors show as `name`. It
/// follows from `key`, so it is the same in every run and every input of the
/// REPL (FNV-1a).
pub(super) fn internal_name(key: &str, name: &str) -> String {
    let add = |n: u64, b: u8| (n ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    let number = key.bytes().fold(0xcbf2_9ce4_8422_2325, add);
    // `demangle_message` turns it into `name`.
    format!("__lm_m0{number}__{name}")
}

fn key_of(forms: &[Form]) -> String {
    let part = |form: &Form| match form {
        Form::Plain => ".".to_string(),
        Form::Spread => "*".to_string(),
        Form::Named(name) => format!("{name}="),
    };
    forms.iter().map(part).collect()
}

/// An `impl` block for a struct of an earlier input of the REPL.
pub(super) fn impl_block(owner: String, method: FnDef) -> Item {
    Item::Struct(StructDef {
        name: owner,
        type_params: Vec::new(),
        trait_name: None,
        target_type_args: Vec::new(),
        fields: Vec::new(),
        methods: vec![method],
        is_pub: false,
        repr_c: false,
        packed: false,
        align: None,
        is_union: false,
        attrs: Vec::new(),
    })
}

impl Pass<'_> {
    /// `e` is a call of a method of `candidates`, on a receiver of any type.
    pub(super) fn dynamic(&mut self, e: &mut Expr, candidates: &[(String, Signature)]) -> Result<(), String> {
        let Expr::Method { obj, name, args } = e else { return Ok(()) };
        let packs = candidates.iter().any(|(_, sig)| sig.rest().is_some());
        let forms: Vec<Form> = args
            .iter()
            .map(|a| match name_of(a) {
                Some(name) => Form::Named(name),
                None if packs && matches!(a, Expr::Deref(list) if matches!(**list, Expr::Ident(_))) => Form::Spread,
                None => Form::Plain,
            })
            .collect();
        let targets = self.known.with_implementors(candidates);
        let kinds = builtin_kinds(name);
        let adapter = self.adapter(name, &forms, args, &targets, kinds.is_empty())?;

        // What the built-in types do with the call.
        let sort = forms.iter().any(|f| matches!(f, Form::Named(_)))
            && known::builtin_method(name).is_some_and(|sig| sig.kind == Kind::Sort);
        let plain = forms.iter().all(|f| *f == Form::Plain);
        let kind_of = self.known.helper("__kind").unwrap_or_else(|| "type".into());
        let place = |a: &Expr| if name_of(a).is_some() { bind::place_of(a) } else { String::new() };
        let places: Vec<String> = args.iter().map(place).collect();
        let values: Vec<Expr> = args
            .drain(..)
            .zip(&forms)
            .map(|(mut arg, form)| match form {
                Form::Plain => arg,
                Form::Spread => match arg {
                    Expr::Deref(list) => *list,
                    other => other,
                },
                Form::Named(_) => std::mem::replace(named_value(&mut arg).expect("a named argument"), Expr::Nil),
            })
            .collect();
        let method = std::mem::take(name);
        let receiver = std::mem::replace(&mut **obj, Expr::Nil);
        if kinds.is_empty() || !(plain || sort) {
            *e = Expr::Method { obj: Box::new(receiver), name: adapter, args: values };
            return Ok(());
        }

        // `r.send'(a) if type(r) != "list" else r.send(a)`, with `r` and `a`
        // evaluated once.
        let simple = |e: &Expr| {
            matches!(e, Expr::Ident(_) | Expr::SelfExpr | Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Nil)
        };
        let mut held = Vec::new();
        let id = self.temps;
        self.temps += 1;
        let mut hold = |value: Expr| {
            if simple(&value) {
                return value;
            }
            let name = format!("#given{id}_{}", held.len());
            held.push((name.clone(), value));
            Expr::Ident(name)
        };
        let receiver = hold(receiver);
        let values: Vec<Expr> = values.into_iter().map(&mut hold).collect();
        let is_kind = |kind: &str| Expr::Binary {
            op: BinOp::Eq,
            lhs: Box::new(Expr::Call {
                callee: Box::new(Expr::Ident(kind_of.clone())),
                args: vec![receiver.clone()],
            }),
            rhs: Box::new(Expr::Str(std::sync::Arc::new(kind.into()))),
        };
        let test = kinds.iter().map(|kind| is_kind(kind)).reduce(|a, b| Expr::Binary {
            op: BinOp::Or,
            lhs: Box::new(a),
            rhs: Box::new(b),
        });
        let builtin_args = values.iter().zip(&forms).zip(&places).map(|((value, form), place)| match form {
            Form::Named(name) => named(place, name.clone(), value.clone()),
            _ => value.clone(),
        });
        let mut builtin = Expr::Method {
            obj: Box::new(receiver.clone()),
            name: method,
            args: builtin_args.collect(),
        };
        if sort {
            self.sort_call(&mut builtin);
        }
        let choice = Expr::IfElse {
            cond: Box::new(test.expect("a kind")),
            then: Box::new(builtin),
            els: Box::new(Expr::Method {
                obj: Box::new(receiver),
                name: adapter,
                args: values,
            }),
        };
        *e = if held.is_empty() {
            choice
        } else {
            let (params, args) = held.into_iter().unzip();
            Expr::Call {
                callee: Box::new(Expr::Lambda { params, body: vec![Stmt::Return(Some(choice))] }),
                args,
            }
        };
        Ok(())
    }

    /// The name of the method that takes arguments of `forms` for `method`. It
    /// is an error if no struct can take them, unless `fallible`.
    fn adapter(
        &mut self,
        method: &str,
        forms: &[Form],
        args: &[Expr],
        targets: &[(String, Signature)],
        needs_struct: bool,
    ) -> Result<String, String> {
        let key = (method.to_string(), forms.to_vec());
        if let Some(name) = self.adapters.names.get(&key) {
            return Ok(name.clone());
        }
        let name = internal_name(&key_of(forms), method);
        let mut methods = Vec::new();
        let mut errors = Vec::new();
        for (owner, sig) in targets {
            let params: Vec<String> = (0..forms.len()).map(|i| format!("#given_{i}")).collect();
            let given = params.iter().zip(forms).zip(args).map(|((param, form), arg)| {
                let value = Expr::Ident(param.clone());
                match form {
                    Form::Plain => value,
                    Form::Spread => Expr::Deref(Box::new(value)),
                    Form::Named(name) => named(&bind::place_of(arg), name.clone(), value),
                }
            });
            let mut call = Expr::Method {
                obj: Box::new(Expr::SelfExpr),
                name: method.to_string(),
                args: given.collect(),
            };
            let before = self.error.take();
            let this = self.this.replace(owner.clone());
            let inner: Vec<_> = self.scopes.drain(1..).collect();
            self.scopes.push(params.iter().map(|p| (p.clone(), known::Binding::default())).collect());
            if sig.rest().is_none() && forms.contains(&Form::Spread) {
                self.fail(format!("`{method}` has no `*` parameter, so it cannot take the values of a list; pass them one by one"));
            } else {
                self.place_args(&mut call, sig);
            }
            self.scopes.truncate(1);
            self.scopes.extend(inner);
            self.this = this;
            let error = std::mem::replace(&mut self.error, before);
            let body = match error {
                None => Stmt::Return(Some(call)),
                Some(error) => {
                    let text = match error.strip_prefix("line ").and_then(|e| e.split_once(": ")) {
                        Some((_, text)) => text.to_string(),
                        None => error.clone(),
                    };
                    errors.push(error);
                    Stmt::Raise(Expr::Str(std::sync::Arc::new(text.as_str().into())))
                }
            };
            methods.push((owner.clone(), self.adapter_method(&name, params, body)));
        }
        if needs_struct && errors.len() == targets.len() {
            if let Some(error) = errors.into_iter().next() {
                return Err(error);
            }
        }
        self.adapters.names.insert(key, name.clone());
        self.adapters.methods.extend(methods);
        Ok(name)
    }

    fn adapter_method(&self, name: &str, params: Vec<String>, body: Stmt) -> FnDef {
        let param = |name: String, ty: Type| Param {
            name,
            ty,
            default: None,
            is_restrict: false,
            is_rest: false,
        };
        let this = param("self".into(), Type::Named("Self".into()));
        FnDef {
            name: name.to_string(),
            type_params: Vec::new(),
            params: std::iter::once(this).chain(params.into_iter().map(|p| param(p, Type::Unknown))).collect(),
            ret: Type::Unknown,
            body: vec![Stmt::SrcLine(self.line), body],
            exported: false,
            is_pub: false,
            is_method: true,
            is_unsafe: false,
            fallible: false,
            attrs: Vec::new(),
            abi: None,
            is_async: false,
            line: self.line,
        }
    }
}
