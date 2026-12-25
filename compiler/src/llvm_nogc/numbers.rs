//! `simd`, `math` and `bits`.

use super::*;

impl LlvmGen {
    pub(super) fn ng_vec_desc(suffix: &str) -> Option<(NativeTy, usize, &'static str, &'static str)> {
        match suffix {
            "f32x4" => Some((NativeTy::F32, 4, "v4f32", "<4 x float>")),
            "f32x8" => Some((NativeTy::F32, 8, "v8f32", "<8 x float>")),
            "f32x16" => Some((NativeTy::F32, 16, "v16f32", "<16 x float>")),
            "f64x2" => Some((NativeTy::F64, 2, "v2f64", "<2 x double>")),
            "f64x4" => Some((NativeTy::F64, 4, "v4f64", "<4 x double>")),
            "f64x8" => Some((NativeTy::F64, 8, "v8f64", "<8 x double>")),
            "i8x16" => Some((NativeTy::I8, 16, "v16i8", "<16 x i8>")),
            "u8x16" => Some((NativeTy::U8, 16, "v16i8", "<16 x i8>")),
            "i16x8" => Some((NativeTy::I16, 8, "v8i16", "<8 x i16>")),
            "i32x4" => Some((NativeTy::I32, 4, "v4i32", "<4 x i32>")),
            "i32x8" => Some((NativeTy::I32, 8, "v8i32", "<8 x i32>")),
            "i64x4" => Some((NativeTy::I64, 4, "v4i64", "<4 x i64>")),
            "f16x8" => Some((NativeTy::F16, 8, "v8f16", "<8 x half>")),
            "bf16x8" => Some((NativeTy::Bf16, 8, "v8bf16", "<8 x bfloat>")),
            _ => None,
        }
    }

    pub(super) fn ng_vec_mask_el(el: &NativeTy) -> NativeTy {
        match el {
            NativeTy::F64 | NativeTy::I64 | NativeTy::U64 => NativeTy::I64,
            NativeTy::F16 | NativeTy::Bf16 | NativeTy::I16 | NativeTy::U16 => NativeTy::I16,
            NativeTy::I8 | NativeTy::U8 => NativeTy::I8,
            _ => NativeTy::I32,
        }
    }

    pub(super) fn ng_simd_vec_ret(name: &str) -> Option<NativeTy> {
        for pfx in [
            "splat_", "load_", "fma_", "min_", "max_", "abs_", "sqrt_", "select_", "shuffle_",
            "insert_", "gather_",
        ] {
            if let Some(s) = name.strip_prefix(pfx) {
                if let Some((el, lanes, _, _)) = Self::ng_vec_desc(s) {
                    return Some(NativeTy::Vec(Box::new(el), lanes));
                }
            }
        }
        for pfx in ["cmp_eq_", "cmp_ne_", "cmp_lt_", "cmp_le_", "cmp_gt_", "cmp_ge_"] {
            if let Some(s) = name.strip_prefix(pfx) {
                if let Some((el, lanes, _, _)) = Self::ng_vec_desc(s) {
                    return Some(NativeTy::Vec(Box::new(Self::ng_vec_mask_el(&el)), lanes));
                }
            }
        }
        if let Some(s) = name
            .strip_prefix("hsum_")
            .or_else(|| name.strip_prefix("extract_"))
        {
            if let Some((el, _, _, _)) = Self::ng_vec_desc(s) {
                return Some(el);
            }
        }
        if let Some(s) = name
            .strip_prefix("store_")
            .or_else(|| name.strip_prefix("scatter_"))
        {
            if Self::ng_vec_desc(s).is_some() {
                return Some(NativeTy::Void);
            }
        }
        None
    }

