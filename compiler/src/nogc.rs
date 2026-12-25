//! Static `@nogc` verifier.
//!
//! Ensures functions marked `@nogc` (and `@gpu`) never construct GC-managed
//! objects, never use exceptions, and never call non-`@nogc` Lumen functions.
use crate::ast::{Expr, FStrPart, Item, Program, Stmt, Type};
use std::collections::HashSet;

fn allowed_nogc_module(m: &str) -> bool {
    matches!(
        m,
        "mem"
            | "atomic"
            | "simd"
            | "io"
            | "cpu"
            | "math"
            | "sync"
            | "parallel"
            | "gpu"
            | "thread"
            | "bits"
            | "arena"
    )
}

struct NogcEnv<'a> {
    nogc_fns: &'a HashSet<String>,
    extern_fns: &'a HashSet<String>,
    repr_c_structs: &'a HashSet<String>,
    static_fn_ptrs: &'a HashSet<String>,
    /// `min` and `max`, without those that the program defines itself.
    picks: &'a HashSet<&'static str>,
}

pub fn check_program(prog: &Program) -> Result<(), String> {
    let mut nogc_fns: HashSet<String> = HashSet::new();
    let mut extern_fns: HashSet<String> = HashSet::new();
    let mut repr_c_structs: HashSet<String> = HashSet::new();
    let mut static_fn_ptrs: HashSet<String> = HashSet::new();
    let mut picks = HashSet::from(["min", "max"]);

    for item in prog {
        match item {
            Item::Fn(f) => {
                picks.remove(f.name.as_str());
                if f.has_attr("nogc") || f.has_attr("gpu") || f.has_attr("gpu_device") || f.abi.is_some() {
                    nogc_fns.insert(f.name.clone());
                }
            }
            Item::Struct(s) => {
                if s.repr_c {
                    repr_c_structs.insert(s.name.clone());
                }
                for m in &s.methods {
                    if m.has_attr("nogc") || s.repr_c {
                        nogc_fns.insert(format!("{}.{}", s.name, m.name));
                    }
                }
            }
            Item::ExternBlock(eb) => {
                for ef in &eb.fns {
                    extern_fns.insert(ef.name.clone());
                }
            }
            Item::Static { name, ty, .. } => {
                if matches!(ty, Type::FnPtr { .. }) {
                    static_fn_ptrs.insert(name.clone());
                }
            }
            _ => {}
        }
    }

    let env = NogcEnv {
        nogc_fns: &nogc_fns,
        extern_fns: &extern_fns,
        repr_c_structs: &repr_c_structs,
        static_fn_ptrs: &static_fn_ptrs,
        picks: &picks,
    };

    for item in prog {
        match item {
            Item::Fn(f) if f.has_attr("nogc") || f.has_attr("gpu") || f.has_attr("gpu_device") => {
                let mut local_fn_ptrs = env.static_fn_ptrs.clone();
                for p in &f.params {
                    if matches!(p.ty, Type::FnPtr { .. }) {
                        local_fn_ptrs.insert(p.name.clone());
                    }
                }
                check_block(&f.name, &f.body, &env, &mut local_fn_ptrs)?;
            }
            Item::Struct(s) => {
                for m in &s.methods {
                    if m.has_attr("nogc") {
                        let mut local_fn_ptrs = env.static_fn_ptrs.clone();
                        for p in &m.params {
                            if matches!(p.ty, Type::FnPtr { .. }) {
                                local_fn_ptrs.insert(p.name.clone());
                            }
                        }
                        check_block(
                            &format!("{}.{}", s.name, m.name),
                            &m.body,
                            &env,
                            &mut local_fn_ptrs,
                        )?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn check_block(
    who: &str,
    stmts: &[Stmt],
    env: &NogcEnv<'_>,
    local_fn_ptrs: &mut HashSet<String>,
) -> Result<(), String> {
    for s in stmts {
        check_stmt(who, s, env, local_fn_ptrs)?;
    }
    Ok(())
}

fn check_stmt(
    who: &str,
    s: &Stmt,
    env: &NogcEnv<'_>,
    local_fn_ptrs: &mut HashSet<String>,
) -> Result<(), String> {
    match s {
        Stmt::Let {
            name, ty, value, ..
        } => {
            if matches!(ty, Type::FnPtr { .. }) {
                local_fn_ptrs.insert(name.clone());
            }
            check_value(who, value, matches!(ty, Type::Array(_, _)), env, local_fn_ptrs)
        }
        Stmt::Assign { target, value } => {
            check_expr(who, target, env, local_fn_ptrs)?;
            check_expr(who, value, env, local_fn_ptrs)
        }
        Stmt::DerefAssign { ptr, value } => {
            check_expr(who, ptr, env, local_fn_ptrs)?;
            check_expr(who, value, env, local_fn_ptrs)
        }
        Stmt::ExprStmt(e) | Stmt::Return(Some(e)) => check_expr(who, e, env, local_fn_ptrs),
        Stmt::Return(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => Ok(()),
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            check_expr(who, cond, env, local_fn_ptrs)?;
            check_block(who, then, env, local_fn_ptrs)?;
            for (c, b) in elifs {
                check_expr(who, c, env, local_fn_ptrs)?;
                check_block(who, b, env, local_fn_ptrs)?;
            }
            if let Some(b) = els {
                check_block(who, b, env, local_fn_ptrs)?;
            }
            Ok(())
        }
        Stmt::While { cond, body } => {
            check_expr(who, cond, env, local_fn_ptrs)?;
            check_block(who, body, env, local_fn_ptrs)
        }
        Stmt::For { iter, body, .. } => {
            if matches!(iter, Expr::Str(_) | Expr::List(_) | Expr::Map(_)) {
                return Err(format!(
                    "@nogc fn '{who}': `for` loop cannot iterate managed string/list/map"
                ));
            }
            check_expr(who, iter, env, local_fn_ptrs)?;
            check_block(who, body, env, local_fn_ptrs)
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            check_block(who, body, env, local_fn_ptrs)
        }
        Stmt::Try { .. } | Stmt::Raise(_) | Stmt::Yield(_) => Err(format!(
            "@nogc fn '{who}': `try`/`catch`/`raise`/`yield` is not allowed in @nogc code"
        )),
    }
}

/// A list that fills an array of fixed length, in a variable or in a field of
/// a new struct, needs no memory of its own.
fn check_value(
    who: &str,
    e: &Expr,
    fills_array: bool,
    env: &NogcEnv<'_>,
    local_fn_ptrs: &HashSet<String>,
) -> Result<(), String> {
    match e {
        Expr::List(items) if fills_array => {
            items.iter().try_for_each(|item| check_value(who, item, true, env, local_fn_ptrs))
        }
        _ => check_expr(who, e, env, local_fn_ptrs),
    }
}

fn check_expr(
    who: &str,
    e: &Expr,
    env: &NogcEnv<'_>,
    local_fn_ptrs: &HashSet<String>,
) -> Result<(), String> {
    match e {
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::ByteStr(_)
        | Expr::Utf16Str(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Zeroed
        | Expr::Ident(_)
        | Expr::SelfExpr
        | Expr::SizeOf(_)
        | Expr::AlignOf(_)
        | Expr::OffsetOf { .. } => Ok(()),

        Expr::Str(_) | Expr::FStr(_) => Err(format!(
            "@nogc fn '{who}': GC-managed string literal not allowed; use b\"...\" or u\"...\""
        )),
        Expr::List(_) | Expr::ListComp { .. } => Err(format!(
            "@nogc fn '{who}': GC-managed list allocation not allowed; use [T; N] or mem.alloc"
        )),
        Expr::Map(_) => Err(format!(
            "@nogc fn '{who}': GC-managed map allocation not allowed"
        )),
        Expr::Lambda { .. } | Expr::Closure { .. } => Err(format!(
            "@nogc fn '{who}': GC-managed closure not allowed; use &fn_name"
        )),
        Expr::Slice { obj, lo, hi } => {
            check_expr(who, obj, env, local_fn_ptrs)?;
            if let Some(l) = lo {
                check_expr(who, l, env, local_fn_ptrs)?;
            }
            if let Some(h) = hi {
                check_expr(who, h, env, local_fn_ptrs)?;
            }
            Ok(())
        }
        Expr::Await(_) => Err(format!(
            "@nogc fn '{who}': async `await` expression not allowed"
        )),
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Cast { expr, .. } => check_expr(who, expr, env, local_fn_ptrs),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs {
                check_expr(who, a, env, local_fn_ptrs)?;
            }
            Ok(())
        }
        Expr::Binary { lhs, rhs, .. } | Expr::Range { lo: lhs, hi: rhs } => {
            check_expr(who, lhs, env, local_fn_ptrs)?;
            check_expr(who, rhs, env, local_fn_ptrs)
        }
        Expr::IfElse { cond, then, els } => {
            check_expr(who, cond, env, local_fn_ptrs)?;
            check_expr(who, then, env, local_fn_ptrs)?;
            check_expr(who, els, env, local_fn_ptrs)
        }
        Expr::Field { obj, .. } => check_expr(who, obj, env, local_fn_ptrs),
        Expr::Index { obj, index } => {
            check_expr(who, obj, env, local_fn_ptrs)?;
            check_expr(who, index, env, local_fn_ptrs)
        }
        Expr::Call { callee, args } => {
            let makes = matches!(&**callee, Expr::Ident(n) if env.repr_c_structs.contains(n));
            for a in args {
                check_value(who, a, makes, env, local_fn_ptrs)?;
            }
            match &**callee {
                Expr::Ident(n) => {
                    if env.nogc_fns.contains(n)
                        || env.extern_fns.contains(n)
                        || env.repr_c_structs.contains(n)
                        || local_fn_ptrs.contains(n)
                        || (args.len() > 1 && env.picks.contains(n.as_str()))
                        || matches!(
                            n.as_str(),
                            "int" | "float" | "bool" | "slice" | "len" | "likely" | "unlikely"
                        )
                    {
                        Ok(())
                    } else {
                        Err(format!(
                            "@nogc fn '{who}': cannot call non-@nogc function '{n}'"
                        ))
                    }
                }
                // Indirect call via local function pointer variable/field/etc.
                _ => check_expr(who, callee, env, local_fn_ptrs),
            }
        }
        Expr::NamedCall { callee, args } => {
            for (_, a) in args {
                check_value(who, a, true, env, local_fn_ptrs)?;
            }
            match &**callee {
                Expr::Ident(n) if env.repr_c_structs.contains(n) => Ok(()),
                Expr::Ident(n) => Err(format!(
                    "@nogc fn '{who}': named-arg construction only allowed for repr(C) structs, not '{n}'"
                )),
                _ => Err(format!("@nogc fn '{who}': invalid named call")),
            }
        }
        Expr::Method { obj, args, .. } => {
            for a in args {
                check_expr(who, a, env, local_fn_ptrs)?;
            }
            if let Expr::Ident(m) = &**obj {
                if allowed_nogc_module(m) {
                    return Ok(());
                }
            }
            check_expr(who, obj, env, local_fn_ptrs)
        }
        Expr::TypeApp { callee, .. } => check_expr(who, callee, env, local_fn_ptrs),
    }
}

#[allow(dead_code)]
fn _check_fstr(parts: &[FStrPart]) -> bool {
    parts.is_empty()
}
