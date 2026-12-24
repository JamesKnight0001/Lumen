//! Compile-time `const` evaluation and substitution.
//!
//! Resolves `Item::Const` declarations in dependency order (with cycle
//! detection), enforces Lumen's 48-bit wrapped integer semantics and scalar type
//! checks, substitutes constant identifiers everywhere they are not shadowed,
//! and removes `Item::Const` from the compiled AST.

use crate::ast::{
    ArrayLen, BinOp, Expr, FStrPart, FnDef, Item, Program, Stmt, Type, UnOp,
};
use std::collections::{HashMap, HashSet};
use crate::interp::Value;
use crate::lstr::LStr;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Debug, Clone)]
enum ConstVal {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(Arc<LStr>),
    Nil,
}

/// `v as ty` for a constant, with the rules of a cast at run time.
fn cast_const(v: ConstVal, ty: &Type) -> Result<ConstVal, String> {
    let value = match &v {
        ConstVal::Int(n) => Value::Int(*n),
        ConstVal::Float(x) => Value::Float(*x),
        ConstVal::Bool(b) => Value::Bool(*b),
        ConstVal::Nil => Value::Nil,
        // The address of a text is known only when the program runs.
        ConstVal::Str(_) if crate::casts::is_address(ty) => return Ok(v),
        ConstVal::Str(s) => Value::Str(Rc::new(LStr::clone(s))),
    };
    Ok(match crate::casts::cast(&value, ty)? {
        Value::Int(n) => ConstVal::Int(n),
        Value::Float(x) => ConstVal::Float(x),
        Value::Bool(b) => ConstVal::Bool(b),
        _ => v,
    })
}

impl ConstVal {
    fn to_expr(&self) -> Expr {
        match self {
            ConstVal::Int(n) => Expr::Int(*n),
            ConstVal::Float(f) => Expr::Float(*f),
            ConstVal::Bool(b) => Expr::Bool(*b),
            ConstVal::Str(s) => Expr::Str(Arc::clone(s)),
            ConstVal::Nil => Expr::Nil,
        }
    }

    fn type_name(&self) -> &'static str {
        match self {
            ConstVal::Int(_) => "int",
            ConstVal::Float(_) => "float",
            ConstVal::Bool(_) => "bool",
            ConstVal::Str(_) => "str",
            ConstVal::Nil => "nil",
        }
    }
}

/// Evaluate all integer `const` declarations in `program`.
pub fn eval_const_ints(program: &Program) -> Result<HashMap<String, i64>, String> {
    let vals = collect_and_eval(program, 8)?;
    let mut ints = HashMap::new();
    for (k, v) in vals {
        if let ConstVal::Int(n) = v {
            ints.insert(k, n);
        }
    }
    Ok(ints)
}

/// Evaluate all `Item::Const` declarations, resolve `[T; CONST]` array
/// lengths, substitute non-shadowed uses throughout `program`, and remove
/// `Item::Const` items.
pub fn expand_program(program: &mut Program) -> Result<(), String> {
    expand_program_with_ptr_size(program, 8)
}

pub fn expand_program_with_ptr_size(program: &mut Program, ptr_size: usize) -> Result<(), String> {
    let consts = collect_and_eval(program, ptr_size)?;
    let has_consts = !consts.is_empty();
    let const_ints: HashMap<String, i64> = consts
        .iter()
        .filter_map(|(k, v)| match v {
            ConstVal::Int(n) => Some((k.clone(), *n)),
            _ => None,
        })
        .collect();
    let mut top_shadowed = HashSet::new();

    for item in program.iter_mut() {
        match item {
            Item::Fn(f) => subst_fn(f, &consts, &const_ints)?,
            Item::Struct(s) => {
                for field in s.fields.iter_mut() {
                    resolve_type_consts(&mut field.ty, &const_ints)?;
                }
                for m in s.methods.iter_mut() {
                    subst_fn(m, &consts, &const_ints)?;
                }
            }
            Item::ExternBlock(eb) => {
                for ef in eb.fns.iter_mut() {
                    for p in ef.params.iter_mut() {
                        resolve_type_consts(&mut p.ty, &const_ints)?;
                    }
                    resolve_type_consts(&mut ef.ret, &const_ints)?;
                }
            }
            Item::Static { ty, value, .. } => {
                resolve_type_consts(ty, &const_ints)?;
                subst_expr(value, &consts, &const_ints, &top_shadowed)?;
            }
            Item::Stmt(s) => subst_stmt(s, &consts, &const_ints, &mut top_shadowed)?,
            Item::Const { .. }
            | Item::Trait(_)
            | Item::Enum(_)
            | Item::TypeAlias { .. }
            | Item::Import(_) => {}
        }
    }

    if has_consts {
        program.retain(|it| !matches!(it, Item::Const { .. }));
    }
    Ok(())
}

