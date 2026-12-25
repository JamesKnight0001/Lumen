//! Desugaring pass: rewrites surface conveniences into the small core the
//! backends understand. Right now it lowers `.map(f)` and `.filter(f)` method
//! calls on list-like receivers into list comprehensions, which a later pass
//! already knows how to emit.
//!
//! The rewrite is deliberately receiver-aware. `map`/`filter` are ordinary
//! method names too; rewriting every one-arg call before types exist made user
//! methods unreachable (LB-04). Only receivers we can prove are list-like are
//! rewritten here. Everything else stays a method call for normal dispatch.
use crate::ast::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

// Python spellings accepted as aliases for the built-in method of the same
// meaning (LANG-03). A call is renamed only when no user struct or trait in
// the program declares a method with the alias name, and the receiver is not
// a stdlib module (for example `os.append` stays a file append).
const METHOD_ALIASES: &[(&str, &str)] = &[
    ("append", "push"),
    ("startswith", "starts_with"),
    ("endswith", "ends_with"),
    ("strip", "trim"),
];

std::thread_local! {
    // Method names declared by user code seen on this thread. Names only
    // accumulate, so later REPL submissions still see earlier declarations.
    static USER_METHODS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// The functions of the program, in the same way.
    static USER_FUNCTIONS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

fn record_user_methods(prog: &Program) {
    USER_METHODS.with(|u| {
        let mut u = u.borrow_mut();
        for item in prog.iter() {
            match item {
                Item::Struct(s) => u.extend(s.methods.iter().map(|m| m.name.clone())),
                Item::Trait(t) => u.extend(t.methods.iter().map(|m| m.name.clone())),
                _ => {}
            }
        }
    });
    USER_FUNCTIONS.with(|u| {
        u.borrow_mut().extend(prog.iter().filter_map(|item| match item {
            Item::Fn(f) => Some(f.name.clone()),
            _ => None,
        }));
    });
}

/// Whether `f` is a function by its form or its name.
fn is_function(f: &Expr) -> bool {
    match f {
        Expr::Lambda { .. } => true,
        Expr::Ident(name) => {
            crate::arity::function(name).is_some() || USER_FUNCTIONS.with(|u| u.borrow().contains(name))
        }
        _ => false,
    }
}

fn alias_method(obj: &Expr, name: &mut String, args: &[Expr]) {
    let target = match METHOD_ALIASES.iter().find(|(a, _)| *a == name.as_str()) {
        Some((_, target)) => target,
        // Without a separator, `split` cuts at runs of blanks.
        None if matches!(name.as_str(), "split" | "rsplit") && args.is_empty() => "words",
        None => return,
    };
    if let Expr::Ident(m) = obj {
        if crate::builtins::is_module(m) {
            return;
        }
    }
    let is_users = |method: &str| USER_METHODS.with(|u| u.borrow().contains(method));
    if is_users(name) {
        return;
    }
    // A method of text whose argument can have a wrong type: the engines know
    // both names, and the error has the one of the program.
    if !args.is_empty() && matches!(name.as_str(), "startswith" | "endswith" | "strip") && !is_users(target) {
        return;
    }
    *name = target.to_string();
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    List,
    Map,
    Str,
    Struct(String),
    Unknown,
}

pub fn desugar_program(prog: &mut Program) -> Result<(), crate::CompileError> {
    record_user_methods(prog);
    let mut n: usize = 0;
    let mut top_kinds = HashMap::new();
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => {
                let mut kinds = HashMap::new();
                let no_try = f.has_attr("nogc") || f.has_attr("gpu") || f.has_attr("gpu_device");
                desugar_block(&mut f.body, &mut n, &mut kinds);
                lower_defers_block(&mut f.body, &mut n, no_try).map_err(crate::CompileError::Parse)?;
            }
            Item::Struct(s) => {
                for m in s.methods.iter_mut() {
                    let mut kinds = HashMap::new();
                    let no_try = m.has_attr("nogc") || m.has_attr("gpu") || m.has_attr("gpu_device");
                    desugar_block(&mut m.body, &mut n, &mut kinds);
                    lower_defers_block(&mut m.body, &mut n, no_try).map_err(crate::CompileError::Parse)?;
                }
            }
            // Top-level statements share one kind environment, so a top-level
            // `let xs = [...]` is visible to the next top-level statement.
            Item::Stmt(s) => desugar_stmt(s, &mut n, &mut top_kinds),
            // A variable of a module.
            Item::Static { name, value, .. } => {
                desugar_expr(value, &mut n, &mut top_kinds);
                let kind = infer_kind(value, &top_kinds);
                update_kind(&mut top_kinds, name, kind);
            }
            Item::Const { .. }
            | Item::ExternBlock(_)
            | Item::Trait(_)
            | Item::Enum(_)
            | Item::TypeAlias { .. }
            | Item::Import(_) => {}
        }
    }

    // Lower top-level `defer` / `errdefer` statements scoped to consecutive
    // `Item::Stmt` items (top-level script sequence).
    if prog.iter().any(|it| {
        matches!(
            it,
            Item::Stmt(Stmt::Defer(_) | Stmt::ErrDefer(_))
        ) || matches!(it, Item::Stmt(s) if stmt_contains_defer(s))
    }) {
        let mut items = std::mem::take(prog);
        let mut idx = 0;
        while idx < items.len() {
            if matches!(items[idx], Item::Stmt(_)) {
                let start = idx;
                while idx < items.len() && matches!(items[idx], Item::Stmt(_)) {
                    idx += 1;
                }
                let mut stmts: Vec<Stmt> = items[start..idx]
                    .iter_mut()
                    .map(|it| match std::mem::replace(it, Item::Stmt(Stmt::Break)) {
                        Item::Stmt(s) => s,
                        _ => unreachable!(),
                    })
                    .collect();
                lower_defers_block(&mut stmts, &mut n, false).map_err(crate::CompileError::Parse)?;
                let mut new_items: Vec<Item> = stmts.into_iter().map(Item::Stmt).collect();
                prog.append(&mut new_items);
            } else {
                prog.push(items[idx].clone());
                idx += 1;
            }
        }
    }
    Ok(())
}

