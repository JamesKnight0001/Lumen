//! Values of a wanted type: float conversions, struct constructors and copies.

use super::*;

/// `value` for a place of type `ty`.
pub(super) fn gen_expr_as(value: &Expr, ty: &Type, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
    gen_float_as(value, float_type(ty), ctx, out)
}

/// `value`, converted when the place is a float and `value` is an integer or a
/// float of the other size.
fn gen_float_as(value: &Expr, wanted: Option<bool>, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
    if let Expr::IfElse { cond, then, els } = value {
        let kind = wanted.or_else(|| ctx.float_kind(value));
        return gen_choice(cond, then, els, kind, ctx, out);
    }
    let Some(is_f64) = wanted else {
        return gen_expr(value, ctx, out);
    };
    let literal = match value {
        Expr::Int(n) => Some(*n as f64),
        Expr::Float(x) => Some(*x),
        Expr::Unary { op: UnOp::Neg, expr } => match &**expr {
            Expr::Int(n) => Some(-(*n as f64)),
            Expr::Float(x) => Some(-x),
            _ => None,
        },
        _ => None,
    };
    if let Some(x) = literal {
        let bits = if is_f64 { x.to_bits() as i64 } else { (x as f32).to_bits() as i64 };
        return Ok(bits.to_string());
    }
    let has = ctx.float_kind(value);
    let v = gen_expr(value, ctx, out)?;
    if has.is_none() && ctx.is_integer_expr(value) {
        let r = ctx.reg();
        let from = if ctx.is_unsigned_expr(value) { "uitofp" } else { "sitofp" };
        let to = if is_f64 { "double" } else { "float" };
        let _ = writeln!(out, "  {r} = {from} i64 {v} to {to}");
        return Ok(fp_to_i64(&r, is_f64, ctx, out));
    }
    if has.is_none() || has == wanted {
        return Ok(v);
    }
    let from = i64_to_fp(&v, !is_f64, ctx, out);
    let r = ctx.reg();
    let change = if is_f64 { "fpext float" } else { "fptrunc double" };
    let to = if is_f64 { "double" } else { "float" };
    let _ = writeln!(out, "  {r} = {change} {from} to {to}");
    Ok(fp_to_i64(&r, is_f64, ctx, out))
}