fn collect_and_eval(
    program: &Program,
    ptr_size: usize,
) -> Result<HashMap<String, ConstVal>, String> {
    let mut raw: HashMap<String, (Type, Expr)> = HashMap::new();
    let mut order: Vec<(String, usize)> = Vec::new();
    for item in program {
        if let Item::Const { name, ty, value, line, .. } = item {
            if raw.contains_key(name) {
                return Err(format!("duplicate const `{name}` (line {line})"));
            }
            raw.insert(name.clone(), (ty.clone(), value.clone()));
            order.push((name.clone(), *line));
        }
    }
    if order.is_empty() {
        return Ok(HashMap::new());
    }

    let mut resolved: HashMap<String, ConstVal> = HashMap::new();
    let mut visiting: HashSet<String> = HashSet::new();
    for (name, line) in &order {
        resolve_const(name, &raw, &mut resolved, &mut visiting, program, ptr_size)
            .map_err(|e| format!("const `{name}`: {e} (line {line})"))?;
    }
    Ok(resolved)
}

fn resolve_const(
    name: &str,
    raw: &HashMap<String, (Type, Expr)>,
    resolved: &mut HashMap<String, ConstVal>,
    visiting: &mut HashSet<String>,
    program: &Program,
    ptr_size: usize,
) -> Result<ConstVal, String> {
    if let Some(v) = resolved.get(name) {
        return Ok(v.clone());
    }
    if visiting.contains(name) {
        return Err(format!("cyclic const definition involving `{name}`"));
    }
    let Some((ty, expr)) = raw.get(name) else {
        return Err(format!("unknown const `{name}`"));
    };

    let full64 = matches!(ty, Type::Named(t) if t == "u64");
    visiting.insert(name.to_string());
    let val = eval_expr(expr, raw, resolved, visiting, program, ptr_size, full64)?;
    visiting.remove(name);

    let checked = check_const_type(name, ty, val)?;
    resolved.insert(name.to_string(), checked.clone());
    Ok(checked)
}

fn check_const_type(name: &str, ty: &Type, val: ConstVal) -> Result<ConstVal, String> {
    match ty {
        Type::Unknown | Type::Dynamic => Ok(val),
        Type::Named(t) => match t.as_str() {
            "int" | "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "isize"
            | "usize" | "ptr" => match val {
                ConstVal::Int(_) => Ok(val),
                other => Err(format!(
                    "const `{name}` expected `{t}`, got {}",
                    other.type_name()
                )),
            },
            "float" | "f32" | "f64" => match val {
                ConstVal::Float(_) => Ok(val),
                ConstVal::Int(n) => Ok(ConstVal::Float(n as f64)),
                other => Err(format!(
                    "const `{name}` expected `{t}`, got {}",
                    other.type_name()
                )),
            },
            "bool" => match val {
                ConstVal::Bool(_) => Ok(val),
                other => Err(format!(
                    "const `{name}` expected `bool`, got {}",
                    other.type_name()
                )),
            },
            "str" => match val {
                ConstVal::Str(_) => Ok(val),
                other => Err(format!(
                    "const `{name}` expected `str`, got {}",
                    other.type_name()
                )),
            },
            other_ty => Err(format!("unsupported const type `{other_ty}` for `{name}`")),
        },
        Type::Nil => match val {
            ConstVal::Nil => Ok(val),
            other => Err(format!(
                "const `{name}` expected `nil`, got {}",
                other.type_name()
            )),
        },
        Type::Ptr(_) => match val {
            ConstVal::Int(_) => Ok(val),
            other => Err(format!(
                "const `{name}` expected pointer/int address, got {}",
                other.type_name()
            )),
        },
        Type::Array(_, _)
        | Type::Slice(_)
        | Type::FnPtr { .. }
        | Type::Generic(_, _)
        | Type::Optional(_)
        | Type::Tuple(_) => {
            Err(format!("const `{name}` cannot have compound array/slice/fn type"))
        }
    }
}

