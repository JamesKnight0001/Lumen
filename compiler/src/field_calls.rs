//! `button.on_click(event)` where `on_click` is a field that holds a function.
//!
//! The engines look only for a method of that name. So a struct with such a
//! field, and without such a method, gets a method that calls the field:
//!
//! ```text
//! fn on_click(self, event): return (self.on_click)(event)
//! ```
//!
//! The usual rules for a method then choose between structs and between a
//! struct and a builtin method. Only names that the program calls get one.

use crate::ast::*;
use crate::builtin_names::{children, parts, Part};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// What a call passed for an argument that it did not have, if the program
/// calls the field with different numbers of arguments.
const ABSENT: &str = "\u{1}no argument";

pub(crate) fn add_methods(prog: &mut Program) {
    let mut calls = Calls::default();
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => calls.block(&mut f.body),
            Item::Struct(s) => s.methods.iter_mut().for_each(|m| calls.block(&mut m.body)),
            Item::Const { value, .. } | Item::Static { value, .. } => calls.expr(value),
            Item::Stmt(s) => calls.stmt(s),
            _ => {}
        }
    }
    let mut methods: HashMap<String, BTreeSet<String>> = HashMap::new();
    for item in prog.iter() {
        if let Item::Struct(s) = item {
            let names = s.methods.iter().map(|m| m.name.clone());
            methods.entry(s.name.clone()).or_default().extend(names);
        }
    }
    for item in prog.iter_mut() {
        let Item::Struct(s) = item else { continue };
        if s.repr_c || s.is_union {
            continue;
        }
        for field in &s.fields {
            let Some(counts) = calls.0.get(&field.name) else { continue };
            let is_method = methods.get(&s.name).is_some_and(|m| m.contains(&field.name));
            if !is_method && may_hold_a_function(&field.ty) {
                s.methods.push(method(&field.name, counts));
            }
        }
    }
}

fn may_hold_a_function(ty: &Type) -> bool {
    match ty {
        Type::Dynamic | Type::Unknown | Type::FnPtr { .. } => true,
        Type::Optional(inner) => may_hold_a_function(inner),
        Type::Named(name) => name == "fn",
        _ => false,
    }
}

/// The method for a field that is called with each of `counts` arguments.
fn method(field: &str, counts: &BTreeSet<usize>) -> FnDef {
    let least = counts.first().copied().unwrap_or(0);
    let most = counts.last().copied().unwrap_or(0);
    let param = |name: String, default| Param {
        name,
        ty: Type::Unknown,
        default,
        is_restrict: false,
        is_rest: false,
    };
    let name = |i: usize| format!("#arg{i}");
    let text = |s: &str| Expr::Str(Arc::new(s.into()));
    let mut params = vec![param("self".into(), None)];
    params.extend((0..most).map(|i| param(name(i), (i >= least).then(|| text(ABSENT)))));

    let call = |n: usize| {
        Stmt::Return(Some(Expr::Call {
            callee: Box::new(Expr::Field {
                obj: Box::new(Expr::SelfExpr),
                name: field.into(),
            }),
            args: (0..n).map(|i| Expr::Ident(name(i))).collect(),
        }))
    };
    let mut body = Vec::new();
    for i in least..most {
        let arg = Expr::Ident(name(i));
        let is = |lhs, rhs| Expr::Binary {
            op: BinOp::Eq,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        };
        // The kind first: `==` could call a method of the argument.
        let kind = Expr::Call {
            callee: Box::new(Expr::Ident("type".into())),
            args: vec![arg.clone()],
        };
        body.push(Stmt::If {
            cond: Expr::Binary {
                op: BinOp::And,
                lhs: Box::new(is(kind, text("str"))),
                rhs: Box::new(is(arg, text(ABSENT))),
            },
            then: vec![call(i)],
            elifs: Vec::new(),
            els: None,
        });
    }
    body.push(call(most));
    FnDef {
        name: field.into(),
        type_params: Vec::new(),
        params,
        ret: Type::Unknown,
        body,
        exported: false,
        is_pub: true,
        is_method: true,
        is_unsafe: false,
        fallible: false,
        attrs: Vec::new(),
        abi: None,
        is_async: false,
        line: 0,
    }
}

/// The numbers of arguments of the calls `x.name(...)`, by name.
#[derive(Default)]
struct Calls(HashMap<String, BTreeSet<usize>>);

impl Calls {
    fn block(&mut self, block: &mut [Stmt]) {
        block.iter_mut().for_each(|s| self.stmt(s));
    }

    fn stmt(&mut self, s: &mut Stmt) {
        for part in parts(s) {
            match part {
                Part::Expr(e) => self.expr(e),
                Part::Block(b) => self.block(b),
            }
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        if let Expr::Lambda { body, .. } = e {
            self.block(body);
        }
        children(e, &mut |c| self.expr(c));
        if let Expr::Method { name, args, .. } = e {
            self.0.entry(name.clone()).or_default().insert(args.len());
        }
    }
}
