//! C memory access.

use super::*;

pub(super) fn int_to_ptr(v: &str, ctx: &mut Ctx, out: &mut String) -> String {
    if ctx.ptr_size == 4 {
        let t32 = ctx.reg();
        let _ = writeln!(out, "  {t32} = trunc i64 {v} to i32");
        let p = ctx.reg();
        let _ = writeln!(out, "  {p} = inttoptr i32 {t32} to ptr");
        p
    } else {
        let p = ctx.reg();
        let _ = writeln!(out, "  {p} = inttoptr i64 {v} to ptr");
        p
    }
}

pub(super) fn ptr_to_int(p: &str, ctx: &mut Ctx, out: &mut String) -> String {
    if ctx.ptr_size == 4 {
        let i32v = ctx.reg();
        let _ = writeln!(out, "  {i32v} = ptrtoint ptr {p} to i32");
        let r = ctx.reg();
        let _ = writeln!(out, "  {r} = zext i32 {i32v} to i64");
        r
    } else {
        let r = ctx.reg();
        let _ = writeln!(out, "  {r} = ptrtoint ptr {p} to i64");
        r
    }
}

pub(super) fn gen_caccess_addr(
    acc: &ResolvedCAccess,
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<String, String> {
    let mut p = if matches!(&acc.base, Expr::Ident(n) if ctx.statics.contains_key(n) && acc.is_stack_val) {
        let Expr::Ident(n) = &acc.base else { unreachable!() };
        let sym = &ctx.statics[n].0;
        format!("@{sym}")
    } else {
        let base_v = gen_expr(&acc.base, ctx, out)?;
        int_to_ptr(&base_v, ctx, out)
    };
    let pty = ctx.ptr_int_ty();
    for (idx_expr, stride) in &acc.dyn_terms {
        let idx = gen_expr(idx_expr, ctx, out)?;
        let scaled = if *stride == 1 {
            idx
        } else {
            let m = ctx.reg();
            let _ = writeln!(out, "  {m} = mul i64 {idx}, {}", *stride as i64);
            m
        };
        let off = if ctx.ptr_size == 4 {
            let t = ctx.reg();
            let _ = writeln!(out, "  {t} = trunc i64 {scaled} to i32");
            t
        } else {
            scaled
        };
        let next = ctx.reg();
        let _ = writeln!(out, "  {next} = getelementptr i8, ptr {p}, {pty} {off}");
        p = next;
    }
    if acc.const_offset != 0 {
        let next = ctx.reg();
        let _ = writeln!(
            out,
            "  {next} = getelementptr i8, ptr {p}, {pty} {}",
            acc.const_offset
        );
        p = next;
    }
    Ok(p)
}

pub(super) fn gen_caccess_load(
    acc: &ResolvedCAccess,
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<String, String> {
    if matches!(acc.ty, CType::Struct(_) | CType::Array(_, _)) {
        let a = gen_caccess_addr(acc, ctx, out)?;
        return Ok(ptr_to_int(&a, ctx, out));
    }
    let a = gen_caccess_addr(acc, ctx, out)?;
    let vol = if acc.is_volatile { " volatile" } else { "" };
    let align = if acc.is_volatile {
        String::new()
    } else {
        format!(", align {}", acc.align.max(1))
    };
    match &acc.ty {
        CType::I8 => {
            let v = ctx.reg();
            let _ = writeln!(out, "  {v} = load{vol} i8, ptr {a}{align}");
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = sext i8 {v} to i64");
            Ok(r)
        }
        CType::I16 => {
            let v = ctx.reg();
            let _ = writeln!(out, "  {v} = load{vol} i16, ptr {a}{align}");
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = sext i16 {v} to i64");
            Ok(r)
        }
        CType::I32 => {
            let v = ctx.reg();
            let _ = writeln!(out, "  {v} = load{vol} i32, ptr {a}{align}");
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = sext i32 {v} to i64");
            Ok(r)
        }
        CType::U8 => {
            let v = ctx.reg();
            let _ = writeln!(out, "  {v} = load{vol} i8, ptr {a}{align}");
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = zext i8 {v} to i64");
            Ok(r)
        }
        CType::U16 => {
            let v = ctx.reg();
            let _ = writeln!(out, "  {v} = load{vol} i16, ptr {a}{align}");
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = zext i16 {v} to i64");
            Ok(r)
        }
        CType::U32 => {
            let v = ctx.reg();
            let _ = writeln!(out, "  {v} = load{vol} i32, ptr {a}{align}");
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = zext i32 {v} to i64");
            Ok(r)
        }
        CType::I64 | CType::U64 => {
            let v = ctx.reg();
            let _ = writeln!(out, "  {v} = load{vol} i64, ptr {a}{align}");
            Ok(v)
        }
        CType::Bool => {
            let v = ctx.reg();
            let _ = writeln!(out, "  {v} = load{vol} i8, ptr {a}{align}");
            let c = ctx.reg();
            let _ = writeln!(out, "  {c} = icmp ne i8 {v}, 0");
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = zext i1 {c} to i64");
            Ok(r)
        }
        CType::Ptr(_) | CType::FnPtr => {
            let v = ctx.reg();
            let _ = writeln!(out, "  {v} = load{vol} ptr, ptr {a}{align}");
            Ok(ptr_to_int(&v, ctx, out))
        }
        CType::F32 => {
            let v = ctx.reg();
            let b32 = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(out, "  {v} = load{vol} float, ptr {a}{align}");
            let _ = writeln!(out, "  {b32} = bitcast float {v} to i32");
            let _ = writeln!(out, "  {r} = zext i32 {b32} to i64");
            Ok(r)
        }
        CType::F64 => {
            let v = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(out, "  {v} = load{vol} double, ptr {a}{align}");
            let _ = writeln!(out, "  {r} = bitcast double {v} to i64");
            Ok(r)
        }
        CType::F16 | CType::Bf16 => {
            Err("freestanding subset does not support f16/bf16 C fields".into())
        }
        CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => unreachable!(),
    }
}

pub(super) fn gen_caccess_store(
    acc: &ResolvedCAccess,
    v: &str,
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<(), String> {
    if matches!(acc.ty, CType::Struct(_) | CType::Array(_, _)) {
        return Err("freestanding: cannot write C aggregate as scalar".into());
    }
    let a = gen_caccess_addr(acc, ctx, out)?;
    let vol = if acc.is_volatile { " volatile" } else { "" };
    let align = if acc.is_volatile {
        String::new()
    } else {
        format!(", align {}", acc.align.max(1))
    };
    gen_scalar_store(&acc.ty, &a, v, vol, &align, ctx, out)
}

/// Store the scalar `v` at the address `a`. `vol` and `align` are IR text.
pub(super) fn gen_scalar_store(
    ty: &CType,
    a: &str,
    v: &str,
    vol: &str,
    align: &str,
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<(), String> {
    match ty {
        CType::I8 | CType::U8 => {
            let t = ctx.reg();
            let _ = writeln!(out, "  {t} = trunc i64 {v} to i8");
            let _ = writeln!(out, "  store{vol} i8 {t}, ptr {a}{align}");
        }
        CType::I16 | CType::U16 => {
            let t = ctx.reg();
            let _ = writeln!(out, "  {t} = trunc i64 {v} to i16");
            let _ = writeln!(out, "  store{vol} i16 {t}, ptr {a}{align}");
        }
        CType::I32 | CType::U32 => {
            let t = ctx.reg();
            let _ = writeln!(out, "  {t} = trunc i64 {v} to i32");
            let _ = writeln!(out, "  store{vol} i32 {t}, ptr {a}{align}");
        }
        CType::I64 | CType::U64 => {
            let _ = writeln!(out, "  store{vol} i64 {v}, ptr {a}{align}");
        }
        CType::Bool => {
            let c = ctx.reg();
            let _ = writeln!(out, "  {c} = icmp ne i64 {v}, 0");
            let b = ctx.reg();
            let _ = writeln!(out, "  {b} = zext i1 {c} to i8");
            let _ = writeln!(out, "  store{vol} i8 {b}, ptr {a}{align}");
        }
        CType::Ptr(_) | CType::FnPtr => {
            let pv = int_to_ptr(v, ctx, out);
            let _ = writeln!(out, "  store{vol} ptr {pv}, ptr {a}{align}");
        }
        CType::F32 => {
            let t32 = ctx.reg();
            let fv = ctx.reg();
            let _ = writeln!(out, "  {t32} = trunc i64 {v} to i32");
            let _ = writeln!(out, "  {fv} = bitcast i32 {t32} to float");
            let _ = writeln!(out, "  store{vol} float {fv}, ptr {a}{align}");
        }
        CType::F64 => {
            let fv = ctx.reg();
            let _ = writeln!(out, "  {fv} = bitcast i64 {v} to double");
            let _ = writeln!(out, "  store{vol} double {fv}, ptr {a}{align}");
        }
        CType::F16 | CType::Bf16 => {
            return Err("freestanding subset does not support f16/bf16 C fields".into());
        }
        CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => unreachable!(),
    }
    Ok(())
}