fn resolve_type_array_deps(
    ty: &Type,
    raw: &HashMap<String, (Type, Expr)>,
    resolved: &mut HashMap<String, ConstVal>,
    visiting: &mut HashSet<String>,
    program: &Program,
    ptr_size: usize,
) -> Result<(), String> {
    match ty {
        Type::Ptr(inner) | Type::Slice(inner) | Type::Optional(inner) => {
            resolve_type_array_deps(inner, raw, resolved, visiting, program, ptr_size)
        }
        Type::Tuple(elems) => {
            for e in elems {
                resolve_type_array_deps(e, raw, resolved, visiting, program, ptr_size)?;
            }
            Ok(())
        }
        Type::Array(elem, len) => {
            if let ArrayLen::Const(c) = len {
                if raw.contains_key(c) {
                    resolve_const(c, raw, resolved, visiting, program, ptr_size)?;
                }
            }
            resolve_type_array_deps(elem, raw, resolved, visiting, program, ptr_size)
        }
        _ => Ok(()),
    }
}

fn resolve_struct_array_deps(
    raw: &HashMap<String, (Type, Expr)>,
    resolved: &mut HashMap<String, ConstVal>,
    visiting: &mut HashSet<String>,
    program: &Program,
    ptr_size: usize,
) -> Result<(), String> {
    for item in program {
        if let Item::Struct(s) = item {
            if s.repr_c {
                for f in &s.fields {
                    resolve_type_array_deps(&f.ty, raw, resolved, visiting, program, ptr_size)?;
                }
            }
        }
    }
    Ok(())
}

fn resolve_type_consts(ty: &mut Type, const_ints: &HashMap<String, i64>) -> Result<(), String> {
    match ty {
        Type::Ptr(inner) | Type::Slice(inner) | Type::Optional(inner) => {
            resolve_type_consts(inner, const_ints)
        }
        Type::Tuple(elems) => {
            for e in elems.iter_mut() {
                resolve_type_consts(e, const_ints)?;
            }
            Ok(())
        }
        Type::FnPtr { params, ret, .. } => {
            for p in params.iter_mut() {
                resolve_type_consts(p, const_ints)?;
            }
            resolve_type_consts(ret, const_ints)
        }
        Type::Array(elem, len) => {
            if let ArrayLen::Const(c) = len {
                let v = const_ints
                    .get(c)
                    .copied()
                    .ok_or_else(|| format!("unknown or non-integer const `{c}` in array length"))?;
                if v < 0 {
                    return Err(format!("negative array length `{c}` = {v}"));
                }
                *len = ArrayLen::Lit(v as usize);
            }
            resolve_type_consts(elem, const_ints)
        }
        _ => Ok(()),
    }
}

