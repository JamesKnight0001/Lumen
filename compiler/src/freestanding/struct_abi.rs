//! Structs passed by value to and from C.

use super::*;

/// `ir`, the entry `symbol` of `f` for other code, with debug information.
pub(super) fn with_lines(ir: String, f: &FnDef, symbol: &str, dbg: Option<&mut DebugInfo>) -> String {
    match dbg {
        Some(dbg) => dbg.entry(&ir, f, symbol),
        None => ir,
    }
}

pub(super) fn gen_c_export_wrapper(f: &FnDef, target: &str, cabi: &CLayout) -> Result<String, String> {
    let is_intr = f.has_attr("interrupt");
    let types: Vec<&Type> = f.params.iter().map(|p| &p.ty).collect();
    let sig = fs_signature(&format!("function '{}'", f.name), &types, &f.ret, f.abi.as_deref(), target, cabi)?;
    let ret_struct = fs_c_struct(&f.ret, cabi);
    let ret_ty = if is_intr { "void" } else { sig.ret.as_str() };
    let cc = if is_intr {
        if target == TARGET || target == TARGET_X86_64 {
            "x86_intrcc "
        } else if target == TARGET_THUMBV7EM {
            "arm_aapcscc "
        } else {
            ""
        }
    } else {
        fs_abi_cc(f.abi.as_deref(), target)
    };
    let sec = f
        .attr_arg("section")
        .map(|s| format!(" section \"{s}\""))
        .unwrap_or_default();

    // LLVM's x86_intrcc requires the first parameter (the pointer to the
    // interrupt frame the CPU pushed) to carry `byval`; without it clang
    // rejects the module. The frame is RIP, CS, RFLAGS, RSP, SS on x86-64
    // and EIP, CS, EFLAGS on i686. A second parameter is the error code.
    let x86_intr = is_intr && cc == "x86_intrcc ";
    let frame_ty = if target == TARGET_X86_64 { "[5 x i64]" } else { "[3 x i32]" };
    let mut params: Vec<String> = sig
        .params
        .iter()
        .enumerate()
        .map(|(i, ty)| {
            if x86_intr && i == 0 && ty == "ptr" {
                format!("ptr byval({frame_ty}) %a{i}")
            } else {
                format!("{ty} %a{i}")
            }
        })
        .collect();
    if let Some(hidden) = &sig.sret {
        params.insert(0, format!("{hidden} %ret"));
    }

    let mut out = String::new();
    let extension = if is_intr { "" } else { crate::struct_abi::type_extension(target, &f.ret) };
    let _ = writeln!(
        out,
        "define {cc}{}{ret_ty} @{}({}){NO_BUILTINS}{sec} {{",
        crate::struct_abi::before_result(extension),
        f.name,
        params.join(", ")
    );
    out.push_str("entry:\n");
    let mut call_args = Vec::with_capacity(f.params.len() + 1);
    if let Some(st) = ret_struct {
        if sig.sret.is_none() {
            let words = st.size.div_ceil(8).max(1);
            let _ = writeln!(out, "  %ret = alloca [{words} x i64], align {}", st.align.max(8));
        }
        out.push_str("  %ret_to = ptrtoint ptr %ret to i64\n");
        call_args.push("i64 %ret_to".to_string());
    }
    for (i, p) in f.params.iter().enumerate() {
        if let Some(st) = fs_c_struct(&p.ty, cabi) {
            // The callee owns its copy, so one passed in memory is used as is.
            let mut at = format!("%a{i}");
            if !sig.params[i].starts_with("ptr") {
                let words = st.size.div_ceil(8).max(1);
                let _ = writeln!(out, "  %s{i} = alloca [{words} x i64], align {}", st.align.max(8));
                let _ = writeln!(out, "  store {} {at}, ptr %s{i}, align 8", sig.params[i]);
                at = format!("%s{i}");
            }
            let _ = writeln!(out, "  %ca{i} = ptrtoint ptr {at} to i64");
            call_args.push(format!("i64 %ca{i}"));
            continue;
        }
        let pt = c_abi_llty(&p.ty);
        let arg = match &p.ty {
            Type::Ptr(_) | Type::FnPtr { .. } => {
                let r = format!("%ca{i}");
                let _ = writeln!(out, "  {r} = ptrtoint ptr %a{i} to i64");
                r
            }
            Type::Named(n) if n == "ptr" => {
                let r = format!("%ca{i}");
                let _ = writeln!(out, "  {r} = ptrtoint ptr %a{i} to i64");
                r
            }
            Type::Named(n) if matches!(n.as_str(), "i8" | "i16" | "i32") => {
                let r = format!("%ca{i}");
                let _ = writeln!(out, "  {r} = sext {pt} %a{i} to i64");
                r
            }
            Type::Named(n) if matches!(n.as_str(), "u8" | "u16" | "u32" | "bool") => {
                let r = format!("%ca{i}");
                let _ = writeln!(out, "  {r} = zext {pt} %a{i} to i64");
                r
            }
            Type::Named(n) if n == "f32" => {
                let bits = format!("%f32b{i}");
                let r = format!("%ca{i}");
                let _ = writeln!(out, "  {bits} = bitcast float %a{i} to i32");
                let _ = writeln!(out, "  {r} = zext i32 {bits} to i64");
                r
            }
            Type::Named(n) if matches!(n.as_str(), "f64" | "float") => {
                let r = format!("%ca{i}");
                let _ = writeln!(out, "  {r} = bitcast double %a{i} to i64");
                r
            }
            _ => format!("%a{i}"),
        };
        call_args.push(format!("i64 {arg}"));
    }

    let _ = writeln!(
        out,
        "  %res = call i64 @fs_{}({})",
        f.name,
        call_args.join(", ")
    );
    match ret_ty {
        "void" => out.push_str("  ret void\n"),
        _ if ret_struct.is_some() => {
            let _ = writeln!(out, "  %rv = load {ret_ty}, ptr %ret, align 8");
            let _ = writeln!(out, "  ret {ret_ty} %rv");
        }
        "ptr" => {
            out.push_str("  %rv = inttoptr i64 %res to ptr\n");
            out.push_str("  ret ptr %rv\n");
        }
        "i8" | "i16" | "i32" => {
            let _ = writeln!(out, "  %rv = trunc i64 %res to {ret_ty}");
            let _ = writeln!(out, "  ret {ret_ty} %rv");
        }
        "float" => {
            out.push_str("  %rv32 = trunc i64 %res to i32\n  %rv = bitcast i32 %rv32 to float\n  ret float %rv\n");
        }
        "double" => {
            out.push_str("  %rv = bitcast i64 %res to double\n  ret double %rv\n");
        }
        _ => out.push_str("  ret i64 %res\n"),
    }
    out.push_str("}\n");
    Ok(out)
}