/// `then if cond else els`. Only the chosen side runs.
fn gen_choice(
    cond: &Expr,
    then: &Expr,
    els: &Expr,
    kind: Option<bool>,
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<String, String> {
    let sides: [&dyn Fn(&mut Ctx, &mut String) -> Result<String, String>; 2] = [
        &|ctx, out| gen_float_as(then, kind, ctx, out),
        &|ctx, out| gen_float_as(els, kind, ctx, out),
    ];
    choose(cond, sides, ctx, out)
}

/// The 64 bits of the side that `cond` chooses.
fn choose(
    cond: &Expr,
    sides: [&dyn Fn(&mut Ctx, &mut String) -> Result<String, String>; 2],
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<String, String> {
    let c = gen_expr(cond, ctx, out)?;
    let (test, slot) = (ctx.reg(), ctx.reg());
    let (yes, no, end) = (ctx.lbl("if.yes"), ctx.lbl("if.no"), ctx.lbl("if.end"));
    let _ = writeln!(out, "  {test} = icmp ne i64 {c}, 0");
    let _ = writeln!(out, "  {slot} = alloca i64");
    let _ = writeln!(out, "  br i1 {test}, label %{yes}, label %{no}");
    for (label, side) in [&yes, &no].into_iter().zip(sides) {
        let _ = writeln!(out, "{label}:");
        let v = side(ctx, out)?;
        let _ = writeln!(out, "  store i64 {v}, ptr {slot}");
        let _ = writeln!(out, "  br label %{end}");
    }
    let _ = writeln!(out, "{end}:");
    let r = ctx.reg();
    let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
    Ok(r)
}

/// Store `value` through the resolved access `acc`.
pub(super) fn gen_store(acc: &ResolvedCAccess, value: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<(), String> {
    if !matches!(acc.ty, CType::Struct(_) | CType::Array(..)) {
        let v = gen_scalar(&acc.ty, value, ctx, out)?;
        return gen_caccess_store(acc, &v, ctx, out);
    }
    let (size, align) = (acc.ty.size(ctx.cabi), acc.align.max(1));
    // The new value can read the old one, so it is complete before the copy.
    let from = gen_aggregate(&acc.ty, value, ctx, out)?;
    let to = gen_caccess_addr(acc, ctx, out)?;
    fs_copy_struct(&to, &from, size, align, ctx, out);
    Ok(())
}

fn gen_scalar(ty: &CType, value: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
    let wanted = match ty {
        CType::F32 => Some(false),
        CType::F64 => Some(true),
        _ => None,
    };
    gen_float_as(value, wanted, ctx, out)
}

/// The struct that `value` constructs with `S(...)`.
pub(super) fn constructed<'e>(value: &'e Expr, ctx: &Ctx) -> Option<&'e str> {
    let (Expr::Call { callee, .. } | Expr::NamedCall { callee, .. }) = value else {
        return None;
    };
    let Expr::Ident(name) = &**callee else {
        return None;
    };
    (ctx.cabi.get(name).is_some() && !ctx.fns.contains_key(name)).then_some(name)
}

/// Any `then if cond else els`.
pub(super) fn gen_if_else(value: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
    gen_float_as(value, None, ctx, out)
}

/// The address of `value`, a struct or an array of type `ty`.
pub(super) fn gen_aggregate(ty: &CType, value: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
    if constructed(value, ctx).is_some() || matches!(value, Expr::Zeroed | Expr::List(_)) {
        let buf = ctx.reg();
        let (size, align) = (ty.size(ctx.cabi), ty.align(ctx.cabi).max(1));
        let _ = writeln!(out, "  {buf} = alloca [{size} x i8], align {align}");
        gen_init(&buf, ty, align, value, ctx, out)?;
        return Ok(buf);
    }
    if let Expr::IfElse { cond, then, els } = value {
        let address = |side: &Expr, ctx: &mut Ctx, out: &mut String| {
            gen_aggregate(ty, side, ctx, out).map(|p| ptr_to_int(&p, ctx, out))
        };
        let chosen = choose(
            cond,
            [&|ctx, out| address(then, ctx, out), &|ctx, out| address(els, ctx, out)],
            ctx,
            out,
        )?;
        return Ok(int_to_ptr(&chosen, ctx, out));
    }
    let found = match value {
        Expr::Ident(name) => ctx.var_types.get(name).and_then(|t| ctx.cabi.resolve_type(t).ok()),
        Expr::Call { .. } | Expr::Method { .. } => {
            fs_returned_type(value, ctx).and_then(|t| ctx.cabi.resolve_type(&t).ok())
        }
        _ => cabi::resolve_addr(value, ctx.cabi, &ctx.var_types)?.map(|acc| acc.ty),
    };
    if found.as_ref() != Some(ty) {
        return Err(format!("freestanding: expected a value of type {}", ctype_name(ty)));
    }
    let address = match value {
        Expr::Call { .. } | Expr::Method { .. } => gen_expr(value, ctx, out)?,
        _ => gen_expr(&Expr::AddrOf(Box::new(value.clone())), ctx, out)?,
    };
    Ok(int_to_ptr(&address, ctx, out))
}

fn ctype_name(ty: &CType) -> String {
    match ty {
        CType::Struct(name) => format!("'{name}'"),
        CType::Array(of, n) => format!("[{}; {n}]", ctype_name(of)),
        other => other.c_name(),
    }
}

/// Fill the new memory at `to` with `value`.
pub(super) fn gen_init(
    to: &str,
    ty: &CType,
    align: usize,
    value: &Expr,
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<(), String> {
    let size = ty.size(ctx.cabi);
    match (ty, value) {
        (CType::Struct(_) | CType::Array(..), Expr::Zeroed) => {
            let int = ctx.ptr_int_ty();
            let sym = format!("llvm.memset.p0.{int}");
            ctx.need(&sym, &format!("void @{sym}(ptr, i8, {int}, i1)"));
            let _ = writeln!(out, "  call void @{sym}(ptr {to}, i8 0, {int} {size}, i1 false)");
            Ok(())
        }
        (CType::Array(of, n), Expr::List(items)) => {
            if items.len() != *n {
                return Err(format!("freestanding: array of {n} elements initialized with {}", items.len()));
            }
            let step = of.size(ctx.cabi);
            for (i, item) in items.iter().enumerate() {
                gen_init_at(to, i * step, of, align, item, ctx, out)?;
            }
            Ok(())
        }
        (CType::Struct(name), Expr::Call { args, .. }) if constructed(value, ctx) == Some(name) => {
            let layout = ctx.cabi;
            let st = layout.get(name).ok_or("internal: struct without a layout")?;
            let wanted = if st.is_union { args.len().min(1) } else { st.fields.len() };
            if args.len() != wanted {
                return Err(if st.is_union {
                    format!("repr(C) union '{name}' takes at most 1 value, got {}", args.len())
                } else {
                    format!(
                        "repr(C) struct '{name}' expects {wanted} field(s), got {}; name the fields to leave the rest zero",
                        args.len()
                    )
                });
            }
            gen_init(to, ty, align, &Expr::Zeroed, ctx, out)?;
            for (field, arg) in st.fields.iter().zip(args) {
                gen_init_field(to, st, field, align, arg, ctx, out)?;
            }
            Ok(())
        }
        (CType::Struct(name), Expr::NamedCall { args, .. }) if constructed(value, ctx) == Some(name) => {
            let layout = ctx.cabi;
            let st = layout.get(name).ok_or("internal: struct without a layout")?;
            gen_init(to, ty, align, &Expr::Zeroed, ctx, out)?;
            for (fname, arg) in args {
                let field =
                    st.field(fname).ok_or_else(|| format!("repr(C) struct '{name}' has no field '{fname}'"))?;
                gen_init_field(to, st, field, align, arg, ctx, out)?;
            }
            Ok(())
        }
        (CType::Struct(_) | CType::Array(..), _) => {
            let from = gen_aggregate(ty, value, ctx, out)?;
            fs_copy_struct(to, &from, size, align, ctx, out);
            Ok(())
        }
        _ => {
            let v = gen_scalar(ty, value, ctx, out)?;
            gen_scalar_store(ty, to, &v, "", &format!(", align {align}"), ctx, out)
        }
    }
}

fn gen_init_field(
    to: &str,
    st: &cabi::CStruct,
    field: &cabi::CField,
    align: usize,
    value: &Expr,
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<(), String> {
    if field.bit_offset.is_some() {
        return Err(format!(
            "freestanding: '{}.{}' is a bit field, which a constructor cannot set",
            st.name, field.name
        ));
    }
    gen_init_at(to, field.offset, &field.ty, align, value, ctx, out)
}

/// Fill the part of `base` at `offset`. `align` is the alignment of `base`.
fn gen_init_at(
    base: &str,
    offset: usize,
    ty: &CType,
    align: usize,
    value: &Expr,
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<(), String> {
    let at = ctx.reg();
    let _ = writeln!(out, "  {at} = getelementptr i8, ptr {base}, {} {offset}", ctx.ptr_int_ty());
    // The alignment that both the base and the offset have.
    let align = if offset == 0 { align } else { align.min(1 << offset.trailing_zeros()) };
    gen_init(&at, ty, align.min(ty.align(ctx.cabi)).max(1), value, ctx, out)
}