fn eval_expr(
    expr: &Expr,
    raw: &HashMap<String, (Type, Expr)>,
    resolved: &mut HashMap<String, ConstVal>,
    visiting: &mut HashSet<String>,
    program: &Program,
    ptr_size: usize,
    full64: bool,
) -> Result<ConstVal, String> {
    let _ = full64;
    let wrap = |n: i64| n;
    match expr {
        Expr::Int(n) => Ok(ConstVal::Int(wrap(*n))),
        Expr::Float(f) => Ok(ConstVal::Float(*f)),
        Expr::Bool(b) => Ok(ConstVal::Bool(*b)),
        Expr::Str(s) => Ok(ConstVal::Str(Arc::clone(s))),
        Expr::Nil => Ok(ConstVal::Nil),
        Expr::Ident(name) => {
            if !raw.contains_key(name) {
                return Err(format!(
                    "const initializer references non-const identifier `{name}`"
                ));
            }
            resolve_const(name, raw, resolved, visiting, program, ptr_size)
        }
        Expr::SizeOf(ty) | Expr::AlignOf(ty) => {
            resolve_type_array_deps(ty, raw, resolved, visiting, program, ptr_size)?;
            resolve_struct_array_deps(raw, resolved, visiting, program, ptr_size)?;
            let const_ints: HashMap<String, i64> = resolved
                .iter()
                .filter_map(|(k, v)| match v {
                    ConstVal::Int(n) => Some((k.clone(), *n)),
                    _ => None,
                })
                .collect();
            let layout = crate::cabi::CLayout::from_program_full(
                program,
                &const_ints,
                ptr_size,
                crate::cabi::DataModel::host_default(),
            )?;
            let val = crate::cabi::eval_layout_intrinsic(expr, &layout, &const_ints)?
                .ok_or_else(|| "invalid layout intrinsic in const".to_string())?;
            Ok(ConstVal::Int(val))
        }
        Expr::OffsetOf { .. } => {
            resolve_struct_array_deps(raw, resolved, visiting, program, ptr_size)?;
            let const_ints: HashMap<String, i64> = resolved
                .iter()
                .filter_map(|(k, v)| match v {
                    ConstVal::Int(n) => Some((k.clone(), *n)),
                    _ => None,
                })
                .collect();
            let layout = crate::cabi::CLayout::from_program_full(
                program,
                &const_ints,
                ptr_size,
                crate::cabi::DataModel::host_default(),
            )?;
            let val = crate::cabi::eval_layout_intrinsic(expr, &layout, &const_ints)?
                .ok_or_else(|| "invalid offsetof in const".to_string())?;
            Ok(ConstVal::Int(val))
        }
        Expr::Unary { op, expr } => {
            let v = eval_expr(expr, raw, resolved, visiting, program, ptr_size, full64)?;
            match (op, v) {
                (UnOp::Neg, ConstVal::Int(n)) => Ok(ConstVal::Int(wrap(n.wrapping_neg()))),
                (UnOp::Neg, ConstVal::Float(f)) => Ok(ConstVal::Float(-f)),
                (UnOp::Not, ConstVal::Bool(b)) => Ok(ConstVal::Bool(!b)),
                (UnOp::Not, ConstVal::Nil) => Ok(ConstVal::Bool(true)),
                (UnOp::BitNot, ConstVal::Int(n)) => Ok(ConstVal::Int(wrap(!n))),
                (op, other) => Err(format!(
                    "unsupported const unary `{op:?}` on {}",
                    other.type_name()
                )),
            }
        }
        Expr::Binary { op, lhs, rhs } => {
            let lv = eval_expr(lhs, raw, resolved, visiting, program, ptr_size, full64)?;
            let rv = eval_expr(rhs, raw, resolved, visiting, program, ptr_size, full64)?;
            eval_binary(*op, lv, rv, full64)
        }
        Expr::IfElse { cond, then, els } => {
            match eval_expr(cond, raw, resolved, visiting, program, ptr_size, full64)? {
                ConstVal::Bool(true) => {
                    eval_expr(then, raw, resolved, visiting, program, ptr_size, full64)
                }
                ConstVal::Bool(false) | ConstVal::Nil => {
                    eval_expr(els, raw, resolved, visiting, program, ptr_size, full64)
                }
                other => Err(format!(
                    "const condition must be bool (strict truthiness), got {}",
                    other.type_name()
                )),
            }
        }
        Expr::Cast { expr, ty } => {
            let sub64 = full64 || matches!(ty, Type::Named(t) if t == "u64");
            let v = eval_expr(expr, raw, resolved, visiting, program, ptr_size, sub64)?;
            cast_const(v, ty)
        }
        _ => Err(
            "the value is not known at compile time; use `static`, or a function that makes the value"
                .into(),
        ),
    }
}