fn desugar_block(body: &mut [Stmt], n: &mut usize, kinds: &mut HashMap<String, Kind>) {
    for s in body.iter_mut() {
        desugar_stmt(s, n, kinds);
    }
}

fn desugar_stmt(s: &mut Stmt, n: &mut usize, kinds: &mut HashMap<String, Kind>) {
    match s {
        Stmt::Let { name, value, .. } => {
            desugar_expr(value, n, kinds);
            update_kind(kinds, name, infer_kind(value, kinds));
        }
        Stmt::Assign { target, value } => {
            desugar_expr(target, n, kinds);
            desugar_expr(value, n, kinds);
            if let Expr::Ident(name) = target {
                update_kind(kinds, name, infer_kind(value, kinds));
            }
        }
        Stmt::DerefAssign { ptr, value } => {
            desugar_expr(ptr, n, kinds);
            desugar_expr(value, n, kinds);
        }
        Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Yield(Some(e)) => {
            desugar_expr(e, n, kinds);
        }
        Stmt::Return(None) | Stmt::Yield(None) => {}
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            desugar_expr(cond, n, kinds);
            let before = kinds.clone();
            desugar_block(then, n, kinds);
            let mut merged = kinds.clone();
            for (c, b) in elifs.iter_mut() {
                *kinds = before.clone();
                desugar_expr(c, n, kinds);
                desugar_block(b, n, kinds);
                keep_only_stable(&mut merged, kinds);
            }
            if let Some(b) = els {
                *kinds = before;
                desugar_block(b, n, kinds);
                keep_only_stable(&mut merged, kinds);
            } else {
                keep_only_stable(&mut merged, &before);
            }
            *kinds = merged;
        }
        Stmt::While { cond, body } => {
            desugar_expr(cond, n, kinds);
            let before = kinds.clone();
            desugar_block(body, n, kinds);
            keep_only_stable(kinds, &before);
        }
        Stmt::For { iter, body, .. } => {
            desugar_expr(iter, n, kinds);
            let before = kinds.clone();
            desugar_block(body, n, kinds);
            keep_only_stable(kinds, &before);
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            let before = kinds.clone();
            desugar_block(body, n, kinds);
            let after_try = kinds.clone();
            *kinds = before;
            desugar_block(catch_body, n, kinds);
            keep_only_stable(kinds, &after_try);
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            desugar_block(body, n, kinds)
        }
        Stmt::Raise(e) => desugar_expr(e, n, kinds),
        Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
    }
}

