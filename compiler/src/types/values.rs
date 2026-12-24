//! The number type of an expression.

use super::*;

pub(super) enum ValSrc<'a> {
    Expr(&'a Expr),

    IntRange,

    NonInt,
}

pub(super) fn resolve_caccess_ty(e: &Expr, func: &str, env: &TypeEnv) -> Option<crate::cabi::CType> {
    let cabi = env.cabi?;
    let vts = env.ptr_vars.get(func)?;
    if vts.is_empty() {
        return None;
    }
    crate::cabi::resolve_access(e, cabi, vts)
        .ok()
        .flatten()
        .map(|acc| acc.ty)
}

pub(super) fn ctype_is_int(ty: &crate::cabi::CType) -> bool {
    use crate::cabi::CType;
    matches!(
        ty,
        CType::I8
            | CType::I16
            | CType::I32
            | CType::I64
            | CType::U8
            | CType::U16
            | CType::U32
            | CType::U64
            | CType::Ptr(_)
    )
}

pub(super) fn val_int(
    src: &ValSrc,
    func: &str,
    vars: &HashMap<String, HashSet<String>>,
    ret: &HashSet<String>,
    ilist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    match src {
        ValSrc::IntRange => true,
        ValSrc::NonInt => false,
        ValSrc::Expr(e) => is_iexpr(e, func, vars, ret, ilist, env),
    }
}

// is_iexpr with int-list awareness: a[i] on a proven int-list var is an int.
// The int-list verdict co-evolves with scalar-int in the same fixpoint, so
// `ilist` is the in-progress ilvars snapshot. Conservative on every other shape.
pub(super) fn is_iexpr(
    e: &Expr,
    func: &str,
    vars: &HashMap<String, HashSet<String>>,
    ret: &HashSet<String>,
    ilist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    match e {
        Expr::Int(_) | Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => true,
        Expr::Ident(n) => vars.get(func).is_some_and(|s| s.contains(n)),
        Expr::Unary {
            op: UnOp::Neg | UnOp::BitNot,
            expr,
        } => is_iexpr(expr, func, vars, ret, ilist, env),
        Expr::Binary { op, lhs, rhs } => {
            int_arith(*op)
                && is_iexpr(lhs, func, vars, ret, ilist, env)
                && is_iexpr(rhs, func, vars, ret, ilist, env)
        }
        Expr::Call { callee, args } => match &**callee {
            // The builtin conversion returns an int or raises (LANG-37).
            Expr::Ident(n) if n == "int" => env.int_free && args.len() == 1,
            Expr::Ident(n) => env.fns.contains(n) && ret.contains(n),
            _ => false,
        },
        Expr::Method { .. } => env.math_free && wrapping_math(e).is_some(),
        Expr::Field { .. } | Expr::Deref(_) => {
            resolve_caccess_ty(e, func, env).is_some_and(|t| ctype_is_int(&t))
        }
        Expr::Index { obj, index } => {
            resolve_caccess_ty(e, func, env).is_some_and(|t| ctype_is_int(&t))
                || (matches!(&**obj, Expr::Ident(n) if ilist.get(func).is_some_and(|s| s.contains(n)))
                    && idx_intish(index, func, vars, ret, env.fns))
        }
        _ => false,
    }
}

pub(super) fn int_arith(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::Add | BinOp::AddAssign
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Mod
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::BitXor
            | BinOp::Shl
            | BinOp::Shr
    )
}

pub(super) fn all_iret(
    body: &[Stmt],
    func: &str,
    vars: &HashMap<String, HashSet<String>>,
    ret: &HashSet<String>,
    ilist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    let mut any = false;
    let mut ok = true;
    walk_returns(body, &mut |e: &Option<Expr>| {
        any = true;
        match e {
            Some(val) => {
                if !is_iexpr(val, func, vars, ret, ilist, env) {
                    ok = false;
                }
            }
            None => ok = false,
        }
    });
    ok && any && matches!(body.last(), Some(Stmt::Return(_)))
}

// flist_bad marks a var as "used in a way that may leak a non-float element":
// any appearance outside the safe positions (indexing, len, push) poisons it.
pub(super) fn val_float(
    src: &ValSrc,
    func: &str,
    vars: &HashMap<String, HashSet<String>>,
    ret: &HashSet<String>,
    flist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    match src {
        ValSrc::IntRange | ValSrc::NonInt => false,
        ValSrc::Expr(e) => is_fexpr(e, func, vars, ret, flist, env),
    }
}