fn eval_binary(op: BinOp, lhs: ConstVal, rhs: ConstVal, full64: bool) -> Result<ConstVal, String> {
    use ConstVal::{Bool, Float, Int, Nil, Str};
    let wrap = |n: i64| n;
    let max_shift = 64i64;
    match (op, lhs, rhs) {
        (BinOp::Add | BinOp::AddAssign, Int(a), Int(b)) => Ok(Int(wrap(a.wrapping_add(b)))),
        (BinOp::Sub, Int(a), Int(b)) => Ok(Int(wrap(a.wrapping_sub(b)))),
        (BinOp::Mul, Int(a), Int(b)) => Ok(Int(wrap(a.wrapping_mul(b)))),
        (BinOp::Pow, Int(a), Int(b)) => {
            if b >= 0 {
                let mut acc: i64 = 1;
                let mut base = a;
                let mut e = b as u64;
                while e > 0 {
                    if e & 1 == 1 {
                        acc = acc.wrapping_mul(base);
                    }
                    e >>= 1;
                    if e > 0 {
                        base = base.wrapping_mul(base);
                    }
                }
                Ok(Int(wrap(acc)))
            } else {
                Ok(Float((a as f64).powf(b as f64)))
            }
        }
        (BinOp::Div, Int(a), Int(b)) => {
            if b == 0 {
                return Err("division by zero in const".into());
            }
            if full64 {
                Ok(Int(((a as u64) / (b as u64)) as i64))
            } else {
                Ok(Int(wrap(a.wrapping_div(b))))
            }
        }
        (BinOp::FloorDiv, Int(a), Int(b)) => {
            if b == 0 {
                return Err("division by zero in const".into());
            }
            if full64 {
                Ok(Int(((a as u64) / (b as u64)) as i64))
            } else if a == i64::MIN && b == -1 {
                Ok(Int(i64::MIN))
            } else {
                let q = a / b;
                let r = a % b;
                Ok(Int(if r != 0 && ((a ^ b) < 0) { q - 1 } else { q }))
            }
        }
        (BinOp::Mod, Int(a), Int(b)) => {
            if b == 0 {
                return Err("modulo by zero in const".into());
            }
            if full64 {
                Ok(Int(((a as u64) % (b as u64)) as i64))
            } else {
                Ok(Int(wrap(a.wrapping_rem(b))))
            }
        }
        (BinOp::BitAnd, Int(a), Int(b)) => Ok(Int(wrap(a & b))),
        (BinOp::BitOr, Int(a), Int(b)) => Ok(Int(wrap(a | b))),
        (BinOp::BitXor, Int(a), Int(b)) => Ok(Int(wrap(a ^ b))),
        (BinOp::Shl, Int(a), Int(b)) => {
            if b < 0 {
                return Err("negative shift count in const".into());
            }
            if b >= max_shift {
                Ok(Int(0))
            } else {
                Ok(Int(wrap(((a as u64) << (b as u32)) as i64)))
            }
        }
        (BinOp::Shr, Int(a), Int(b)) => {
            if b < 0 {
                return Err("negative shift count in const".into());
            }
            if b >= max_shift {
                Ok(Int(if !full64 && a < 0 { -1 } else { 0 }))
            } else if full64 {
                Ok(Int(((a as u64) >> (b as u32)) as i64))
            } else {
                Ok(Int(wrap(a >> (b as u32))))
            }
        }
        (BinOp::Add | BinOp::AddAssign, Float(a), Float(b)) => Ok(Float(a + b)),
        (BinOp::Sub, Float(a), Float(b)) => Ok(Float(a - b)),
        (BinOp::Mul, Float(a), Float(b)) => Ok(Float(a * b)),
        (BinOp::Pow, Float(a), Float(b)) => Ok(Float(a.powf(b))),
        (BinOp::Div, Float(a), Float(b)) => Ok(Float(a / b)),
        (BinOp::FloorDiv, Float(a), Float(b)) => Ok(Float((a / b).floor())),
        (BinOp::Mod, Float(a), Float(b)) => Ok(Float(a % b)),
        (op, Int(a), Float(b)) => eval_binary(op, Float(a as f64), Float(b), full64),
        (op, Float(a), Int(b)) => eval_binary(op, Float(a), Float(b as f64), full64),
        (BinOp::Add | BinOp::AddAssign, Str(a), Str(b)) => Ok(Str(Arc::new(a.concat(&b)))),

        (BinOp::Lt, Int(a), Int(b)) => Ok(Bool(a < b)),
        (BinOp::Le, Int(a), Int(b)) => Ok(Bool(a <= b)),
        (BinOp::Gt, Int(a), Int(b)) => Ok(Bool(a > b)),
        (BinOp::Ge, Int(a), Int(b)) => Ok(Bool(a >= b)),
        (BinOp::Lt, Float(a), Float(b)) => Ok(Bool(a < b)),
        (BinOp::Le, Float(a), Float(b)) => Ok(Bool(a <= b)),
        (BinOp::Gt, Float(a), Float(b)) => Ok(Bool(a > b)),
        (BinOp::Ge, Float(a), Float(b)) => Ok(Bool(a >= b)),
        (BinOp::Lt, Str(a), Str(b)) => Ok(Bool(a < b)),
        (BinOp::Le, Str(a), Str(b)) => Ok(Bool(a <= b)),
        (BinOp::Gt, Str(a), Str(b)) => Ok(Bool(a > b)),
        (BinOp::Ge, Str(a), Str(b)) => Ok(Bool(a >= b)),

        (BinOp::Eq, a, b) => Ok(Bool(consts_eq(&a, &b))),
        (BinOp::Ne, a, b) => Ok(Bool(!consts_eq(&a, &b))),

        (BinOp::And, Bool(a), Bool(b)) => Ok(Bool(a && b)),
        (BinOp::Or, Bool(a), Bool(b)) => Ok(Bool(a || b)),
        (BinOp::And, Nil, _) | (BinOp::And, _, Nil) => Ok(Bool(false)),
        (BinOp::Or, Bool(a), Nil) | (BinOp::Or, Nil, Bool(a)) => Ok(Bool(a)),
        (BinOp::Or, Nil, Nil) => Ok(Bool(false)),
        (BinOp::Coalesce, Nil, b) => Ok(b),
        (BinOp::Coalesce, a, _) => Ok(a),

        (op, l, r) => Err(format!(
            "unsupported const binary `{op:?}` on {} and {}",
            l.type_name(),
            r.type_name()
        )),
    }
}