fn keep_only_stable(kinds: &mut HashMap<String, Kind>, before: &HashMap<String, Kind>) {
    kinds.retain(|name, kind| before.get(name) == Some(kind));
}

fn update_kind(kinds: &mut HashMap<String, Kind>, name: &str, kind: Kind) {
    if kind == Kind::Unknown {
        kinds.remove(name);
    } else {
        kinds.insert(name.to_string(), kind);
    }
}

fn infer_kind(e: &Expr, kinds: &HashMap<String, Kind>) -> Kind {
    match e {
        Expr::List(_) | Expr::ListComp { .. } | Expr::Range { .. } => Kind::List,
        Expr::Map(_) => Kind::Map,
        Expr::Str(_) | Expr::FStr(_) => Kind::Str,
        Expr::Ident(name) => kinds.get(name).cloned().unwrap_or(Kind::Unknown),
        Expr::Call { callee, .. } | Expr::NamedCall { callee, .. } => match &**callee {
            Expr::Ident(name) if name == "range" => Kind::List,
            Expr::Ident(name) if name.chars().next().is_some_and(char::is_uppercase) => {
                Kind::Struct(name.clone())
            }
            _ => Kind::Unknown,
        },
        Expr::IfElse { then, els, .. } => {
            let a = infer_kind(then, kinds);
            let b = infer_kind(els, kinds);
            if a == b {
                a
            } else {
                Kind::Unknown
            }
        }
        _ => Kind::Unknown,
    }
}

