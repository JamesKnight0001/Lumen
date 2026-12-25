//! Puts the arguments of one call into the places of the parameters.

use super::structs;
use super::known::{Kind, Signature};
use super::{named_value, name_of, Pass};
use crate::ast::*;
use crate::compound::runs_code;
use std::collections::HashMap;

/// An argument and its position in the source.
type Written = (usize, Expr);

impl Pass<'_> {
    /// `e` is a call of what `sig` describes.
    pub(super) fn place_args(&mut self, e: &mut Expr, sig: &Signature) {
        let args = match e {
            Expr::Call { args, .. } | Expr::Method { args, .. } => std::mem::take(args),
            _ => return,
        };
        // For errors about the whole call.
        let first = args.iter().find(|a| name_of(a).is_some()).cloned();
        let result = self
            .places(args, sig)
            .and_then(|(places, count)| self.finish(e, sig, places, count, first.is_some()));
        if let Err(message) = result {
            if message.starts_with("line ") {
                self.fail(message);
            } else {
                self.fail_at(&first.into_iter().collect::<Vec<_>>(), message);
            }
        }
    }

    /// The argument for each parameter, and how many were written.
    fn places(&mut self, args: Vec<Expr>, sig: &Signature) -> Result<(Vec<Option<Written>>, usize), String> {
        let count = args.len();
        let what = sig.shown();
        let rest = sig.rest();
        let mut places: Vec<Option<Written>> = vec![None; sig.params.len()];
        let mut more: Vec<Written> = Vec::new();
        let in_order = rest.unwrap_or(sig.params.len());
        for (i, mut arg) in args.into_iter().enumerate() {
            let Some(name) = name_of(&arg) else {
                if rest.is_some_and(|rest| i >= rest) {
                    spread_whole(&mut arg);
                }
                if i < in_order {
                    if let (Some(rest), Expr::Deref(list)) = (rest, &arg) {
                        if matches!(**list, Expr::Ident(_)) {
                            return Err(format!(
                                "the values of a list can only go to `*{}` of `{what}`; pass the arguments before it one by one",
                                sig.params[rest].name
                            ));
                        }
                    }
                    places[i] = Some((i, arg));
                } else if rest.is_some() || sig.variadic {
                    more.push((i, arg));
                } else {
                    return Err(format!("`{what}` takes {}, and this call has more", quantity(in_order)));
                }
                continue;
            };
            let place = place_of(&arg);
            let value = std::mem::replace(named_value(&mut arg).expect("a named argument"), Expr::Nil);
            let found = sig.params.iter().position(|p| p.name == name && !p.rest);
            let Some(at) = found else {
                return Err(format!("{place}: {}", self.unknown_name(&name, sig)));
            };
            if places[at].is_some() {
                return Err(format!("{place}: `{what}` gets `{name}` twice; delete one of them"));
            }
            places[at] = Some((i, value));
        }
        if let Some(rest) = rest {
            places[rest] = Some(rest_list(more, count, sig)?);
        } else if !more.is_empty() {
            return Err(format!("`{what}` takes more arguments than it has names for; pass them in order"));
        }
        Ok((places, count))
    }

    fn unknown_name(&self, name: &str, sig: &Signature) -> String {
        let what = sig.shown();
        if let Some(rest) = sig.rest().filter(|r| sig.params[*r].name == name) {
            return format!("`*{}` of `{what}` takes the arguments that are left over; pass them without a name", sig.params[rest].name);
        }
        let names: Vec<String> = sig
            .params
            .iter()
            .filter(|p| !p.rest && !p.hidden)
            .map(|p| format!("`{}`", p.name))
            .collect();
        let noun = if sig.kind == Kind::Struct { "field" } else { "parameter" };
        if names.is_empty() {
            return format!("`{what}` has no {noun} `{name}`; it has none at all");
        }
        format!("`{what}` has no {noun} `{name}`; it has {}", names.join(", "))
    }

    fn finish(
        &mut self,
        e: &mut Expr,
        sig: &Signature,
        mut places: Vec<Option<Written>>,
        count: usize,
        named: bool,
    ) -> Result<(), String> {
        if sig.kind == Kind::Struct {
            return self.finish_struct(e, sig, places, count, named);
        }
        let last = if sig.rest().is_some() {
            places.len()
        } else {
            places.iter().rposition(|p| p.is_some()).map_or(0, |i| i + 1)
        };
        let mut missing = Vec::new();
        for (i, place) in places.iter_mut().enumerate() {
            if place.is_some() {
                continue;
            }
            match &sig.params[i].default {
                // Other passes add the defaults behind the last argument.
                Some(_) if sig.kind != Kind::Local && i >= last && !self.hides_a_default(sig, last) => {}
                Some(_) => *place = Some((count + i, self.default_of(sig, i))),
                None if sig.kind == Kind::Builtin && i >= last => {}
                None => missing.push(format!("`{}`", sig.params[i].name)),
            }
        }
        if !missing.is_empty() {
            return Err(format!("`{}` needs a value for {}", sig.shown(), missing.join(" and ")));
        }
        self.write(e, places.into_iter().flatten().collect())
    }

    fn finish_struct(
        &mut self,
        e: &mut Expr,
        sig: &Signature,
        mut places: Vec<Option<Written>>,
        count: usize,
        named: bool,
    ) -> Result<(), String> {
        let Expr::Call { callee, args } = e else { return Ok(()) };
        let given = places.iter().flatten().count();
        for (i, place) in places.iter_mut().enumerate() {
            if place.is_none() && sig.params[i].default.is_some() {
                *place = Some((count + i, self.default_of(sig, i)));
            }
        }
        if places.iter().zip(&sig.params).any(|(place, p)| place.is_none() && !p.optional) {
            return Err(structs::missing_fields(sig, &places, given));
        }
        // With a field left out the names stay: low-level code takes a struct in
        // order only with all its fields.
        let filled = places.iter().take_while(|p| p.is_some()).count();
        let no_gap = places[filled..].iter().all(|p| p.is_none());
        let whole = no_gap && (!named || filled == places.len());
        if whole && ascending(places.iter().flatten()) {
            *args = places.into_iter().flatten().map(|(_, value)| value).collect();
            return Ok(());
        }
        // Engines evaluate the values of `P(y: 1, x: 2)` as they are written.
        let mut fields: Vec<(usize, String, Expr)> = places
            .into_iter()
            .zip(&sig.params)
            .filter_map(|(place, p)| place.map(|(at, value)| (at, p.name.clone(), value)))
            .collect();
        fields.sort_by_key(|(at, _, _)| *at);
        *e = Expr::NamedCall {
            callee: std::mem::replace(callee, Box::new(Expr::Nil)),
            args: fields.into_iter().map(|(_, name, value)| (name, value)).collect(),
        };
        Ok(())
    }

    /// Give the call its arguments, which stand in the order of the parameters.
    fn write(&mut self, e: &mut Expr, values: Vec<Written>) -> Result<(), String> {
        let moved = !ascending(&values);
        // Values that are the same whenever they are evaluated.
        let fixed = |e: &Expr| match e {
            Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Nil | Expr::Lambda { .. } => true,
            Expr::List(items) => items.is_empty(),
            _ => false,
        };
        let open: Vec<&Expr> = values.iter().map(|(_, v)| v).filter(|v| !fixed(v)).collect();
        if !moved || open.len() < 2 || !open.iter().any(|v| runs_code(v)) {
            if let Expr::Call { args, .. } | Expr::Method { args, .. } = e {
                *args = values.into_iter().map(|(_, value)| value).collect();
            }
            return Ok(());
        }
        if !self.hosted {
            return Err(
                "this call moves arguments that run code past each other; bind their values to names first, or write them in the order of the parameters"
                    .into(),
            );
        }
        // `f(b=g(), a=h())` is `(fn(#1, #0) = f(#0, #1))(g(), h())`.
        let id = self.temps;
        self.temps += 1;
        let mut outer: Vec<(usize, String, Expr)> = Vec::new();
        let mut hold = |at: usize, value: Expr| {
            if fixed(&value) {
                return value;
            }
            let name = format!("#given{id}_{at}");
            outer.push((at, name.clone(), value));
            Expr::Ident(name)
        };
        let inner = values.into_iter().map(|(at, value)| hold(at + 1, value)).collect();
        match e {
            Expr::Method { obj, args, .. } => {
                let receiver = std::mem::replace(&mut **obj, Expr::Nil);
                let module = matches!(&receiver, Expr::Ident(n) if self.scopes.iter().all(|s| !s.contains_key(n)));
                **obj = if module { receiver } else { hold(0, receiver) };
                *args = inner;
            }
            Expr::Call { args, .. } => *args = inner,
            _ => return Ok(()),
        }
        outer.sort_by_key(|(at, _, _)| *at);
        let call = std::mem::replace(e, Expr::Nil);
        *e = Expr::Call {
            callee: Box::new(Expr::Lambda {
                params: outer.iter().map(|(_, name, _)| name.clone()).collect(),
                body: vec![Stmt::Return(Some(call))],
            }),
            args: outer.into_iter().map(|(_, _, value)| value).collect(),
        };
        Ok(())
    }

    /// Whether the scope of the call binds a name that the default of a
    /// parameter from `count` on uses.
    pub(super) fn hides_a_default(&self, sig: &Signature, count: usize) -> bool {
        sig.params.iter().skip(count).any(|p| p.default.as_ref().is_some_and(|d| self.hides(d)))
    }

    fn hides(&self, default: &Expr) -> bool {
        let mut found = match default {
            Expr::Ident(name) => self.scopes[1..].iter().any(|s| s.contains_key(name)),
            // Its body may use any name.
            Expr::Lambda { .. } => self.scopes.len() > 1,
            _ => false,
        };
        default.for_each_child(&mut |c| found = found || self.hides(c));
        found
    }

    /// The value for a parameter that the call leaves out. It is evaluated for
    /// each call, and its names mean what they mean at the definition.
    fn default_of(&mut self, sig: &Signature, at: usize) -> Expr {
        let param = &sig.params[at];
        let mut value = param.default.clone().expect("a parameter with a default");
        if sig.kind == Kind::Local {
            return value;
        }
        if self.depth > 16 {
            self.fail(format!("the default of `{}` of `{}` needs itself", param.name, sig.shown()));
            return Expr::Nil;
        }
        self.depth += 1;
        if self.hides(&value) {
            let name = format!("{}__default_{}", sig.name, param.name);
            if !self.functions.iter().any(|f| f.name == name) {
                let inner: Vec<HashMap<_, _>> = self.scopes.drain(1..).collect();
                self.expr(&mut value);
                self.scopes.extend(inner);
                self.functions.push(FnDef {
                    name: name.clone(),
                    type_params: Vec::new(),
                    params: Vec::new(),
                    ret: Type::Unknown,
                    body: vec![Stmt::Return(Some(value))],
                    exported: false,
                    is_pub: false,
                    is_method: false,
                    is_unsafe: false,
                    fallible: false,
                    attrs: sig.attrs.clone(),
                    abi: None,
                    is_async: false,
                    line: self.line,
                });
            }
            value = Expr::Call {
                callee: Box::new(Expr::Ident(name)),
                args: Vec::new(),
            };
        } else {
            self.expr(&mut value);
        }
        self.depth -= 1;
        value
    }
}