fn consts_eq(a: &ConstVal, b: &ConstVal) -> bool {
    match (a, b) {
        (ConstVal::Int(x), ConstVal::Int(y)) => x == y,
        (ConstVal::Float(x), ConstVal::Float(y)) => x == y,
        (ConstVal::Int(x), ConstVal::Float(y)) => (*x as f64) == *y,
        (ConstVal::Float(x), ConstVal::Int(y)) => *x == (*y as f64),
        (ConstVal::Bool(x), ConstVal::Bool(y)) => x == y,
        (ConstVal::Str(x), ConstVal::Str(y)) => x == y,
        (ConstVal::Nil, ConstVal::Nil) => true,
        _ => false,
    }
}

fn subst_fn(
    f: &mut FnDef,
    consts: &HashMap<String, ConstVal>,
    const_ints: &HashMap<String, i64>,
) -> Result<(), String> {
    let empty = HashSet::new();
    for p in f.params.iter_mut() {
        resolve_type_consts(&mut p.ty, const_ints)?;
        if let Some(d) = &mut p.default {
            subst_expr(d, consts, const_ints, &empty)?;
        }
    }
    resolve_type_consts(&mut f.ret, const_ints)?;
    let mut shadowed = HashSet::new();
    for p in &f.params {
        shadowed.insert(p.name.clone());
    }
    subst_block(&mut f.body, consts, const_ints, &mut shadowed)
}

fn subst_block(
    body: &mut [Stmt],
    consts: &HashMap<String, ConstVal>,
    const_ints: &HashMap<String, i64>,
    shadowed: &mut HashSet<String>,
) -> Result<(), String> {
    for stmt in body.iter_mut() {
        subst_stmt(stmt, consts, const_ints, shadowed)?;
    }
    Ok(())
}