fn desugar_expr(e: &mut Expr, n: &mut usize, kinds: &mut HashMap<String, Kind>) {
    match e {
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Await(expr)
        | Expr::TypeApp { callee: expr, .. }
        | Expr::Cast { expr, .. } => desugar_expr(expr, n, kinds),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs.iter_mut() {
                desugar_expr(a, n, kinds);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            desugar_expr(lhs, n, kinds);
            desugar_expr(rhs, n, kinds);
        }
        Expr::Call { callee, args } => {
            desugar_expr(callee, n, kinds);
            for a in args.iter_mut() {
                desugar_expr(a, n, kinds);
            }
            if matches!(callee.as_ref(), Expr::Ident(s) if s == "#opt_field") && args.len() == 2 {
                let mut a = std::mem::take(args);
                let rhs_field = a.pop().unwrap();
                let obj = a.pop().unwrap();
                if let Expr::Str(fname) = rhs_field {
                    let is_cheap = matches!(obj, Expr::Ident(_) | Expr::SelfExpr);
                    if is_cheap {
                        *e = Expr::IfElse {
                            cond: Box::new(Expr::Binary {
                                op: BinOp::Eq,
                                lhs: Box::new(obj.clone()),
                                rhs: Box::new(Expr::Nil),
                            }),
                            then: Box::new(Expr::Nil),
                            els: Box::new(Expr::Field {
                                obj: Box::new(obj),
                                name: fname.text().into_owned(),
                            }),
                        };
                    } else {
                        *n += 1;
                        let p = format!("#oc{}", *n);
                        *e = Expr::Call {
                            callee: Box::new(Expr::Lambda {
                                params: vec![p.clone()],
                                body: vec![Stmt::Return(Some(Expr::IfElse {
                                    cond: Box::new(Expr::Binary {
                                        op: BinOp::Eq,
                                        lhs: Box::new(Expr::Ident(p.clone())),
                                        rhs: Box::new(Expr::Nil),
                                    }),
                                    then: Box::new(Expr::Nil),
                                    els: Box::new(Expr::Field {
                                        obj: Box::new(Expr::Ident(p)),
                                        name: fname.text().into_owned(),
                                    }),
                                }))],
                            }),
                            args: vec![obj],
                        };
                    }
                    return;
                }
            }
            if matches!(callee.as_ref(), Expr::Ident(s) if s == "#opt_method") && args.len() >= 2 {
                let mut it = std::mem::take(args).into_iter();
                let obj = it.next().unwrap();
                let mname_expr = it.next().unwrap();
                let rest: Vec<Expr> = it.collect();
                if let Expr::Str(mname) = mname_expr {
                    let is_cheap = matches!(obj, Expr::Ident(_) | Expr::SelfExpr);
                    if is_cheap {
                        *e = Expr::IfElse {
                            cond: Box::new(Expr::Binary {
                                op: BinOp::Eq,
                                lhs: Box::new(obj.clone()),
                                rhs: Box::new(Expr::Nil),
                            }),
                            then: Box::new(Expr::Nil),
                            els: Box::new(Expr::Method {
                                obj: Box::new(obj),
                                name: mname.text().into_owned(),
                                args: rest,
                            }),
                        };
                    } else {
                        *n += 1;
                        let p = format!("#oc{}", *n);
                        *e = Expr::Call {
                            callee: Box::new(Expr::Lambda {
                                params: vec![p.clone()],
                                body: vec![Stmt::Return(Some(Expr::IfElse {
                                    cond: Box::new(Expr::Binary {
                                        op: BinOp::Eq,
                                        lhs: Box::new(Expr::Ident(p.clone())),
                                        rhs: Box::new(Expr::Nil),
                                    }),
                                    then: Box::new(Expr::Nil),
                                    els: Box::new(Expr::Method {
                                        obj: Box::new(Expr::Ident(p)),
                                        name: mname.text().into_owned(),
                                        args: rest,
                                    }),
                                }))],
                            }),
                            args: vec![obj],
                        };
                    }
                    return;
                }
            }
        }
        Expr::NamedCall { callee, args } => {
            desugar_expr(callee, n, kinds);
            for (_, a) in args.iter_mut() {
                desugar_expr(a, n, kinds);
            }
        }
        Expr::Method { obj, args, .. } => {
            desugar_expr(obj, n, kinds);
            for a in args.iter_mut() {
                desugar_expr(a, n, kinds);
            }
        }
        Expr::Field { obj, .. } => desugar_expr(obj, n, kinds),
        Expr::Index { obj, index } => {
            desugar_expr(obj, n, kinds);
            desugar_expr(index, n, kinds);
        }
        Expr::Slice { obj, lo, hi } => {
            desugar_expr(obj, n, kinds);
            if let Some(lo) = lo {
                desugar_expr(lo, n, kinds);
            }
            if let Some(hi) = hi {
                desugar_expr(hi, n, kinds);
            }
        }
        Expr::List(xs) => {
            for x in xs.iter_mut() {
                desugar_expr(x, n, kinds);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs.iter_mut() {
                desugar_expr(k, n, kinds);
                desugar_expr(v, n, kinds);
            }
        }
        Expr::Range { lo, hi } => {
            desugar_expr(lo, n, kinds);
            desugar_expr(hi, n, kinds);
        }
        Expr::IfElse { cond, then, els } => {
            desugar_expr(cond, n, kinds);
            desugar_expr(then, n, kinds);
            desugar_expr(els, n, kinds);
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            desugar_expr(elem, n, kinds);
            desugar_expr(iter, n, kinds);
            if let Some(c) = cond {
                desugar_expr(c, n, kinds);
            }
        }
        Expr::Lambda { body, .. } => {
            let mut inner = kinds.clone();
            desugar_block(body, n, &mut inner);
        }
        Expr::FStr(parts) => {
            for p in parts.iter_mut() {
                if let FStrPart::Expr(pe) = p {
                    desugar_expr(pe, n, kinds);
                }
            }
        }
        Expr::Closure { captures, .. } => captures.iter_mut().for_each(|c| desugar_expr(c, n, kinds)),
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
        | Expr::SizeOf(..)
        | Expr::AlignOf(..)
        | Expr::OffsetOf { .. } => {}
    }

    // Lower xs.map(f) into [f(#mf) for #mf in xs] and xs.filter(f) into
    // [#mf for #mf in xs if f(#mf)], but only when xs is provably list-like and
    // f is a function: the method reports any other value.
    // The `#mf{n}` name is unspellable in source, so it can't collide with a
    // user variable. Children are desugared first so nested map/filter compose.
    if let Expr::Method { obj, name, args } = e {
        alias_method(obj, name, args);
    }

    if let Expr::Method { obj, name, args } = e {
        if args.len() == 1
            && (name == "map" || name == "filter")
            && is_function(&args[0])
            && infer_kind(obj, kinds) == Kind::List
        {
            let is_map = name == "map";
            let f = args.pop().unwrap();
            let iter = std::mem::replace(obj.as_mut(), Expr::Nil);
            // A one-parameter expression lambda is inlined: `xs.map(fn(x): e)`
            // becomes `[e for x in xs]`. Comprehension variables are scoped
            // to the comprehension in every engine, so this matches the
            // closure's binding without allocating a closure per element
            // (PERF-01: a capturing lambda here cost 1M allocations).
            if let Expr::Lambda { params, body } = &f {
                if let ([param], [Stmt::Return(Some(ex))]) = (params.as_slice(), body.as_slice()) {
                    let var = param.clone();
                    *e = if is_map {
                        Expr::ListComp {
                            elem: Box::new(ex.clone()),
                            var,
                            iter: Box::new(iter),
                            cond: None,
                        }
                    } else {
                        Expr::ListComp {
                            elem: Box::new(Expr::Ident(var.clone())),
                            var,
                            iter: Box::new(iter),
                            cond: Some(Box::new(ex.clone())),
                        }
                    };
                    return;
                }
            }
            *n += 1;
            let var = format!("#mf{}", *n);
            let call_f = Expr::Call {
                callee: Box::new(f),
                args: vec![Expr::Ident(var.clone())],
            };
            *e = if is_map {
                Expr::ListComp {
                    elem: Box::new(call_f),
                    var,
                    iter: Box::new(iter),
                    cond: None,
                }
            } else {
                Expr::ListComp {
                    elem: Box::new(Expr::Ident(var.clone())),
                    var,
                    iter: Box::new(iter),
                    cond: Some(Box::new(call_f)),
                }
            };
        }
    }
}

fn stmt_contains_defer(s: &Stmt) -> bool {
    match s {
        Stmt::Defer(_) | Stmt::ErrDefer(_) => true,
        Stmt::If {
            then, elifs, els, ..
        } => {
            then.iter().any(stmt_contains_defer)
                || elifs.iter().any(|(_, b)| b.iter().any(stmt_contains_defer))
                || els.as_ref().is_some_and(|b| b.iter().any(stmt_contains_defer))
        }
        Stmt::While { body, .. } | Stmt::For { body, .. } | Stmt::Unsafe(body) => {
            body.iter().any(stmt_contains_defer)
        }
        Stmt::Try {
            body, catch_body, ..
        } => body.iter().any(stmt_contains_defer) || catch_body.iter().any(stmt_contains_defer),
        _ => false,
    }
}

/// True for the catch variable of a lowered `defer` or `errdefer`. That catch
/// runs the cleanup, then raises the variable again as its last statement.
/// Engines report such an error where it was first raised, with the frames it
/// had there. `#` cannot occur in a name the program declares.
pub fn is_cleanup_var(name: &str) -> bool {
    name.starts_with("#ed") || name.starts_with("#de")
}

/// True when `raise e` ends a cleanup (see `is_cleanup_var`).
pub fn is_cleanup_reraise(e: &Expr) -> bool {
    matches!(e, Expr::Ident(name) if is_cleanup_var(name))
}

fn lower_defers_block(stmts: &mut Vec<Stmt>, n: &mut usize, no_try: bool) -> Result<(), String> {
    // Lower defers in child blocks first.
    for s in stmts.iter_mut() {
        lower_defers_in_stmt(s, n, no_try)?;
    }

    // Find the first `defer` or `errdefer` in this block; lower the tail so
    // multiple defers compose in strict LIFO order.
    let Some(pos) = stmts
        .iter()
        .position(|s| matches!(s, Stmt::Defer(_) | Stmt::ErrDefer(_)))
    else {
        return Ok(());
    };

    let mut rest = stmts.split_off(pos + 1);
    let def_stmt = stmts.pop().unwrap();
    lower_defers_block(&mut rest, n, no_try)?;

    match def_stmt {
        Stmt::ErrDefer(mut d_body) => {
            lower_defers_block(&mut d_body, n, no_try)?;
            if no_try {
                return Err("errdefer is not supported inside @nogc/@gpu functions".into());
            }
            *n += 1;
            let err_name = format!("#ed{}", *n);
            let mut catch_body = d_body;
            catch_body.push(Stmt::Raise(Expr::Ident(err_name.clone())));
            stmts.push(Stmt::Try {
                body: rest,
                catch_var: err_name,
                catch_body,
            });
        }
        Stmt::Defer(mut d_body) => {
            lower_defers_block(&mut d_body, n, no_try)?;
            if no_try {
                rewrite_exits_block(&mut rest, &d_body, None, n, 0);
                stmts.append(&mut rest);
                stmts.append(&mut d_body);
            } else {
                *n += 1;
                let ran_flag = format!("#df_ran_{}", *n);
                let err_name = format!("#de{}", *n);
                stmts.push(Stmt::Let {
                    name: ran_flag.clone(),
                    mutable: true,
                    ty: Type::Unknown,
                    value: Expr::Bool(false),
                });
                rewrite_exits_block(&mut rest, &d_body, Some(&ran_flag), n, 0);
                let mut catch_body = vec![Stmt::If {
                    cond: Expr::Unary {
                        op: UnOp::Not,
                        expr: Box::new(Expr::Ident(ran_flag.clone())),
                    },
                    then: {
                        let mut c = vec![Stmt::Assign {
                            target: Expr::Ident(ran_flag),
                            value: Expr::Bool(true),
                        }];
                        c.extend(d_body.clone());
                        c
                    },
                    elifs: Vec::new(),
                    els: None,
                }];
                catch_body.push(Stmt::Raise(Expr::Ident(err_name.clone())));
                stmts.push(Stmt::Try {
                    body: rest,
                    catch_var: err_name,
                    catch_body,
                });
                stmts.append(&mut d_body);
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn lower_defers_in_stmt(s: &mut Stmt, n: &mut usize, no_try: bool) -> Result<(), String> {
    match s {
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            lower_defers_in_expr(cond, n)?;
            lower_defers_block(then, n, no_try)?;
            for (c, b) in elifs.iter_mut() {
                lower_defers_in_expr(c, n)?;
                lower_defers_block(b, n, no_try)?;
            }
            if let Some(b) = els {
                lower_defers_block(b, n, no_try)?;
            }
        }
        Stmt::While { cond, body } => {
            lower_defers_in_expr(cond, n)?;
            lower_defers_block(body, n, no_try)?;
        }
        Stmt::For { iter, body, .. } => {
            lower_defers_in_expr(iter, n)?;
            lower_defers_block(body, n, no_try)?;
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            lower_defers_block(body, n, no_try)?;
            lower_defers_block(catch_body, n, no_try)?;
        }
        Stmt::Unsafe(body) => lower_defers_block(body, n, no_try)?,
        Stmt::Let { value, .. }
        | Stmt::ExprStmt(value)
        | Stmt::Return(Some(value))
        | Stmt::Raise(value)
        | Stmt::Yield(Some(value)) => lower_defers_in_expr(value, n)?,
        Stmt::Assign { target, value } | Stmt::DerefAssign { ptr: target, value } => {
            lower_defers_in_expr(target, n)?;
            lower_defers_in_expr(value, n)?;
        }
        Stmt::Return(None)
        | Stmt::Yield(None)
        | Stmt::Break
        | Stmt::Continue
        | Stmt::SrcLine(_)
        | Stmt::Defer(_)
        | Stmt::ErrDefer(_) => {}
    }
    Ok(())
}

fn lower_defers_in_expr(e: &mut Expr, n: &mut usize) -> Result<(), String> {
    match e {
        Expr::Lambda { body, .. } => lower_defers_block(body, n, false)?,
        Expr::Unary { expr, .. } | Expr::Deref(expr) | Expr::AddrOf(expr) | Expr::Cast { expr, .. } => {
            lower_defers_in_expr(expr, n)?;
        }
        Expr::Binary { lhs, rhs, .. } => {
            lower_defers_in_expr(lhs, n)?;
            lower_defers_in_expr(rhs, n)?;
        }
        Expr::Call { callee, args } => {
            lower_defers_in_expr(callee, n)?;
            for a in args {
                lower_defers_in_expr(a, n)?;
            }
        }
        Expr::NamedCall { callee, args } => {
            lower_defers_in_expr(callee, n)?;
            for (_, a) in args {
                lower_defers_in_expr(a, n)?;
            }
        }
        Expr::Method { obj, args, .. } => {
            lower_defers_in_expr(obj, n)?;
            for a in args {
                lower_defers_in_expr(a, n)?;
            }
        }
        Expr::Field { obj, .. } => lower_defers_in_expr(obj, n)?,
        Expr::Index { obj, index } => {
            lower_defers_in_expr(obj, n)?;
            lower_defers_in_expr(index, n)?;
        }
        Expr::Slice { obj, lo, hi } => {
            lower_defers_in_expr(obj, n)?;
            if let Some(l) = lo {
                lower_defers_in_expr(l, n)?;
            }
            if let Some(h) = hi {
                lower_defers_in_expr(h, n)?;
            }
        }
        Expr::List(xs) => {
            for x in xs {
                lower_defers_in_expr(x, n)?;
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                lower_defers_in_expr(k, n)?;
                lower_defers_in_expr(v, n)?;
            }
        }
        Expr::Range { lo, hi } => {
            lower_defers_in_expr(lo, n)?;
            lower_defers_in_expr(hi, n)?;
        }
        Expr::IfElse { cond, then, els } => {
            lower_defers_in_expr(cond, n)?;
            lower_defers_in_expr(then, n)?;
            lower_defers_in_expr(els, n)?;
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            lower_defers_in_expr(elem, n)?;
            lower_defers_in_expr(iter, n)?;
            if let Some(c) = cond {
                lower_defers_in_expr(c, n)?;
            }
        }
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(pe) = p {
                    lower_defers_in_expr(pe, n)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn emit_exit_defer(stmts: &mut Vec<Stmt>, d_body: &[Stmt], ran_flag: Option<&str>) {
    if let Some(flag) = ran_flag {
        stmts.push(Stmt::Assign {
            target: Expr::Ident(flag.to_string()),
            value: Expr::Bool(true),
        });
    }
    stmts.extend(d_body.iter().cloned());
}

fn rewrite_exits_block(
    stmts: &mut Vec<Stmt>,
    d_body: &[Stmt],
    ran_flag: Option<&str>,
    n: &mut usize,
    loop_depth: usize,
) {
    let old = std::mem::take(stmts);
    for mut s in old {
        match &mut s {
            Stmt::Return(Some(val)) => {
                let already_tmp = matches!(val, Expr::Ident(id) if id.starts_with("#dret"));
                if already_tmp {
                    emit_exit_defer(stmts, d_body, ran_flag);
                    stmts.push(s);
                } else {
                    *n += 1;
                    let tmp = format!("#dret{}", *n);
                    let eval = std::mem::replace(val, Expr::Nil);
                    stmts.push(Stmt::Let {
                        name: tmp.clone(),
                        mutable: false,
                        ty: Type::Unknown,
                        value: eval,
                    });
                    emit_exit_defer(stmts, d_body, ran_flag);
                    stmts.push(Stmt::Return(Some(Expr::Ident(tmp))));
                }
            }
            Stmt::Return(None) => {
                emit_exit_defer(stmts, d_body, ran_flag);
                stmts.push(s);
            }
            Stmt::Break | Stmt::Continue if loop_depth == 0 => {
                emit_exit_defer(stmts, d_body, ran_flag);
                stmts.push(s);
            }
            Stmt::If {
                then, elifs, els, ..
            } => {
                rewrite_exits_block(then, d_body, ran_flag, n, loop_depth);
                for (_, b) in elifs.iter_mut() {
                    rewrite_exits_block(b, d_body, ran_flag, n, loop_depth);
                }
                if let Some(b) = els {
                    rewrite_exits_block(b, d_body, ran_flag, n, loop_depth);
                }
                stmts.push(s);
            }
            Stmt::While { body, .. } | Stmt::For { body, .. } => {
                rewrite_exits_block(body, d_body, ran_flag, n, loop_depth + 1);
                stmts.push(s);
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                rewrite_exits_block(body, d_body, ran_flag, n, loop_depth);
                rewrite_exits_block(catch_body, d_body, ran_flag, n, loop_depth);
                stmts.push(s);
            }
            Stmt::Unsafe(body) => {
                rewrite_exits_block(body, d_body, ran_flag, n, loop_depth);
                stmts.push(s);
            }
            _ => stmts.push(s),
        }
    }
}