/// Whether the arguments stand in the order they are written in.
fn ascending<'a>(values: impl IntoIterator<Item = &'a Written>) -> bool {
    let positions: Vec<usize> = values.into_iter().map(|(at, _)| *at).collect();
    positions.windows(2).all(|pair| pair[0] < pair[1])
}

fn quantity(n: usize) -> String {
    match n {
        0 => "no arguments".into(),
        1 => "one argument".into(),
        n => format!("{n} arguments"),
    }
}

/// Where a named argument stands: "line L, col C".
pub(super) fn place_of(arg: &Expr) -> String {
    match arg {
        Expr::Call { args, .. } => match &args[0] {
            Expr::Str(place) => place.to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// The list that `*rest` gets.
fn rest_list(mut more: Vec<Written>, count: usize, sig: &Signature) -> Result<Written, String> {
    let spreads = more.iter().filter(|(_, e)| matches!(e, Expr::Deref(_))).count();
    if spreads == 0 {
        let at = more.first().map_or(count, |(at, _)| *at);
        return Ok((at, Expr::List(more.into_iter().map(|(_, e)| e).collect())));
    }
    if more.len() > 1 {
        return Err(format!(
            "`*xs` must be the only argument for `*{}` of `{}`; put all of them in one list first",
            sig.params[sig.rest().expect("a rest parameter")].name,
            sig.shown()
        ));
    }
    let (at, list) = more.remove(0);
    let Expr::Deref(list) = list else { unreachable!("a spread argument") };
    let item = "#item".to_string();
    Ok((
        at,
        Expr::ListComp {
            elem: Box::new(Expr::Ident(item.clone())),
            var: item,
            iter: list,
            cond: None,
        },
    ))
}

/// `*xs + ys` among the values of a `*rest` spreads the sum. The parser reads
/// the `*` as in `*pointer + 1`, where it belongs to the first operand alone.
fn spread_whole(arg: &mut Expr) {
    let mut first = &mut *arg;
    while let Expr::Binary { lhs: next, .. } | Expr::IfElse { then: next, .. } = first {
        first = next;
    }
    let Expr::Deref(list) = first else { return };
    *first = std::mem::replace(list, Expr::Nil);
    let whole = std::mem::replace(arg, Expr::Nil);
    *arg = Expr::Deref(Box::new(whole));
}