fn subst_stmt(
    stmt: &mut Stmt,
    consts: &HashMap<String, ConstVal>,
    const_ints: &HashMap<String, i64>,
    shadowed: &mut HashSet<String>,
) -> Result<(), String> {
    match stmt {
        Stmt::Let { name, ty, value, .. } => {
            resolve_type_consts(ty, const_ints)?;
            subst_expr(value, consts, const_ints, shadowed)?;
            shadowed.insert(name.clone());
        }
        Stmt::Assign { target, value } => {
            subst_expr(value, consts, const_ints, shadowed)?;
            subst_assign_target(target, consts, const_ints, shadowed)?;
        }
        Stmt::DerefAssign { ptr, value } => {
            subst_expr(ptr, consts, const_ints, shadowed)?;
            subst_expr(value, consts, const_ints, shadowed)?;
        }
        Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Raise(e) | Stmt::Yield(Some(e)) => {
            subst_expr(e, consts, const_ints, shadowed)?;
        }
        Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            subst_expr(cond, consts, const_ints, shadowed)?;
            let mut then_s = shadowed.clone();
            subst_block(then, consts, const_ints, &mut then_s)?;
            for (c, b) in elifs.iter_mut() {
                subst_expr(c, consts, const_ints, shadowed)?;
                let mut eb = shadowed.clone();
                subst_block(b, consts, const_ints, &mut eb)?;
            }
            if let Some(b) = els {
                let mut es = shadowed.clone();
                subst_block(b, consts, const_ints, &mut es)?;
            }
        }
        Stmt::While { cond, body } => {
            subst_expr(cond, consts, const_ints, shadowed)?;
            let mut inner = shadowed.clone();
            subst_block(body, consts, const_ints, &mut inner)?;
        }
        Stmt::For { var, iter, body } => {
            subst_expr(iter, consts, const_ints, shadowed)?;
            let mut inner = shadowed.clone();
            inner.insert(var.clone());
            subst_block(body, consts, const_ints, &mut inner)?;
        }
        Stmt::Try {
            body,
            catch_var,
            catch_body,
        } => {
            let mut tb = shadowed.clone();
            subst_block(body, consts, const_ints, &mut tb)?;
            let mut cb = shadowed.clone();
            cb.insert(catch_var.clone());
            subst_block(catch_body, consts, const_ints, &mut cb)?;
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            let mut inner = shadowed.clone();
            subst_block(body, consts, const_ints, &mut inner)?;
        }
    }
    Ok(())
}

fn subst_assign_target(
    target: &mut Expr,
    consts: &HashMap<String, ConstVal>,
    const_ints: &HashMap<String, i64>,
    shadowed: &HashSet<String>,
) -> Result<(), String> {
    match target {
        Expr::Ident(n) => {
            if !shadowed.contains(n) && consts.contains_key(n) {
                return Err(format!("cannot assign to const `{n}`"));
            }
        }
        Expr::Field { obj, .. } => subst_expr(obj, consts, const_ints, shadowed)?,
        Expr::Index { obj, index } => {
            subst_expr(obj, consts, const_ints, shadowed)?;
            subst_expr(index, consts, const_ints, shadowed)?;
        }
        other => subst_expr(other, consts, const_ints, shadowed)?,
    }
    Ok(())
}