pub(super) fn is_fexpr(
    e: &Expr,
    func: &str,
    vars: &HashMap<String, HashSet<String>>,
    ret: &HashSet<String>,
    flist: &HashMap<String, HashSet<String>>,
    env: &TypeEnv,
) -> bool {
    match e {
        Expr::Float(_) => true,
        Expr::Ident(n) => vars.get(func).is_some_and(|s| s.contains(n)),
        Expr::Unary {
            op: UnOp::Neg,
            expr,
        } => is_fexpr(expr, func, vars, ret, flist, env),
        Expr::Binary { op, lhs, rhs } => {
            float_arith(*op)
                && is_fexpr(lhs, func, vars, ret, flist, env)
                && is_fexpr(rhs, func, vars, ret, flist, env)
        }
        Expr::Call { callee, args } => match &**callee {
            // The builtin conversion returns a float or raises.
            Expr::Ident(n) if n == "float" => env.float_free && args.len() == 1,
            Expr::Ident(n) => env.fns.contains(n) && ret.contains(n),
            _ => false,
        },
        Expr::Method { obj, name, args } => {
            env.math_free
                && matches!(&**obj, Expr::Ident(m) if m == "math")
                && is_float_math(name, args.len())
        }
        Expr::Field { obj, name } => match resolve_caccess_ty(e, func, env) {
            Some(t) => matches!(t, crate::cabi::CType::F32 | crate::cabi::CType::F64),
            None => {
                env.ffields.borrow().contains(name) && !names_static_scope(obj, &env.type_names)
            }
        },
        Expr::Deref(_) => matches!(
            resolve_caccess_ty(e, func, env),
            Some(crate::cabi::CType::F32 | crate::cabi::CType::F64)
        ),

        // An element read from a proven float-list or float C-access yields a float.
        Expr::Index { obj, .. } => {
            matches!(
                resolve_caccess_ty(e, func, env),
                Some(crate::cabi::CType::F32 | crate::cabi::CType::F64)
            ) || matches!(&**obj, Expr::Ident(n) if flist.get(func).is_some_and(|s| s.contains(n)))
        }
        _ => false,
    }
}

pub(super) fn idx_intish(
    e: &Expr,
    func: &str,
    ivars: &HashMap<String, HashSet<String>>,
    iret: &HashSet<String>,
    fns: &HashSet<String>,
) -> bool {
    matches!(e, Expr::Int(_))
        || match e {
            Expr::Ident(n) => ivars.get(func).is_some_and(|s| s.contains(n)),
            Expr::Unary {
                op: UnOp::Neg | UnOp::BitNot,
                expr,
            } => idx_intish(expr, func, ivars, iret, fns),
            Expr::Binary { op, lhs, rhs } => {
                int_arith(*op)
                    && idx_intish(lhs, func, ivars, iret, fns)
                    && idx_intish(rhs, func, ivars, iret, fns)
            }
            Expr::Call { callee, .. } => {
                matches!(&**callee, Expr::Ident(n) if fns.contains(n) && iret.contains(n))
            }
            _ => false,
        }
}

/// The operation and the operands of `math.wrapping_add(a, b)` and the like.
/// They return an int or raise. The caller checks that `math` is the module.
pub fn wrapping_math(e: &Expr) -> Option<(&'static str, &Expr, &Expr)> {
    let Expr::Method { obj, name, args } = e else { return None };
    let ([a, b], Expr::Ident(module)) = (&args[..], &**obj) else { return None };
    let inst = match name.as_str() {
        "wrapping_add" => "add",
        "wrapping_sub" => "sub",
        "wrapping_mul" => "mul",
        _ => return None,
    };
    (module == "math").then_some((inst, a, b))
}

/// `math` functions, with their arity, that return a float for every numeric
/// argument and raise for anything else on the native backends: each runtime
/// body is `return lumen_from_double(...)` (a test below checks this).
pub const FLOAT_MATH: &[(&str, usize)] = &[
    ("sqrt", 1),
    ("sin", 1),
    ("cos", 1),
    ("tan", 1),
    ("abs", 1),
    ("floor", 1),
    ("ceil", 1),
    ("pow", 2),
    ("log", 1),
    ("log10", 1),
    ("exp", 1),
    ("log2", 1),
    ("cbrt", 1),
    ("asin", 1),
    ("acos", 1),
    ("atan", 1),
    ("atan2", 2),
    ("sinh", 1),
    ("cosh", 1),
    ("tanh", 1),
    ("hypot", 2),
    ("round", 1),
    ("trunc", 1),
    ("min", 2),
    ("max", 2),
    ("sign", 1),
    ("fmod", 2),
    ("copysign", 2),
    ("log1p", 1),
    ("expm1", 1),
    ("deg", 1),
    ("rad", 1),
];

pub fn is_float_math(name: &str, arity: usize) -> bool {
    FLOAT_MATH.contains(&(name, arity))
}

pub(super) fn float_arith(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::Add | BinOp::AddAssign | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
    )
}