/// Return 0, or a struct of zeros.
pub(super) fn fs_return_zero(ctx: &mut Ctx, out: &mut String) {
    let Some((size, align)) = ctx.returned_struct else {
        out.push_str("  ret i64 0\n");
        return;
    };
    let to = int_to_ptr("%ret_to", ctx, out);
    let _ = writeln!(out, "  store [{size} x i8] zeroinitializer, ptr {to}, align {align}");
    out.push_str("  ret i64 %ret_to\n");
}

/// The argument that tells a Lumen function where to put its struct result.
pub(super) fn fs_result_arg(ret: &Type, ctx: &mut Ctx, out: &mut String) -> Option<String> {
    let st = fs_c_struct(ret, ctx.cabi)?;
    let buf = fs_struct_buffer(st.size, st.align, ctx, out);
    Some(format!("i64 {}", ptr_to_int(&buf, ctx, out)))
}

/// The struct or function pointer type that a call returns, if it does.
pub(super) fn fs_returned_type(value: &Expr, ctx: &Ctx) -> Option<Type> {
    if let Some(name) = constructed(value, ctx) {
        return Some(Type::Named(name.to_string()));
    }
    let ret = match value {
        Expr::Call { callee, .. } => match &**callee {
            Expr::Ident(f) => match ctx.var_types.get(f) {
                Some(Type::FnPtr { ret, .. }) => ret,
                _ => match ctx.fns.get(f) {
                    Some(def) => &def.ret,
                    None => &ctx.externs.get(f)?.0.ret,
                },
            },
            _ => return None,
        },
        Expr::Method { obj, name, .. } => match &**obj {
            Expr::Ident(v) => {
                let sname = match ctx.var_types.get(v)? {
                    Type::Named(s) => s,
                    Type::Ptr(inner) => match &**inner {
                        Type::Named(s) => s,
                        _ => return None,
                    },
                    _ => return None,
                };
                &ctx.methods.get(&(sname.clone(), name.clone()))?.ret
            }
            _ => return None,
        },
        _ => return None,
    };
    (matches!(ret, Type::FnPtr { .. }) || fs_c_struct(ret, ctx.cabi).is_some()).then(|| ret.clone())
}