fn subst_expr(
    e: &mut Expr,
    consts: &HashMap<String, ConstVal>,
    const_ints: &HashMap<String, i64>,
    shadowed: &HashSet<String>,
) -> Result<(), String> {
    match e {
        Expr::Ident(name) => {
            if !shadowed.contains(name) {
                if let Some(val) = consts.get(name) {
                    *e = val.to_expr();
                }
            }
        }
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Str(_)
        | Expr::ByteStr(_)
        | Expr::Utf16Str(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Zeroed
        | Expr::SelfExpr => {}
        Expr::SizeOf(ty) | Expr::AlignOf(ty) => {
            resolve_type_consts(ty, const_ints)?;
        }
        Expr::OffsetOf { .. } => {}
        Expr::FStr(parts) => {
            for p in parts.iter_mut() {
                if let FStrPart::Expr(ex) = p {
                    subst_expr(ex, consts, const_ints, shadowed)?;
                }
            }
        }
        Expr::Unary { expr, .. } | Expr::Deref(expr) | Expr::AddrOf(expr) | Expr::Await(expr) => {
            subst_expr(expr, consts, const_ints, shadowed)?
        }
        Expr::Cast { expr, ty } => {
            resolve_type_consts(ty, const_ints)?;
            subst_expr(expr, consts, const_ints, shadowed)?;
        }
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs.iter_mut() {
                subst_expr(a, consts, const_ints, shadowed)?;
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            subst_expr(lhs, consts, const_ints, shadowed)?;
            subst_expr(rhs, consts, const_ints, shadowed)?;
        }
        Expr::Call { callee, args } => {
            subst_expr(callee, consts, const_ints, shadowed)?;
            for a in args.iter_mut() {
                subst_expr(a, consts, const_ints, shadowed)?;
            }
        }
        Expr::NamedCall { callee, args } => {
            subst_expr(callee, consts, const_ints, shadowed)?;
            for (_, a) in args.iter_mut() {
                subst_expr(a, consts, const_ints, shadowed)?;
            }
        }
        Expr::Field { obj, .. } => subst_expr(obj, consts, const_ints, shadowed)?,
        Expr::Method { obj, args, .. } => {
            subst_expr(obj, consts, const_ints, shadowed)?;
            for a in args.iter_mut() {
                subst_expr(a, consts, const_ints, shadowed)?;
            }
        }
        Expr::List(xs) => {
            for x in xs.iter_mut() {
                subst_expr(x, consts, const_ints, shadowed)?;
            }
        }
        Expr::Map(pairs) => {
            for (k, v) in pairs.iter_mut() {
                subst_expr(k, consts, const_ints, shadowed)?;
                subst_expr(v, consts, const_ints, shadowed)?;
            }
        }
        Expr::Range { lo, hi } => {
            subst_expr(lo, consts, const_ints, shadowed)?;
            subst_expr(hi, consts, const_ints, shadowed)?;
        }
        Expr::IfElse { cond, then, els } => {
            subst_expr(cond, consts, const_ints, shadowed)?;
            subst_expr(then, consts, const_ints, shadowed)?;
            subst_expr(els, consts, const_ints, shadowed)?;
        }
        Expr::ListComp {
            elem,
            var,
            iter,
            cond,
        } => {
            subst_expr(iter, consts, const_ints, shadowed)?;
            let mut inner = shadowed.clone();
            inner.insert(var.clone());
            subst_expr(elem, consts, const_ints, &inner)?;
            if let Some(c) = cond {
                subst_expr(c, consts, const_ints, &inner)?;
            }
        }
        Expr::Index { obj, index } => {
            subst_expr(obj, consts, const_ints, shadowed)?;
            subst_expr(index, consts, const_ints, shadowed)?;
        }
        Expr::Slice { obj, lo, hi } => {
            subst_expr(obj, consts, const_ints, shadowed)?;
            if let Some(l) = lo {
                subst_expr(l, consts, const_ints, shadowed)?;
            }
            if let Some(h) = hi {
                subst_expr(h, consts, const_ints, shadowed)?;
            }
        }
        Expr::Lambda { params, body } => {
            let mut inner = shadowed.clone();
            for p in params {
                inner.insert(p.clone());
            }
            subst_block(body, consts, const_ints, &mut inner)?;
        }
        Expr::Closure { captures, .. } => {
            for c in captures.iter_mut() {
                subst_expr(c, consts, const_ints, shadowed)?;
            }
        }
        Expr::TypeApp { callee, .. } => subst_expr(callee, consts, const_ints, shadowed)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Item;

    #[test]
    fn chained_bitwise_consts_and_shadowing() {
        let src = "const BASE = 0x10\nconst MASK = (BASE | 0x03) << 2\nconst INV = ~0 & 0xFF\nfn f(BASE):\n    return BASE + MASK + INV\nfn g():\n    let X = 1\n    return MASK\n";
        let mut prog = crate::parse_program(src).unwrap();
        expand_program(&mut prog).unwrap();
        assert!(!prog.iter().any(|it| matches!(it, Item::Const { .. })));
        let f = prog
            .iter()
            .find_map(|it| match it {
                Item::Fn(f) if f.name == "f" => Some(f),
                _ => None,
            })
            .unwrap();
        // `BASE` param is shadowed -> stays Ident("BASE"); `MASK` -> 0x13<<2 = 76; `INV` -> 255
        let ret = f
            .body
            .iter()
            .find_map(|s| match s {
                Stmt::Return(Some(e)) => Some(e),
                _ => None,
            })
            .unwrap();
        let dbg = format!("{ret:?}");
        assert!(dbg.contains("Ident(\"BASE\")"), "shadowed param must remain: {dbg}");
        assert!(dbg.contains("Int(76)"), "MASK must fold to 76: {dbg}");
        assert!(dbg.contains("Int(255)"), "INV must fold to 255: {dbg}");
    }

    #[test]
    fn const_errors_detected() {
        let mut cyc = crate::parse_program("const A = B + 1\nconst B = A + 1\n").unwrap();
        assert!(expand_program(&mut cyc).is_err());

        let mut div0 = crate::parse_program("const Z = 10 / 0\n").unwrap();
        assert!(expand_program(&mut div0).is_err());

        let mut neg_shift = crate::parse_program("const S = 1 << -1\n").unwrap();
        assert!(expand_program(&mut neg_shift).is_err());

        let mut assign_const = crate::parse_program("const C = 5\nfn f():\n    C = 6\n").unwrap();
        assert!(expand_program(&mut assign_const).is_err());
    }
}