    pub(super) fn ng_simd_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        if let Some(suffix) = name.strip_prefix("splat_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 1 {
                    return Err(format!("@nogc: simd.{name} expects 1 arg"));
                }
                let (v, vt) = self.ng_expr(&args[0], Some(&el), ctx, out)?;
                let cv = self.ng_coerce(&v, &vt, &el, out)?;
                let ins = self.vreg();
                let res = self.vreg();
                let _ = writeln!(
                    out,
                    "  {ins} = insertelement {vll} poison, {} {cv}, i32 0",
                    el.llty()
                );
                let _ = writeln!(
                    out,
                    "  {res} = shufflevector {vll} {ins}, {vll} poison, <{lanes} x i32> zeroinitializer"
                );
                return Ok((res, NativeTy::Vec(Box::new(el), lanes)));
            }
        }
        if let Some(suffix) = name.strip_prefix("load_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 1 {
                    return Err(format!("@nogc: simd.{name} expects 1 ptr arg"));
                }
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let res = self.vreg();
                let _ = writeln!(out, "  {res} = load {vll}, ptr {p}, align 1");
                return Ok((res, NativeTy::Vec(Box::new(el), lanes)));
            }
        }
        if let Some(suffix) = name.strip_prefix("store_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 2 {
                    return Err(format!("@nogc: simd.{name} expects 2 args (ptr, vec)"));
                }
                let vty = NativeTy::Vec(Box::new(el), lanes);
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (vv, vt) = self.ng_expr(&args[1], Some(&vty), ctx, out)?;
                if vt != vty {
                    return Err(format!("@nogc: simd.{name} expected {suffix} vector"));
                }
                let _ = writeln!(out, "  store {vll} {vv}, ptr {p}, align 1");
                return Ok(("0".into(), NativeTy::Void));
            }
        }
        if let Some(suffix) = name.strip_prefix("fma_") {
            if let Some((el, lanes, ll_suf, vll)) = Self::ng_vec_desc(suffix) {
                if !el.is_float() {
                    return Err(format!("@nogc: simd.{name} requires float vector"));
                }
                if args.len() != 3 {
                    return Err(format!("@nogc: simd.{name} expects 3 vector args"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (a, at) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                let (b, bt) = self.ng_expr(&args[1], Some(&vty), ctx, out)?;
                let (c, ct) = self.ng_expr(&args[2], Some(&vty), ctx, out)?;
                if at != vty || bt != vty || ct != vty {
                    return Err(format!("@nogc: simd.{name} requires three {suffix} vectors"));
                }
                let fm = if ctx.fastmath { " fast" } else { "" };
                if matches!(el, NativeTy::Bf16) {
                    let fll = format!("<{lanes} x float>");
                    let fsuf = format!("v{lanes}f32");
                    let ae = self.vreg();
                    let be = self.vreg();
                    let ce = self.vreg();
                    let _ = writeln!(out, "  {ae} = fpext {vll} {a} to {fll}");
                    let _ = writeln!(out, "  {be} = fpext {vll} {b} to {fll}");
                    let _ = writeln!(out, "  {ce} = fpext {vll} {c} to {fll}");
                    let sym = format!("llvm.fma.{fsuf}");
                    self.need(&sym, &format!("{fll} @{sym}({fll}, {fll}, {fll})"));
                    let r0 = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r0} = call{fm} {fll} @{sym}({fll} {ae}, {fll} {be}, {fll} {ce})");
                    let _ = writeln!(out, "  {r} = fptrunc {fll} {r0} to {vll}");
                    return Ok((r, vty));
                }
                let sym = format!("llvm.fma.{ll_suf}");
                self.need(&sym, &format!("{vll} @{sym}({vll}, {vll}, {vll})"));
                let r = self.vreg();
                let _ = writeln!(
                    out,
                    "  {r} = call{fm} {vll} @{sym}({vll} {a}, {vll} {b}, {vll} {c})"
                );
                return Ok((r, vty));
            }
        }
        if let Some(suffix) = name.strip_prefix("hsum_") {
            if let Some((el, lanes, ll_suf, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 1 {
                    return Err(format!("@nogc: simd.{name} expects 1 vector arg"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (vv, vt) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                if vt != vty {
                    return Err(format!("@nogc: simd.{name} requires {suffix} vector"));
                }
                let r = self.vreg();
                let ell = el.llty();
                let fm = if ctx.fastmath { " fast" } else { "" };
                if matches!(el, NativeTy::Bf16) {
                    let fll = format!("<{lanes} x float>");
                    let fsuf = format!("v{lanes}f32");
                    let ve = self.vreg();
                    let _ = writeln!(out, "  {ve} = fpext {vll} {vv} to {fll}");
                    let sym = format!("llvm.vector.reduce.fadd.{fsuf}");
                    self.need(&sym, &format!("float @{sym}(float, {fll})"));
                    let rf = self.vreg();
                    let _ = writeln!(out, "  {rf} = call{fm} float @{sym}(float -0.0, {fll} {ve})");
                    let _ = writeln!(out, "  {r} = fptrunc float {rf} to bfloat");
                } else if el.is_float() {
                    let sym = format!("llvm.vector.reduce.fadd.{ll_suf}");
                    self.need(&sym, &format!("{ell} @{sym}({ell}, {vll})"));
                    let _ = writeln!(
                        out,
                        "  {r} = call{fm} {ell} @{sym}({ell} -0.0, {vll} {vv})"
                    );
                } else {
                    let sym = format!("llvm.vector.reduce.add.{ll_suf}");
                    self.need(&sym, &format!("{ell} @{sym}({vll})"));
                    let _ = writeln!(out, "  {r} = call {ell} @{sym}({vll} {vv})");
                }
                return Ok((r, el));
            }
        }
        if let Some((op_kind, suffix)) = name
            .strip_prefix("min_")
            .map(|s| ("min", s))
            .or_else(|| name.strip_prefix("max_").map(|s| ("max", s)))
        {
            if let Some((el, lanes, ll_suf, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 2 {
                    return Err(format!("@nogc: simd.{name} expects 2 vector args"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (a, at) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                let (b, bt) = self.ng_expr(&args[1], Some(&vty), ctx, out)?;
                if at != vty || bt != vty {
                    return Err(format!("@nogc: simd.{name} requires two {suffix} vectors"));
                }
                let fm = if ctx.fastmath { " fast" } else { "" };
                if matches!(el, NativeTy::Bf16) {
                    let fll = format!("<{lanes} x float>");
                    let fsuf = format!("v{lanes}f32");
                    let ae = self.vreg();
                    let be = self.vreg();
                    let _ = writeln!(out, "  {ae} = fpext {vll} {a} to {fll}");
                    let _ = writeln!(out, "  {be} = fpext {vll} {b} to {fll}");
                    let sym = format!("llvm.{op_kind}num.{fsuf}");
                    self.need(&sym, &format!("{fll} @{sym}({fll}, {fll})"));
                    let r0 = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r0} = call{fm} {fll} @{sym}({fll} {ae}, {fll} {be})");
                    let _ = writeln!(out, "  {r} = fptrunc {fll} {r0} to {vll}");
                    return Ok((r, vty));
                }
                let intr = if el.is_float() {
                    format!("llvm.{op_kind}num.{ll_suf}")
                } else if el.is_unsigned() {
                    format!("llvm.u{op_kind}.{ll_suf}")
                } else {
                    format!("llvm.s{op_kind}.{ll_suf}")
                };
                self.need(&intr, &format!("{vll} @{intr}({vll}, {vll})"));
                let r = self.vreg();
                let _ = writeln!(
                    out,
                    "  {r} = call{} {vll} @{intr}({vll} {a}, {vll} {b})",
                    if el.is_float() { fm } else { "" }
                );
                return Ok((r, vty));
            }
        }
        if let Some(suffix) = name.strip_prefix("abs_") {
            if let Some((el, lanes, ll_suf, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 1 {
                    return Err(format!("@nogc: simd.{name} expects 1 vector arg"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (v, vt) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                if vt != vty {
                    return Err(format!("@nogc: simd.{name} requires {suffix} vector"));
                }
                if el.is_unsigned() {
                    return Ok((v, vty));
                }
                if matches!(el, NativeTy::Bf16) {
                    let fll = format!("<{lanes} x float>");
                    let fsuf = format!("v{lanes}f32");
                    let ve = self.vreg();
                    let _ = writeln!(out, "  {ve} = fpext {vll} {v} to {fll}");
                    let sym = format!("llvm.fabs.{fsuf}");
                    self.need(&sym, &format!("{fll} @{sym}({fll})"));
                    let r0 = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r0} = call {fll} @{sym}({fll} {ve})");
                    let _ = writeln!(out, "  {r} = fptrunc {fll} {r0} to {vll}");
                    return Ok((r, vty));
                }
                let r = self.vreg();
                if el.is_float() {
                    let sym = format!("llvm.fabs.{ll_suf}");
                    self.need(&sym, &format!("{vll} @{sym}({vll})"));
                    let _ = writeln!(out, "  {r} = call {vll} @{sym}({vll} {v})");
                } else {
                    let sym = format!("llvm.abs.{ll_suf}");
                    self.need(&sym, &format!("{vll} @{sym}({vll}, i1)"));
                    let _ = writeln!(out, "  {r} = call {vll} @{sym}({vll} {v}, i1 false)");
                }
                return Ok((r, vty));
            }
        }
        if let Some(suffix) = name.strip_prefix("sqrt_") {
            if let Some((el, lanes, ll_suf, vll)) = Self::ng_vec_desc(suffix) {
                if !el.is_float() {
                    return Err(format!("@nogc: simd.{name} requires float vector"));
                }
                if args.len() != 1 {
                    return Err(format!("@nogc: simd.{name} expects 1 vector arg"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (v, vt) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                if vt != vty {
                    return Err(format!("@nogc: simd.{name} requires {suffix} vector"));
                }
                let fm = if ctx.fastmath { " fast" } else { "" };
                if matches!(el, NativeTy::Bf16) {
                    let fll = format!("<{lanes} x float>");
                    let fsuf = format!("v{lanes}f32");
                    let ve = self.vreg();
                    let _ = writeln!(out, "  {ve} = fpext {vll} {v} to {fll}");
                    let sym = format!("llvm.sqrt.{fsuf}");
                    self.need(&sym, &format!("{fll} @{sym}({fll})"));
                    let r0 = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r0} = call{fm} {fll} @{sym}({fll} {ve})");
                    let _ = writeln!(out, "  {r} = fptrunc {fll} {r0} to {vll}");
                    return Ok((r, vty));
                }
                let sym = format!("llvm.sqrt.{ll_suf}");
                self.need(&sym, &format!("{vll} @{sym}({vll})"));
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call{fm} {vll} @{sym}({vll} {v})");
                return Ok((r, vty));
            }
        }
        if let Some((cc_key, suffix)) = [
            ("cmp_eq_", "eq"),
            ("cmp_ne_", "ne"),
            ("cmp_lt_", "lt"),
            ("cmp_le_", "le"),
            ("cmp_gt_", "gt"),
            ("cmp_ge_", "ge"),
        ]
        .iter()
        .find_map(|(pfx, k)| name.strip_prefix(pfx).map(|s| (*k, s)))
        {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 2 {
                    return Err(format!("@nogc: simd.{name} expects 2 vector args"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (a, at) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                let (b, bt) = self.ng_expr(&args[1], Some(&vty), ctx, out)?;
                if at != vty || bt != vty {
                    return Err(format!("@nogc: simd.{name} requires two {suffix} vectors"));
                }
                let cmp1 = self.vreg();
                if matches!(el, NativeTy::Bf16) {
                    let fll = format!("<{lanes} x float>");
                    let ae = self.vreg();
                    let be = self.vreg();
                    let _ = writeln!(out, "  {ae} = fpext {vll} {a} to {fll}");
                    let _ = writeln!(out, "  {be} = fpext {vll} {b} to {fll}");
                    let fcc = match cc_key {
                        "eq" => "oeq",
                        "ne" => "une",
                        "lt" => "olt",
                        "le" => "ole",
                        "gt" => "ogt",
                        _ => "oge",
                    };
                    let _ = writeln!(out, "  {cmp1} = fcmp {fcc} {fll} {ae}, {be}");
                } else if el.is_float() {
                    let fcc = match cc_key {
                        "eq" => "oeq",
                        "ne" => "une",
                        "lt" => "olt",
                        "le" => "ole",
                        "gt" => "ogt",
                        _ => "oge",
                    };
                    let _ = writeln!(out, "  {cmp1} = fcmp {fcc} {vll} {a}, {b}");
                } else {
                    let uns = el.is_unsigned();
                    let icc = match cc_key {
                        "eq" => "eq",
                        "ne" => "ne",
                        "lt" if uns => "ult",
                        "lt" => "slt",
                        "le" if uns => "ule",
                        "le" => "sle",
                        "gt" if uns => "ugt",
                        "gt" => "sgt",
                        _ if uns => "uge",
                        _ => "sge",
                    };
                    let _ = writeln!(out, "  {cmp1} = icmp {icc} {vll} {a}, {b}");
                }
                let mask_el = Self::ng_vec_mask_el(&el);
                let mask_vty = NativeTy::Vec(Box::new(mask_el), lanes);
                let res = self.vreg();
                let _ = writeln!(
                    out,
                    "  {res} = sext <{lanes} x i1> {cmp1} to {}",
                    mask_vty.llty()
                );
                return Ok((res, mask_vty));
            }
        }
        if let Some(suffix) = name.strip_prefix("select_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 3 {
                    return Err(format!("@nogc: simd.{name} expects 3 args (mask, a, b)"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (mv, mt) = self.ng_expr(&args[0], None, ctx, out)?;
                let (a, at) = self.ng_expr(&args[1], Some(&vty), ctx, out)?;
                let (b, bt) = self.ng_expr(&args[2], Some(&vty), ctx, out)?;
                if at != vty || bt != vty {
                    return Err(format!("@nogc: simd.{name} expects two {suffix} vectors"));
                }
                let m1 = self.vreg();
                let _ = writeln!(out, "  {m1} = icmp ne {} {mv}, zeroinitializer", mt.llty());
                let res = self.vreg();
                let _ = writeln!(
                    out,
                    "  {res} = select <{lanes} x i1> {m1}, {vll} {a}, {vll} {b}"
                );
                return Ok((res, vty));
            }
        }
        if let Some(suffix) = name.strip_prefix("extract_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 2 {
                    return Err(format!("@nogc: simd.{name} expects 2 args (vec, idx)"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (v, vt) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                if vt != vty {
                    return Err(format!("@nogc: simd.{name} requires {suffix} vector"));
                }
                let (iv, it) = self.ng_expr(&args[1], Some(&NativeTy::I32), ctx, out)?;
                let i32v = self.ng_coerce(&iv, &it, &NativeTy::I32, out)?;
                let res = self.vreg();
                let _ = writeln!(out, "  {res} = extractelement {vll} {v}, i32 {i32v}");
                return Ok((res, el));
            }
        }
        if let Some(suffix) = name.strip_prefix("insert_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 3 {
                    return Err(format!("@nogc: simd.{name} expects 3 args (vec, idx, val)"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (v, vt) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                if vt != vty {
                    return Err(format!("@nogc: simd.{name} requires {suffix} vector"));
                }
                let (iv, it) = self.ng_expr(&args[1], Some(&NativeTy::I32), ctx, out)?;
                let i32v = self.ng_coerce(&iv, &it, &NativeTy::I32, out)?;
                let (sv, st) = self.ng_expr(&args[2], Some(&el), ctx, out)?;
                let cv = self.ng_coerce(&sv, &st, &el, out)?;
                let res = self.vreg();
                let _ = writeln!(
                    out,
                    "  {res} = insertelement {vll} {v}, {} {cv}, i32 {i32v}",
                    el.llty()
                );
                return Ok((res, vty));
            }
        }
        if let Some(suffix) = name.strip_prefix("shuffle_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 2 + lanes {
                    return Err(format!(
                        "@nogc: simd.{name} expects (a, b, {lanes} constant lane indices)"
                    ));
                }
                let vty = NativeTy::Vec(Box::new(el), lanes);
                let (a, at) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                let (b, bt) = self.ng_expr(&args[1], Some(&vty), ctx, out)?;
                if at != vty || bt != vty {
                    return Err(format!("@nogc: simd.{name} requires two {suffix} vectors"));
                }
                let mut idx_elems = Vec::with_capacity(lanes);
                for arg in &args[2..] {
                    match arg {
                        Expr::Int(k) => idx_elems.push(format!("i32 {k}")),
                        Expr::Unary {
                            op: UnOp::Neg,
                            expr,
                        } if matches!(&**expr, Expr::Int(1)) => idx_elems.push("i32 poison".into()),
                        _ => {
                            return Err(format!(
                                "@nogc: simd.{name} lane indices must be integer constants"
                            ))
                        }
                    }
                }
                let res = self.vreg();
                let _ = writeln!(
                    out,
                    "  {res} = shufflevector {vll} {a}, {vll} {b}, <{lanes} x i32> <{}>",
                    idx_elems.join(", ")
                );
                return Ok((res, vty));
            }
        }
        if let Some(suffix) = name.strip_prefix("gather_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 2 {
                    return Err(format!("@nogc: simd.{name} expects 2 args (base_ptr, idx_vec)"));
                }
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (iv, it) = self.ng_expr(&args[1], None, ctx, out)?;
                let (i_ell, i_vll) = match &it {
                    NativeTy::Vec(iel, n) if *n == lanes && iel.is_int() => (iel.llty(), it.llty()),
                    _ => {
                        return Err(format!(
                            "@nogc: simd.{name} expects {lanes}-lane integer index vector"
                        ))
                    }
                };
                let mut acc = "poison".to_string();
                let eal = el.align(&self.cabi);
                for lane in 0..lanes {
                    let idx_s = self.vreg();
                    let gp = self.vreg();
                    let lv = self.vreg();
                    let nxt = self.vreg();
                    let _ = writeln!(out, "  {idx_s} = extractelement {i_vll} {iv}, i32 {lane}");
                    let _ = writeln!(out, "  {gp} = getelementptr {}, ptr {p}, {i_ell} {idx_s}", el.llty());
                    let _ = writeln!(out, "  {lv} = load {}, ptr {gp}, align {eal}", el.llty());
                    let _ = writeln!(
                        out,
                        "  {nxt} = insertelement {vll} {acc}, {} {lv}, i32 {lane}",
                        el.llty()
                    );
                    acc = nxt;
                }
                return Ok((acc, NativeTy::Vec(Box::new(el), lanes)));
            }
        }
        if let Some(suffix) = name.strip_prefix("scatter_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 3 {
                    return Err(format!(
                        "@nogc: simd.{name} expects 3 args (base_ptr, idx_vec, val_vec)"
                    ));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (iv, it) = self.ng_expr(&args[1], None, ctx, out)?;
                let (i_ell, i_vll) = match &it {
                    NativeTy::Vec(iel, n) if *n == lanes && iel.is_int() => (iel.llty(), it.llty()),
                    _ => {
                        return Err(format!(
                            "@nogc: simd.{name} expects {lanes}-lane integer index vector"
                        ))
                    }
                };
                let (vv, vt) = self.ng_expr(&args[2], Some(&vty), ctx, out)?;
                if vt != vty {
                    return Err(format!("@nogc: simd.{name} requires {suffix} value vector"));
                }
                let eal = el.align(&self.cabi);
                for lane in 0..lanes {
                    let idx_s = self.vreg();
                    let val_s = self.vreg();
                    let gp = self.vreg();
                    let _ = writeln!(out, "  {idx_s} = extractelement {i_vll} {iv}, i32 {lane}");
                    let _ = writeln!(out, "  {val_s} = extractelement {vll} {vv}, i32 {lane}");
                    let _ = writeln!(out, "  {gp} = getelementptr {}, ptr {p}, {i_ell} {idx_s}", el.llty());
                    let _ = writeln!(out, "  store {} {val_s}, ptr {gp}, align {eal}", el.llty());
                }
                return Ok(("0".into(), NativeTy::Void));
            }
        }
        let sig: Option<(&str, &[NativeTy], NativeTy)> = match name {
            "dot_f32" => Some((
                "lumen_raw_simd_dot_f32",
                &[NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::I64],
                NativeTy::F64,
            )),
            "dot_f64" => Some((
                "lumen_raw_simd_dot_f64",
                &[NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::I64],
                NativeTy::F64,
            )),
            "sum_f32" => Some((
                "lumen_raw_simd_sum_f32",
                &[NativeTy::Ptr(None), NativeTy::I64],
                NativeTy::F64,
            )),
            "axpy_f32" => Some((
                "lumen_raw_simd_axpy_f32",
                &[NativeTy::F64, NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::I64],
                NativeTy::Void,
            )),
            "add_f32" => Some((
                "lumen_raw_simd_add_f32",
                &[NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::I64],
                NativeTy::Void,
            )),
            "mul_f32" => Some((
                "lumen_raw_simd_mul_f32",
                &[NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::I64],
                NativeTy::Void,
            )),
            "relu_f32" => Some((
                "lumen_raw_simd_relu_f32",
                &[NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::I64],
                NativeTy::Void,
            )),
            "gemm_f32" => Some((
                "lumen_raw_simd_gemm_f32",
                &[
                    NativeTy::I64,
                    NativeTy::I64,
                    NativeTy::I64,
                    NativeTy::Ptr(None),
                    NativeTy::Ptr(None),
                    NativeTy::Ptr(None),
                ],
                NativeTy::Void,
            )),
            _ => None,
        };
        if let Some((sym, param_tys, ret_ty)) = sig {
            if args.len() != param_tys.len() {
                return Err(format!(
                    "@nogc: simd.{name} expects {} arg(s), got {}",
                    param_tys.len(),
                    args.len()
                ));
            }
            let ll_params: Vec<&'static str> = param_tys.iter().map(|t| t.llty()).collect();
            self.need(
                sym,
                &format!("{} @{sym}({})", ret_ty.llty(), ll_params.join(", ")),
            );
            let mut call_args = Vec::with_capacity(args.len());
            for (expr, pty) in args.iter().zip(param_tys.iter()) {
                let (v, ty) = self.ng_expr(expr, Some(pty), ctx, out)?;
                let cv = self.ng_coerce(&v, &ty, pty, out)?;
                call_args.push(format!("{} {cv}", pty.llty()));
            }
            if matches!(ret_ty, NativeTy::Void) {
                let _ = writeln!(out, "  call void @{sym}({})", call_args.join(", "));
                return Ok(("0".into(), NativeTy::Void));
            }
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = call {} @{sym}({})",
                ret_ty.llty(),
                call_args.join(", ")
            );
            return Ok((r, ret_ty));
        }
        Err(format!("@nogc: unknown or arity-mismatched simd.{name}"))
    }

    /// `a / b` or `a % b`. LLVM leaves a zero divisor, and the smallest number
    /// divided by -1, undefined. Here the first is an error, as in hosted code,
    /// and the second wraps.
    pub(super) fn ng_divide(
        &mut self,
        quotient: bool,
        ty: &NativeTy,
        a: &str,
        b: &str,
        ctx: &NogcCtx,
        out: &mut String,
    ) -> String {
        let name = match (quotient, ty.is_unsigned()) {
            (true, true) => "udiv",
            (true, false) => "sdiv",
            (false, true) => "urem",
            (false, false) => "srem",
        };
        let lt = ty.llty();
        let known = b.parse::<i128>().ok();
        if !known.is_some_and(|n| n != 0) {
            let zero = self.vreg();
            let (stop, go) = (self.label("ng.div.zero"), self.label("ng.div"));
            self.need("lumen_divided_by_zero", "void @lumen_divided_by_zero(i32)");
            let _ = writeln!(out, "  {zero} = icmp eq {lt} {b}, 0");
            let _ = writeln!(out, "  br i1 {zero}, label %{stop}, label %{go}");
            let _ = writeln!(out, "{stop}:\n  call void @lumen_divided_by_zero(i32 {})\n  unreachable\n{go}:", ctx.dbg_line);
        }
        let r = self.vreg();
        if ty.is_unsigned() || known.is_some_and(|n| n != -1) {
            let _ = writeln!(out, "  {r} = {name} {lt} {a}, {b}");
            return r;
        }
        let (minus, by, q) = (self.vreg(), self.vreg(), self.vreg());
        let _ = writeln!(out, "  {minus} = icmp eq {lt} {b}, -1");
        let _ = writeln!(out, "  {by} = select i1 {minus}, {lt} 1, {lt} {b}");
        let _ = writeln!(out, "  {q} = {name} {lt} {a}, {by}");
        if !quotient {
            return q; // `a % 1` is 0, and so is `a % -1`
        }
        let negated = self.vreg();
        let _ = writeln!(out, "  {negated} = sub {lt} 0, {q}");
        let _ = writeln!(out, "  {r} = select i1 {minus}, {lt} {negated}, {lt} {q}");
        r
    }

    /// `a // b`, which rounds down where `a / b` cuts.
    pub(super) fn ng_floor_divide(&mut self, ty: &NativeTy, a: &str, b: &str, ctx: &NogcCtx, out: &mut String) -> String {
        let q = self.ng_divide(true, ty, a, b, ctx, out);
        if ty.is_unsigned() {
            return q;
        }
        let lt = ty.llty();
        let [back, rest, uneven, signs, apart, down, less, r] = std::array::from_fn(|_| self.vreg());
        let _ = writeln!(out, "  {back} = mul {lt} {q}, {b}");
        let _ = writeln!(out, "  {rest} = sub {lt} {a}, {back}");
        let _ = writeln!(out, "  {uneven} = icmp ne {lt} {rest}, 0");
        let _ = writeln!(out, "  {signs} = xor {lt} {a}, {b}");
        let _ = writeln!(out, "  {apart} = icmp slt {lt} {signs}, 0");
        let _ = writeln!(out, "  {down} = and i1 {uneven}, {apart}");
        let _ = writeln!(out, "  {less} = sub {lt} {q}, 1");
        let _ = writeln!(out, "  {r} = select i1 {down}, {lt} {less}, {lt} {q}");
        r
    }

    /// `a << b` or `a >> b`. A count that is not in the width moves every bit
    /// out; LLVM leaves it undefined.
    pub(super) fn ng_shift(&mut self, left: bool, ty: &NativeTy, a: &str, b: &str, out: &mut String) -> String {
        let (lt, width) = (ty.llty(), ty.bit_width());
        let name = match (left, ty.is_unsigned()) {
            (true, _) => "shl",
            (false, true) => "lshr",
            (false, false) => "ashr",
        };
        let r = self.vreg();
        if b.parse::<u32>().is_ok_and(|n| n < width) {
            let _ = writeln!(out, "  {r} = {name} {lt} {a}, {b}");
            return r;
        }
        let (fits, moved) = (self.vreg(), self.vreg());
        let _ = writeln!(out, "  {fits} = icmp ult {lt} {b}, {width}");
        if name == "ashr" {
            let _ = writeln!(out, "  {moved} = select i1 {fits}, {lt} {b}, {lt} {}", width - 1);
            let _ = writeln!(out, "  {r} = ashr {lt} {a}, {moved}");
        } else {
            let _ = writeln!(out, "  {moved} = {name} {lt} {a}, {b}");
            let _ = writeln!(out, "  {r} = select i1 {fits}, {lt} {moved}, {lt} 0");
        }
        r
    }

    pub(super) fn ng_math_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        let fm = if ctx.fastmath { " fast" } else { "" };
        if args.is_empty() {
            let bits = match name {
                "pi" => std::f64::consts::PI.to_bits(),
                "e" => std::f64::consts::E.to_bits(),
                "tau" => std::f64::consts::TAU.to_bits(),
                "inf" => f64::INFINITY.to_bits(),
                "nan" => f64::NAN.to_bits(),
                _ => return Err(format!("`{name}` of `math` is not possible in a `@nogc` function; call it in ordinary code")),
            };
            return Ok((format!("0x{bits:016X}"), NativeTy::F64));
        }
        if args.len() == 1 {
            if matches!(name, "isfinite" | "isnan" | "isinf") {
                let (v, ty) = self.ng_expr(&args[0], Some(&NativeTy::F64), ctx, out)?;
                let fty = if matches!(ty, NativeTy::F32) {
                    NativeTy::F32
                } else {
                    NativeTy::F64
                };
                let fv = self.ng_coerce(&v, &ty, &fty, out)?;
                let lt = fty.llty();
                let r = self.vreg();
                if name == "isnan" {
                    let _ = writeln!(out, "  {r} = fcmp uno {lt} {fv}, 0.0");
                } else {
                    let fabs_sym = if matches!(fty, NativeTy::F32) {
                        "llvm.fabs.f32"
                    } else {
                        "llvm.fabs.f64"
                    };
                    self.need(fabs_sym, &format!("{lt} @{fabs_sym}({lt})"));
                    let av = self.vreg();
                    let _ = writeln!(out, "  {av} = call {lt} @{fabs_sym}({lt} {fv})");
                    let inf_lit = format!("0x{:016X}", f64::INFINITY.to_bits());
                    if name == "isinf" {
                        let _ = writeln!(out, "  {r} = fcmp oeq {lt} {av}, {inf_lit}");
                    } else {
                        let _ = writeln!(out, "  {r} = fcmp olt {lt} {av}, {inf_lit}");
                    }
                }
                return Ok((r, NativeTy::Bool));
            }
            if name == "abs" {
                let (v, ty) = self.ng_expr(&args[0], None, ctx, out)?;
                if ty.is_int() && !ty.is_unsigned() {
                    let lt = ty.llty();
                    let sym = format!("llvm.abs.i{}", ty.bit_width());
                    self.need(&sym, &format!("{lt} @{sym}({lt}, i1)"));
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = call {lt} @{sym}({lt} {v}, i1 false)");
                    return Ok((r, ty));
                }
            }
            let llvm_unary = match name {
                "sqrt" => Some("sqrt"),
                "floor" => Some("floor"),
                "ceil" => Some("ceil"),
                "round" => Some("round"),
                "trunc" => Some("trunc"),
                "abs" => Some("fabs"),
                _ => None,
            };
            if let Some(base) = llvm_unary {
                let (v, ty) = self.ng_expr(&args[0], None, ctx, out)?;
                let fty = if matches!(ty, NativeTy::F32) {
                    NativeTy::F32
                } else {
                    NativeTy::F64
                };
                let fv = self.ng_coerce(&v, &ty, &fty, out)?;
                let lt = fty.llty();
                let sym = if matches!(fty, NativeTy::F32) {
                    format!("llvm.{base}.f32")
                } else {
                    format!("llvm.{base}.f64")
                };
                self.need(&sym, &format!("{lt} @{sym}({lt})"));
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call{fm} {lt} @{sym}({lt} {fv})");
                return Ok((r, fty));
            }
            if name == "cbrt" {
                // The runtime's own, which is exact to the last digit.
                let (v, ty) = self.ng_expr(&args[0], None, ctx, out)?;
                let x = self.ng_coerce(&v, &ty, &NativeTy::F64, out)?;
                self.need("lumen_cbrt", "double @lumen_cbrt(double)");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call double @lumen_cbrt(double {x})");
                if !matches!(ty, NativeTy::F32) {
                    return Ok((r, NativeTy::F64));
                }
                let narrow = self.ng_coerce(&r, &NativeTy::F64, &NativeTy::F32, out)?;
                return Ok((narrow, NativeTy::F32));
            }
            let libm_unary = match name {
                "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "sinh" | "cosh" | "tanh"
                | "exp" | "exp2" | "expm1" | "log" | "log2" | "log10" | "log1p" => Some(name),
                _ => None,
            };
            if let Some(cname) = libm_unary {
                let (v, ty) = self.ng_expr(&args[0], None, ctx, out)?;
                let fty = if matches!(ty, NativeTy::F32) {
                    NativeTy::F32
                } else {
                    NativeTy::F64
                };
                let fv = self.ng_coerce(&v, &ty, &fty, out)?;
                let lt = fty.llty();
                let sym = if matches!(fty, NativeTy::F32) {
                    format!("{cname}f")
                } else {
                    cname.to_string()
                };
                self.need(&sym, &format!("{lt} @{sym}({lt})"));
                let r = self.vreg();
                // LLVM would work out `sin(1e22)` itself, with the C library it
                // was built with. The program has to call its own.
                let _ = writeln!(out, "  {r} = call{fm} {lt} @{sym}({lt} {fv}) nobuiltin");
                return Ok((r, fty));
            }
        }
        if args.len() == 2 {
            let least_or_most = if matches!(name, "min" | "max") {
                math_result(name, args, |a| self.ng_infer_ty(a, ctx).ok())
            } else {
                None
            };
            let (a, at) = self.ng_expr(&args[0], least_or_most.as_ref(), ctx, out)?;
            let wanted = match &least_or_most {
                Some(ty) => ty.clone(),
                None if at == NativeTy::F32 => NativeTy::F32,
                None => NativeTy::F64,
            };
            let (b, bt) = self.ng_expr(&args[1], Some(&wanted), ctx, out)?;
            if let Some(wty) = least_or_most.clone().filter(|t| t.is_int()) {
                let ac = self.ng_coerce(&a, &at, &wty, out)?;
                let bc = self.ng_coerce(&b, &bt, &wty, out)?;
                let lt = wty.llty();
                let op = match (name, wty.is_unsigned()) {
                    ("min", true) => "umin",
                    ("min", false) => "smin",
                    (_, true) => "umax",
                    (_, false) => "smax",
                };
                let sym = format!("llvm.{op}.i{}", wty.bit_width());
                self.need(&sym, &format!("{lt} @{sym}({lt}, {lt})"));
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call {lt} @{sym}({lt} {ac}, {lt} {bc})");
                return Ok((r, wty));
            }
            let fty = match least_or_most {
                Some(ty) => ty,
                None if at == NativeTy::F32 && bt == NativeTy::F32 => NativeTy::F32,
                None => NativeTy::F64,
            };
            let ac = self.ng_coerce(&a, &at, &fty, out)?;
            let bc = self.ng_coerce(&b, &bt, &fty, out)?;
            let lt = fty.llty();
            let square = matches!(args[1], Expr::Int(2)) || matches!(args[1], Expr::Float(x) if x == 2.0);
            let sym = match (name, &fty) {
                // `x * x` for the exponent 2.
                ("pow", NativeTy::F32) if square => "llvm.pow.f32",
                ("pow", _) if square => "llvm.pow.f64",
                ("pow", NativeTy::F32) => "powf",
                ("pow", _) => "pow",
                ("min", NativeTy::F32) => "llvm.minnum.f32",
                ("min", _) => "llvm.minnum.f64",
                ("max", NativeTy::F32) => "llvm.maxnum.f32",
                ("max", _) => "llvm.maxnum.f64",
                ("copysign", NativeTy::F32) => "llvm.copysign.f32",
                ("copysign", _) => "llvm.copysign.f64",
                ("atan2", NativeTy::F32) => "atan2f",
                ("atan2", _) => "atan2",
                ("hypot", NativeTy::F32) => "hypotf",
                ("hypot", _) => "hypot",
                _ => return Err(format!("`{name}` of `math` is not possible in a `@nogc` function; call it in ordinary code")),
            };
            self.need(sym, &format!("{lt} @{sym}({lt}, {lt})"));
            let r = self.vreg();
            let own = if sym.starts_with("llvm.") { "" } else { " nobuiltin" };
            let _ = writeln!(out, "  {r} = call{fm} {lt} @{sym}({lt} {ac}, {lt} {bc}){own}");
            if matches!(name, "min" | "max") {
                // The first of two that are equal, as 0.0 and -0.0 are.
                let (same, first) = (self.vreg(), self.vreg());
                let _ = writeln!(out, "  {same} = fcmp oeq {lt} {ac}, {bc}");
                let _ = writeln!(out, "  {first} = select i1 {same}, {lt} {ac}, {lt} {r}");
                return Ok((first, fty));
            }
            return Ok((r, fty));
        }
        if name == "fma" && args.len() == 3 {
            let (a, at) = self.ng_expr(&args[0], None, ctx, out)?;
            let wanted = if at == NativeTy::F32 { NativeTy::F32 } else { NativeTy::F64 };
            let (b, bt) = self.ng_expr(&args[1], Some(&wanted), ctx, out)?;
            let (c, ct) = self.ng_expr(&args[2], Some(&wanted), ctx, out)?;
            let fty = if matches!(at, NativeTy::F32)
                && matches!(bt, NativeTy::F32)
                && matches!(ct, NativeTy::F32)
            {
                NativeTy::F32
            } else {
                NativeTy::F64
            };
            let ac = self.ng_coerce(&a, &at, &fty, out)?;
            let bc = self.ng_coerce(&b, &bt, &fty, out)?;
            let cc = self.ng_coerce(&c, &ct, &fty, out)?;
            let sym = if matches!(fty, NativeTy::F32) {
                "llvm.fma.f32"
            } else {
                "llvm.fma.f64"
            };
            let lt = fty.llty();
            self.need(sym, &format!("{lt} @{sym}({lt}, {lt}, {lt})"));
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = call{fm} {lt} @{sym}({lt} {ac}, {lt} {bc}, {lt} {cc})"
            );
            return Ok((r, fty));
        }
        Err(format!("`{name}` of `math` with this many arguments is not possible in a `@nogc` function; call it in ordinary code"))
    }

    pub(super) fn ng_bits_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match name {
            "f64_to_u64" if args.len() == 1 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::F64), ctx, out)?;
                let dv = self.ng_coerce(&v, &t, &NativeTy::F64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = bitcast double {dv} to i64");
                Ok((r, NativeTy::U64))
            }
            "u64_to_f64" if args.len() == 1 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U64), ctx, out)?;
                let uv = self.ng_coerce(&v, &t, &NativeTy::U64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = bitcast i64 {uv} to double");
                Ok((r, NativeTy::F64))
            }
            "f32_to_u32" if args.len() == 1 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::F32), ctx, out)?;
                let fv = self.ng_coerce(&v, &t, &NativeTy::F32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = bitcast float {fv} to i32");
                Ok((r, NativeTy::U32))
            }
            "u32_to_f32" if args.len() == 1 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U32), ctx, out)?;
                let uv = self.ng_coerce(&v, &t, &NativeTy::U32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = bitcast i32 {uv} to float");
                Ok((r, NativeTy::F32))
            }
            "f64_hi32" if args.len() == 1 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::F64), ctx, out)?;
                let dv = self.ng_coerce(&v, &t, &NativeTy::F64, out)?;
                let b = self.vreg();
                let s = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {b} = bitcast double {dv} to i64");
                let _ = writeln!(out, "  {s} = lshr i64 {b}, 32");
                let _ = writeln!(out, "  {r} = trunc i64 {s} to i32");
                Ok((r, NativeTy::U32))
            }
            "f64_lo32" if args.len() == 1 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::F64), ctx, out)?;
                let dv = self.ng_coerce(&v, &t, &NativeTy::F64, out)?;
                let b = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {b} = bitcast double {dv} to i64");
                let _ = writeln!(out, "  {r} = trunc i64 {b} to i32");
                Ok((r, NativeTy::U32))
            }
            "f64_from_parts" if args.len() == 2 => {
                let (hv, ht) = self.ng_expr(&args[0], Some(&NativeTy::U32), ctx, out)?;
                let hi32 = self.ng_coerce(&hv, &ht, &NativeTy::U32, out)?;
                let (lv, lt) = self.ng_expr(&args[1], Some(&NativeTy::U32), ctx, out)?;
                let lo32 = self.ng_coerce(&lv, &lt, &NativeTy::U32, out)?;
                let hi64 = self.vreg();
                let lo64 = self.vreg();
                let sh = self.vreg();
                let bits = self.vreg();
                let d = self.vreg();
                let _ = writeln!(out, "  {hi64} = zext i32 {hi32} to i64");
                let _ = writeln!(out, "  {lo64} = zext i32 {lo32} to i64");
                let _ = writeln!(out, "  {sh} = shl i64 {hi64}, 32");
                let _ = writeln!(out, "  {bits} = or i64 {sh}, {lo64}");
                let _ = writeln!(out, "  {d} = bitcast i64 {bits} to double");
                Ok((d, NativeTy::F64))
            }
            "bf16_to_f32" if args.len() == 1 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U16), ctx, out)?;
                let hv = self.ng_coerce(&v, &t, &NativeTy::U16, out)?;
                let z = self.vreg();
                let sh = self.vreg();
                let f = self.vreg();
                let _ = writeln!(out, "  {z} = zext i16 {hv} to i32");
                let _ = writeln!(out, "  {sh} = shl i32 {z}, 16");
                let _ = writeln!(out, "  {f} = bitcast i32 {sh} to float");
                Ok((f, NativeTy::F32))
            }
            "f32_to_f16" if args.len() == 1 => {
                self.need("lumen_raw_f32_to_f16", "i16 @lumen_raw_f32_to_f16(float)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::F32), ctx, out)?;
                let fv = self.ng_coerce(&v, &t, &NativeTy::F32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i16 @lumen_raw_f32_to_f16(float {fv})");
                Ok((r, NativeTy::U16))
            }
            "f16_to_f32" if args.len() == 1 => {
                self.need("lumen_raw_f16_to_f32", "float @lumen_raw_f16_to_f32(i16)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U16), ctx, out)?;
                let hv = self.ng_coerce(&v, &t, &NativeTy::U16, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call float @lumen_raw_f16_to_f32(i16 {hv})");
                Ok((r, NativeTy::F32))
            }
            "f32_to_bf16" if args.len() == 1 => {
                self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::F32), ctx, out)?;
                let fv = self.ng_coerce(&v, &t, &NativeTy::F32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i16 @lumen_raw_f32_to_bf16(float {fv})");
                Ok((r, NativeTy::U16))
            }
            "popcount" if args.len() == 1 => {
                self.need("llvm.ctpop.i64", "i64 @llvm.ctpop.i64(i64)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let v64 = self.ng_coerce(&v, &t, &NativeTy::I64, out)?;
                let r = self.vreg();
                let r32 = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @llvm.ctpop.i64(i64 {v64})");
                let _ = writeln!(out, "  {r32} = trunc i64 {r} to i32");
                Ok((r32, NativeTy::U32))
            }
            "clz32" if args.len() == 1 => {
                self.need("llvm.ctlz.i32", "i32 @llvm.ctlz.i32(i32, i1)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U32), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::U32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i32 @llvm.ctlz.i32(i32 {u}, i1 false)");
                Ok((r, NativeTy::U32))
            }
            "ctz32" if args.len() == 1 => {
                self.need("llvm.cttz.i32", "i32 @llvm.cttz.i32(i32, i1)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U32), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::U32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i32 @llvm.cttz.i32(i32 {u}, i1 false)");
                Ok((r, NativeTy::U32))
            }
            "rotl32" if args.len() == 2 => {
                self.need("llvm.fshl.i32", "i32 @llvm.fshl.i32(i32, i32, i32)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U32), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::U32, out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::U32), ctx, out)?;
                let s = self.ng_coerce(&sv, &st, &NativeTy::U32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i32 @llvm.fshl.i32(i32 {u}, i32 {u}, i32 {s})");
                Ok((r, NativeTy::U32))
            }
            "rotr32" if args.len() == 2 => {
                self.need("llvm.fshr.i32", "i32 @llvm.fshr.i32(i32, i32, i32)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U32), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::U32, out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::U32), ctx, out)?;
                let s = self.ng_coerce(&sv, &st, &NativeTy::U32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i32 @llvm.fshr.i32(i32 {u}, i32 {u}, i32 {s})");
                Ok((r, NativeTy::U32))
            }
            "bswap32" if args.len() == 1 => {
                self.need("llvm.bswap.i32", "i32 @llvm.bswap.i32(i32)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U32), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::U32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i32 @llvm.bswap.i32(i32 {u})");
                Ok((r, NativeTy::U32))
            }
            "bit_len" if args.len() == 1 => {
                self.need("llvm.ctlz.i64", "i64 @llvm.ctlz.i64(i64, i1)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U64), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::U64, out)?;
                let lz = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {lz} = call i64 @llvm.ctlz.i64(i64 {u}, i1 false)");
                let _ = writeln!(out, "  {r} = sub i64 64, {lz}");
                Ok((r, NativeTy::I64))
            }
            "get" if args.len() == 2 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U64), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::U64, out)?;
                let (kv, kt) = self.ng_expr(&args[1], Some(&NativeTy::U64), ctx, out)?;
                let k = self.ng_coerce(&kv, &kt, &NativeTy::U64, out)?;
                let sh = self.vreg();
                let m = self.vreg();
                let b = self.vreg();
                let _ = writeln!(out, "  {sh} = lshr i64 {u}, {k}");
                let _ = writeln!(out, "  {m} = and i64 {sh}, 1");
                let _ = writeln!(out, "  {b} = icmp ne i64 {m}, 0");
                Ok((b, NativeTy::Bool))
            }
            "set" | "clear" | "toggle" if args.len() == 2 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::I64, out)?;
                let (kv, kt) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let k = self.ng_coerce(&kv, &kt, &NativeTy::I64, out)?;
                let bit = self.vreg();
                let _ = writeln!(out, "  {bit} = shl i64 1, {k}");
                let r = self.vreg();
                match name {
                    "set" => {
                        let _ = writeln!(out, "  {r} = or i64 {u}, {bit}");
                    }
                    "clear" => {
                        let inv = self.vreg();
                        let _ = writeln!(out, "  {inv} = xor i64 {bit}, -1");
                        let _ = writeln!(out, "  {r} = and i64 {u}, {inv}");
                    }
                    _ => {
                        let _ = writeln!(out, "  {r} = xor i64 {u}, {bit}");
                    }
                }
                Ok((r, NativeTy::I64))
            }
            _ => Err(format!("@nogc: unknown or arity-mismatched bits.{name}")),
        }
    }
}