pub(super) fn declare_fs_extern(
    ef: &ExternFn,
    dllimport: bool,
    abi: Option<&str>,
    ctx: &mut Ctx,
) -> Result<FsSignature, String> {
    let params: Vec<&Type> = ef.params.iter().map(|p| &p.ty).collect();
    let sig = fs_signature(&format!("extern '{}'", ef.name), &params, &ef.ret, abi, ctx.target, ctx.cabi)?;
    if ctx.declared.insert(ef.name.clone()) {
        let cc = fs_abi_cc(abi, ctx.target);
        let imp = if dllimport { "dllimport " } else { "" };
        let all: Vec<&str> = sig.sret.iter().chain(&sig.params).map(String::as_str).collect();
        let _ = writeln!(ctx.decls, "declare {imp}{cc}{} @{}({})", sig.ret, ef.name, all.join(", "));
    }
    Ok(sig)
}

/// The IR signature of a C function, with structs split by the C ABI.
pub(super) struct FsSignature {
    /// The hidden result pointer, with its attributes.
    pub(super) sret: Option<String>,
    pub(super) ret: String,
    pub(super) params: Vec<String>,
}

pub(super) fn fs_c_struct<'a>(ty: &Type, cabi: &'a CLayout) -> Option<&'a crate::cabi::CStruct> {
    match ty {
        Type::Named(n) => cabi.get(n),
        _ => None,
    }
}

/// `what` names the function in errors, for example "extern 'read'".
pub(super) fn fs_signature(
    what: &str,
    params: &[&Type],
    ret: &Type,
    abi: Option<&str>,
    fs_target: &str,
    cabi: &CLayout,
) -> Result<FsSignature, String> {
    let ret_struct = fs_c_struct(ret, cabi);
    let target = match crate::struct_abi::abi_target(fs_target, abi) {
        Some(t) => t,
        None => {
            let by_value = std::iter::once(ret).chain(params.iter().copied());
            if let Some(st) = by_value.filter_map(|ty| fs_c_struct(ty, cabi)).next() {
                return Err(format!(
                    "freestanding: {what} uses struct '{s}' by value, which target '{fs_target}' does not \
                     support yet; pass a pointer instead (`*{s}`)",
                    s = st.name
                ));
            }
            ""
        }
    };
    let ret_regs = ret_struct.and_then(|st| crate::struct_abi::return_type(target, st, cabi));
    let sret = match (ret_struct, &ret_regs) {
        (Some(st), None) => Some(format!("ptr sret([{} x i8]) align {}", st.size, st.align.max(1))),
        _ => None,
    };
    let mut placer = crate::struct_abi::ArgPlacer::new(target, sret.is_some());
    let params = params
        .iter()
        .map(|ty| match fs_c_struct(ty, cabi) {
            Some(st) => placer.structure(st, cabi),
            None => {
                let llty = c_abi_llty(ty);
                placer.scalar(llty);
                llty.to_string()
            }
        })
        .collect();
    let ret = if sret.is_some() {
        "void".to_string()
    } else {
        ret_regs.unwrap_or_else(|| c_abi_llty(ret).to_string())
    };
    Ok(FsSignature { sret, ret, params })
}

