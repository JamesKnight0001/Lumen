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
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    List,
    Map,
    Str,
    Struct(String),
    Unknown,
}

pub fn desugar_program(prog: &mut Program) {
    let mut n: usize = 0;
    let mut top_kinds = HashMap::new();
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => {
                let mut kinds = HashMap::new();
                desugar_block(&mut f.body, &mut n, &mut kinds);
            }
            Item::Struct(s) => {
                for m in s.methods.iter_mut() {
                    let mut kinds = HashMap::new();
                    desugar_block(&mut m.body, &mut n, &mut kinds);
                }
            }
            // Top-level statements share one kind environment, so a top-level
            // `let xs = [...]` is visible to the next top-level statement.
            Item::Stmt(s) => desugar_stmt(s, &mut n, &mut top_kinds),
            Item::Const { .. }
            | Item::Static { .. }
            | Item::ExternBlock(_)
            | Item::Import(_) => {}
        }
    }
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
        Stmt::ExprStmt(e) => desugar_expr(e, n, kinds),
        Stmt::Return(Some(e)) => desugar_expr(e, n, kinds),
        Stmt::Return(None) => {}
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            desugar_expr(cond, n, kinds);
            let before = kinds.clone();
            // Branch-local bindings are not visible in sibling branches, so
            // every arm starts from the pre-if environment. Sharing one
            // evolving map let `let x = [1]` in a `then` make an `elif`'s
            // user-defined `x.map` look like a list method (P3-06).
            desugar_block(then, n, kinds);
            for (c, b) in elifs.iter_mut() {
                *kinds = before.clone();
                desugar_expr(c, n, kinds);
                desugar_block(b, n, kinds);
            }
            if let Some(b) = els {
                *kinds = before.clone();
                desugar_block(b, n, kinds);
            }
            *kinds = before.clone();
            keep_only_stable(kinds, &before);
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
            desugar_block(catch_body, n, kinds);
            keep_only_stable(kinds, &before);
        }
        Stmt::Unsafe(body) => desugar_block(body, n, kinds),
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
        _ => {}
    }

    // Lower xs.map(f) into [f(#mf) for #mf in xs] and xs.filter(f) into
    // [#mf for #mf in xs if f(#mf)], but only when xs is provably list-like.
    // The `#mf{n}` name is unspellable in source, so it can't collide with a
    // user variable. Children are desugared first so nested map/filter compose.
    if let Expr::Method { obj, name, args } = e {
        if args.len() == 1
            && (name == "map" || name == "filter")
            && infer_kind(obj, kinds) == Kind::List
        {
            let is_map = name == "map";
            *n += 1;
            let var = format!("#mf{}", *n);
            let f = args.pop().unwrap();
            let iter = std::mem::replace(obj.as_mut(), Expr::Nil);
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