/// Call the C function `callee` (`@name` or a pointer register) and return its
/// result, for a struct the address of a copy.
pub(super) fn fs_c_call(
    callee: &str,
    (params, ret, abi): (&[&Type], &Type, Option<&str>),
    sig: &FsSignature,
    args: &[Expr],
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<String, String> {
    let result = fs_c_struct(ret, ctx.cabi).map(|st| fs_struct_buffer(st.size, st.align, ctx, out));
    let mut call_args = Vec::with_capacity(args.len() + 1);
    if let (Some(hidden), Some(buf)) = (&sig.sret, &result) {
        call_args.push(format!("{hidden} {buf}"));
    }
    for ((a, ty), llty) in args.iter().zip(params).zip(&sig.params) {
        let av = gen_expr(a, ctx, out)?;
        if let Some(st) = fs_c_struct(ty, ctx.cabi) {
            call_args.push(fs_struct_arg(st, &av, llty, ctx, out));
            continue;
        }
        let cv = match llty.as_str() {
            "ptr" => int_to_ptr(&av, ctx, out),
            "float" => i64_to_fp(&av, false, ctx, out),
            "double" => i64_to_fp(&av, true, ctx, out),
            "i8" | "i16" | "i32" => {
                let t = ctx.reg();
                let _ = writeln!(out, "  {t} = trunc i64 {av} to {llty}");
                t
            }
            _ => av,
        };
        let extension = crate::struct_abi::type_extension(ctx.target, ty);
        call_args.push(format!("{llty}{extension} {cv}"));
    }
    let cc = fs_abi_cc(abi, ctx.target);
    let rty = sig.ret.as_str();
    if rty == "void" {
        let _ = writeln!(out, "  call {cc}void {callee}({})", call_args.join(", "));
        // A struct result is used through its address.
        return Ok(match &result {
            Some(buf) => ptr_to_int(buf, ctx, out),
            None => "0".into(),
        });
    }
    let raw = ctx.reg();
    let _ = writeln!(out, "  {raw} = call {cc}{rty} {callee}({})", call_args.join(", "));
    if let Some(buf) = &result {
        let _ = writeln!(out, "  store {rty} {raw}, ptr {buf}, align 8");
        return Ok(ptr_to_int(buf, ctx, out));
    }
    match rty {
        "ptr" => Ok(ptr_to_int(&raw, ctx, out)),
        "float" => Ok(fp_to_i64(&raw, false, ctx, out)),
        "double" => Ok(fp_to_i64(&raw, true, ctx, out)),
        "i8" | "i16" | "i32" => {
            let is_u = matches!(ret, Type::Named(s) if s.starts_with('u') || s == "bool");
            let op = if is_u { "zext" } else { "sext" };
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = {op} {rty} {raw} to i64");
            Ok(r)
        }
        _ => Ok(raw),
    }
}

/// A stack buffer that whole registers can be stored to or loaded from.
pub(super) fn fs_struct_buffer(size: usize, align: usize, ctx: &mut Ctx, out: &mut String) -> String {
    let buf = ctx.reg();
    let words = size.div_ceil(8).max(1);
    let _ = writeln!(out, "  {buf} = alloca [{words} x i64], align {}", align.max(8));
    buf
}

/// Copy a struct without calling `memcpy`, which a kernel may not have.
pub(super) fn fs_copy_struct(to: &str, from: &str, size: usize, align: usize, ctx: &mut Ctx, out: &mut String) {
    let int = ctx.ptr_int_ty();
    let sym = format!("llvm.memcpy.inline.p0.p0.{int}");
    ctx.need(&sym, &format!("void @{sym}(ptr, ptr, {int} immarg, i1 immarg)"));
    let _ = writeln!(
        out,
        "  call void @{sym}(ptr align {align} {to}, ptr align {align} {from}, {int} {size}, i1 false)"
    );
}

/// The argument text for struct `st` at address `addr`.
pub(super) fn fs_struct_arg(st: &crate::cabi::CStruct, addr: &str, llty: &str, ctx: &mut Ctx, out: &mut String) -> String {
    let from = int_to_ptr(addr, ctx, out);
    if llty.contains("byval") {
        return format!("{llty} {from}");
    }
    let copy = fs_struct_buffer(st.size, st.align, ctx, out);
    fs_copy_struct(&copy, &from, st.size, st.align.max(1), ctx, out);
    if llty == "ptr" {
        return format!("ptr {copy}");
    }
    let r = ctx.reg();
    let _ = writeln!(out, "  {r} = load {llty}, ptr {copy}, align 8");
    format!("{llty} {r}")
}
