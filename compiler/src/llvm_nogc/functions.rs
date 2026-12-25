//! `@nogc` functions and their wrappers for collected code.

use super::*;

impl LlvmGen {
    pub(crate) fn gen_nogc_fn(
        &mut self,
        sym: &str,
        f: &FnDef,
        struct_hint: Option<&str>,
    ) -> Result<String, String> {
        self.tmp = 0;
        self.lbl = 0;
        let here = |e: String| match f.line {
            0 => e,
            line => format!("line {line}: {e}"),
        };
        let ret_ty = if matches!(f.ret, Type::Unknown | Type::Nil) {
            NativeTy::Void
        } else {
            NativeTy::from_ast(&f.ret, &self.cabi).map_err(here)?
        };
        let mut sig_params = Vec::with_capacity(f.params.len());
        let mut param_tys = Vec::with_capacity(f.params.len());
        for p in &f.params {
            let effective_ty = if p.name == "self" && matches!(&p.ty, Type::Named(s) if s == "Self")
            {
                if let Some(sh) = struct_hint {
                    Type::Ptr(Box::new(Type::Named(sh.to_string())))
                } else {
                    p.ty.clone()
                }
            } else {
                p.ty.clone()
            };
            let nty = NativeTy::from_ast(&effective_ty, &self.cabi).map_err(here)?;
            if matches!(nty, NativeTy::Void) {
                return Err(here(format!("`{0}` needs a type in a `@nogc` function, as in `{0}: int`", p.name)));
            }
            let attr = if p.is_restrict && nty.is_ptr() {
                " noalias".to_string()
            } else {
                String::new()
            };
            sig_params.push((p.name.clone(), effective_ty, nty.clone(), attr));
            param_tys.push(nty);
        }

        let sig = self.ng_signature(f.abi.as_deref(), &ret_ty, &param_tys);
        let mut prologue = String::new();
        let mut ir_params: Vec<String> = Vec::with_capacity(sig_params.len() + 1);
        let sret_slot = if let Some(hidden) = &sig.sret {
            ir_params.push(format!("{} %sret.ptr", hidden.replacen("ptr ", "ptr noalias ", 1)));
            Some(("%sret.ptr".to_string(), ret_ty.clone()))
        } else if sig.ret_regs.is_some() {
            let _ = writeln!(prologue, "  %ret.slot = alloca {}", self.ng_reg_buffer(&ret_ty));
            Some(("%ret.slot".to_string(), ret_ty.clone()))
        } else {
            None
        };
        for (i, (pass, (_, _, _, attr))) in sig.params.iter().zip(&sig_params).enumerate() {
            ir_params.push(format!("{}{attr} %a{i}", pass.llty));
        }
        let sig_str = ir_params.join(", ");
        let ir_ret = sig.ret_llty.as_str();
        let cconv = Self::ll_cconv(f.abi.as_deref());

        let sec_attr = f
            .attr_arg("section")
            .map(|s| format!(" section \"{s}\""))
            .unwrap_or_default();
        let mut inline_attr = String::new();
        if f.has_attr("inline") {
            inline_attr.push_str(" alwaysinline");
        } else if f.has_attr("cold") {
            inline_attr.push_str(" cold noinline");
        }
        if let Some(a) = f.attr_arg("align") {
            if let Ok(n) = a.parse::<usize>() {
                if n.is_power_of_two() {
                    let _ = write!(inline_attr, " align {n}");
                }
            }
        }
        let fn_line = crate::llvmgen::first_src_line(&f.body);
        let dbg_sp = self.dbg.as_mut().map(|d| d.function(f, None, sym));
        let dbg_attr = match dbg_sp {
            Some(sp) => format!(" !dbg !{sp}"),
            None => String::new(),
        };
        let mut b = String::new();
        let _ = writeln!(
            b,
            "define {cconv}{}{ir_ret} @{sym}({sig_str}){sec_attr}{inline_attr}{dbg_attr} {{",
            crate::struct_abi::before_result(self.c_extension(&ret_ty)),
        );
        b.push_str("entry:\n");

        let mut ctx = NogcCtx {
            func_name: f.name.clone(),
            ret_ty: ret_ty.clone(),
            sret_slot,
            ret_regs: sig.ret_regs.clone(),
            fastmath: f.has_attr("fastmath"),
            locals: HashMap::new(),
            var_types: self
                .statics
                .iter()
                .map(|(k, (_, ast_ty, _))| (k.clone(), ast_ty.clone()))
                .collect(),
            loops: Vec::new(),
            allocated: HashSet::new(),
            dbg_sp,
            dbg_line: fn_line,
            dbg_vars: Vec::new(),
        };

        for (i, (pname, ast_ty, nty, _)) in sig_params.iter().enumerate() {
            let slot = format!("%p{i}.slot");
            let align = nty.align(&self.cabi);
            if sig.params[i].in_registers {
                let _ = writeln!(prologue, "  {slot} = alloca {}", self.ng_reg_buffer(nty));
                let _ = writeln!(prologue, "  store {} %a{i}, ptr {slot}, align 8", sig.params[i].llty);
            } else if nty.is_aggregate() {
                let sll = nty.slot_llty(&self.cabi);
                let sz = nty.elem_size(&self.cabi);
                let _ = writeln!(prologue, "  {slot} = alloca {sll}, align {align}");
                if sz > 0 {
                    self.need("llvm.memcpy.p0.p0.i64", "void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)");
                    let _ = writeln!(
                        prologue,
                        "  call void @llvm.memcpy.p0.p0.i64(ptr align {align} {slot}, ptr align {align} %a{i}, i64 {sz}, i1 false)"
                    );
                }
            } else {
                let _ = writeln!(prologue, "  {slot} = alloca {}, align {align}", nty.llty());
                let _ = writeln!(
                    prologue,
                    "  store {} %a{i}, ptr {slot}, align {align}",
                    nty.llty()
                );
            }
            ctx.locals.insert(pname.clone(), (slot.clone(), nty.clone()));
            ctx.var_types.insert(pname.clone(), ast_ty.clone());
            ctx.allocated.insert(slot.clone());
            let ty = nty.debug_type(&self.cabi);
            ctx.dbg_vars.push(DebugVar { name: pname.clone(), slot, line: fn_line, ty });
        }

        let mut bodytext = String::new();
        let mut terminated = false;
        for st in &f.body {
            self.ng_stmt(st, &mut ctx, &mut bodytext, &mut terminated).map_err(|e| match ctx.dbg_line {
                0 => e,
                _ if e.starts_with("line ") => e,
                line => format!("line {line}: {e}"),
            })?;
            if terminated {
                break;
            }
        }

        // Hoist allocas into entry block so domination holds across branches.
        let mut hoisted = String::new();
        let mut rest = String::new();
        for line in bodytext.lines() {
            if line.trim_start().contains(" = alloca ") {
                hoisted.push_str(line);
                hoisted.push('\n');
            } else {
                rest.push_str(line);
                rest.push('\n');
            }
        }
        b.push_str(&prologue);
        if self.unoptimized {
            rest = crate::llvmgen::reuse_own_frame(&rest, sym);
        }
        b.push_str(&hoisted);
        if let Some(sp) = ctx.dbg_sp {
            if !ctx.dbg_vars.is_empty() {
                self.need("llvm.dbg.declare", "void @llvm.dbg.declare(metadata, metadata, metadata)");
                if let Some(dbg) = &mut self.dbg {
                    b.push_str(&dbg.declare(&ctx.dbg_vars, sp));
                }
            }
            if let Some(dbg) = &mut self.dbg {
                rest = dbg.annotate(&rest, f.line as usize, sp);
            }
        }
        b.push_str(&rest);
        if !terminated {
            if sig.sret.is_some() {
                b.push_str("  ret void\n");
            } else if let Some(ty) = &sig.ret_regs {
                let _ = writeln!(b, "  ret {ty} zeroinitializer");
            } else {
                match ret_ty {
                    NativeTy::Void => b.push_str("  ret void\n"),
                    NativeTy::F16 => b.push_str("  ret half 0.0\n"),
                    NativeTy::Bf16 => b.push_str("  ret bfloat 0.0\n"),
                    NativeTy::F32 => b.push_str("  ret float 0.0\n"),
                    NativeTy::F64 => b.push_str("  ret double 0.0\n"),
                    NativeTy::Ptr(_) | NativeTy::FnPtr => b.push_str("  ret ptr null\n"),
                    NativeTy::Slice(_) | NativeTy::Vec(_, _) => {
                        let _ = writeln!(b, "  ret {} zeroinitializer", ret_ty.llty());
                    }
                    _ => {
                        let _ = writeln!(b, "  ret {} 0", ret_ty.llty());
                    }
                }
            }
        }
        b.push_str("}\n\n");
        Ok(b)
    }

    /// The boxed entry of a `@nogc` function with structs in its signature. The
    /// native side follows the C ABI, so this is a Lumen function that makes a
    /// typed C call. Signatures with no Lumen value for a slice, vector or 128-bit
    /// integer raise instead.
    pub(super) fn gen_nogc_wrapper_as_call(
        &mut self,
        boxed_sym: &str,
        native_sym: &str,
        f: &FnDef,
        struct_hint: Option<&str>,
    ) -> Result<String, String> {
        let mut native = Self::as_extern(native_sym, f);
        if let (Some(s), Some(p)) = (struct_hint, native.params.first_mut()) {
            if p.name == "self" && matches!(&p.ty, Type::Named(n) if n == "Self") {
                p.ty = Type::Ptr(Box::new(Type::Named(s.to_string())));
            }
        }
        let convertible = |ty: &Type| {
            matches!(ty, Type::Unknown | Type::Nil)
                || NativeTy::from_ast(ty, &self.cabi).is_ok_and(|t| {
                    !matches!(
                        t,
                        NativeTy::Slice(_)
                            | NativeTy::Vec(_, _)
                            | NativeTy::Array(_, _)
                            | NativeTy::I128
                            | NativeTy::U128
                    )
                })
        };
        let c_call = matches!(f.abi.as_deref(), None | Some("C"))
            && convertible(&native.ret)
            && native.params.iter().all(|p| convertible(&p.ty));
        let mut wrapper = f.clone();
        wrapper.attrs.clear();
        wrapper.abi = None;
        wrapper.ret = Type::Unknown;
        wrapper.params.iter_mut().for_each(|p| p.ty = Type::Unknown);
        wrapper.body = if c_call {
            self.externs.insert(native_sym.to_string(), native);
            self.declared.insert(native_sym.to_string());
            vec![Stmt::Return(Some(Expr::Call {
                callee: Box::new(Expr::Ident(native_sym.to_string())),
                args: f.params.iter().map(|p| self.adopted(p)).collect(),
            }))]
        } else {
            vec![Stmt::Raise(Expr::Str(std::sync::Arc::new(format!(
                "@nogc function '{}' can only be called from @nogc code: a type or calling convention in its signature has no Lumen equivalent",
                crate::imports::source_name(&f.name)
            ).into())))]
        };
        self.gen_fn(boxed_sym, &wrapper, None, false)
    }

    /// The argument for the parameter `p`, as any `@nogc` function takes it: a
    /// number has the type of the parameter.
    fn adopted(&self, p: &Param) -> Expr {
        let value = Expr::Ident(p.name.clone());
        let ty = NativeTy::from_ast(&p.ty, &self.cabi).unwrap_or(NativeTy::Void);
        crate::machine_numbers::adopt(&ty, value.clone()).unwrap_or(value)
    }

    /// The boxed entry of the `@nogc` method `f`. Its `self` is an address, and
    /// ordinary code has a struct value, whose fields go to memory and back.
    pub(crate) fn nogc_receiver_wrapper(&mut self, sym: &str, by_address: &str, f: &FnDef, of: &str) -> String {
        let params: Vec<String> = (0..f.params.len()).map(|i| format!("i64 %a{i}")).collect();
        let rest: String = params.iter().skip(1).map(|p| format!(", {p}")).collect();
        let size = self.cabi.get(of).map_or(0, |s| s.size);
        let desc = self.struct_desc(of).unwrap_or_else(|| "null".into());
        self.need("lumen_receiver_in", "i64 @lumen_receiver_in(i64, ptr, i64, ptr)");
        self.need("lumen_receiver_out", "void @lumen_receiver_out(ptr)");
        // `LumenReceiver`, and the bytes for the call and from before it.
        const RECEIVER_HEAD: usize = 48;
        format!(
            "define i64 @{sym}({}) {{\nentry:\n  %place = alloca [{} x i64], align 16\n  \
             %self = call i64 @lumen_receiver_in(i64 %a0, ptr %place, i64 {size}, ptr {desc})\n  \
             %r = call i64 @{by_address}(i64 %self{rest})\n  \
             call void @lumen_receiver_out(ptr %place)\n  ret i64 %r\n}}\n\n",
            params.join(", "),
            (RECEIVER_HEAD + 2 * size).div_ceil(8),
        )
    }

    pub(crate) fn gen_nogc_boxed_wrapper(
        &mut self,
        boxed_sym: &str,
        native_sym: &str,
        f: &FnDef,
        struct_hint: Option<&str>,
    ) -> Result<String, String> {
        let ret_ty = if matches!(f.ret, Type::Unknown | Type::Nil) {
            NativeTy::Void
        } else {
            NativeTy::from_ast(&f.ret, &self.cabi)?
        };
        let mut b = String::new();
        let params: Vec<String> = (0..f.params.len()).map(|i| format!("i64 %a{i}")).collect();
        let _ = writeln!(b, "define i64 @{boxed_sym}({}) {{", params.join(", "));
        b.push_str("entry:\n");
        let has_native_only = matches!(
            ret_ty,
            NativeTy::Slice(_) | NativeTy::Vec(_, _) | NativeTy::I128 | NativeTy::U128
        ) || ret_ty.is_aggregate()
            || f.abi.as_deref().is_some_and(|abi| abi != "C")
            || f.params.iter().any(|p| {
                matches!(
                    NativeTy::from_ast(&p.ty, &self.cabi),
                    Ok(NativeTy::Slice(_) | NativeTy::Vec(_, _) | NativeTy::I128 | NativeTy::U128)
                ) || matches!(NativeTy::from_ast(&p.ty, &self.cabi), Ok(t) if t.is_aggregate())
            });
        if has_native_only {
            return self.gen_nogc_wrapper_as_call(boxed_sym, native_sym, f, struct_hint);
        }
        let mut call_args = Vec::new();
        let mut decl_tys = Vec::new();
        for (i, p) in f.params.iter().enumerate() {
            let effective_ty = if p.name == "self" && matches!(&p.ty, Type::Named(s) if s == "Self")
            {
                if let Some(sh) = struct_hint {
                    Type::Ptr(Box::new(Type::Named(sh.to_string())))
                } else {
                    p.ty.clone()
                }
            } else {
                p.ty.clone()
            };
            let nty = NativeTy::from_ast(&effective_ty, &self.cabi)?;
            decl_tys.push(nty.llty().to_string());
            let what = crate::casts::parameter_refusal(&f.name, i, p);
            let conv = match &nty {
                NativeTy::F16 => {
                    let r = format!("%u{i}");
                    let t = format!("%t{i}");
                    let fv = format!("%f{i}");
                    let hv = format!("%h{i}");
                    self.nogc_argument("argf32", &r, i, what.as_deref(), &mut b);
                    let _ = writeln!(b, "  {t} = trunc i64 {r} to i32");
                    let _ = writeln!(b, "  {fv} = bitcast i32 {t} to float");
                    let _ = writeln!(b, "  {hv} = fptrunc float {fv} to half");
                    hv
                }
                NativeTy::Bf16 => {
                    self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                    let r = format!("%u{i}");
                    let t = format!("%t{i}");
                    let fv = format!("%f{i}");
                    let bu = format!("%bu{i}");
                    let hv = format!("%h{i}");
                    self.nogc_argument("argf32", &r, i, what.as_deref(), &mut b);
                    let _ = writeln!(b, "  {t} = trunc i64 {r} to i32");
                    let _ = writeln!(b, "  {fv} = bitcast i32 {t} to float");
                    let _ = writeln!(b, "  {bu} = call i16 @lumen_raw_f32_to_bf16(float {fv})");
                    let _ = writeln!(b, "  {hv} = bitcast i16 {bu} to bfloat");
                    hv
                }
                NativeTy::F32 => {
                    let r = format!("%u{i}");
                    let t = format!("%t{i}");
                    let fv = format!("%f{i}");
                    self.nogc_argument("argf32", &r, i, what.as_deref(), &mut b);
                    let _ = writeln!(b, "  {t} = trunc i64 {r} to i32");
                    let _ = writeln!(b, "  {fv} = bitcast i32 {t} to float");
                    fv
                }
                NativeTy::F64 => {
                    let r = format!("%u{i}");
                    let dv = format!("%d{i}");
                    self.nogc_argument("argdouble", &r, i, what.as_deref(), &mut b);
                    let _ = writeln!(b, "  {dv} = bitcast i64 {r} to double");
                    dv
                }
                NativeTy::Ptr(_) => {
                    let r = format!("%u{i}");
                    let pv = format!("%p{i}");
                    self.nogc_argument("argint", &r, i, what.as_deref(), &mut b);
                    let _ = writeln!(b, "  {pv} = inttoptr i64 {r} to ptr");
                    pv
                }
                // Managed callers pass a @nogc function's native entry as an
                // integer (see gen_call); anything else is rejected at run
                // time instead of being called as code.
                NativeTy::FnPtr => {
                    self.need("lumen_ffi_argfnptr", "i64 @lumen_ffi_argfnptr(i64)");
                    let r = format!("%u{i}");
                    let pv = format!("%p{i}");
                    let _ = writeln!(b, "  {r} = call i64 @lumen_ffi_argfnptr(i64 %a{i})");
                    let _ = writeln!(b, "  {pv} = inttoptr i64 {r} to ptr");
                    pv
                }
                NativeTy::Bool => {
                    self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
                    let r = format!("%u{i}");
                    let bv = format!("%b{i}");
                    let _ = writeln!(b, "  {r} = call i32 @lumen_truthy(i64 %a{i})");
                    let _ = writeln!(b, "  {bv} = icmp ne i32 {r}, 0");
                    bv
                }
                _ => {
                    let r = format!("%u{i}");
                    self.nogc_argument("argint", &r, i, what.as_deref(), &mut b);
                    let w = nty.bit_width();
                    if w > 0 && w < 64 {
                        let tv = format!("%t{i}");
                        let _ = writeln!(b, "  {tv} = trunc i64 {r} to {}", nty.llty());
                        tv
                    } else {
                        r
                    }
                }
            };
            call_args.push(format!("{} {conv}", nty.llty()));
        }
        self.need(
            native_sym,
            &format!("{} @{native_sym}({})", ret_ty.llty(), decl_tys.join(", ")),
        );
        if matches!(ret_ty, NativeTy::Void) {
            let _ = writeln!(b, "  call void @{native_sym}({})", call_args.join(", "));
            self.need("lumen_nil", "i64 @lumen_nil()");
            b.push_str("  %nilv = call i64 @lumen_nil()\n  ret i64 %nilv\n");
        } else {
            let _ = writeln!(
                b,
                "  %rv = call {} @{native_sym}({})",
                ret_ty.llty(),
                call_args.join(", ")
            );
            match &ret_ty {
                NativeTy::F16 | NativeTy::Bf16 => {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    let ht = ret_ty.llty();
                    let _ = writeln!(b, "  %ext = fpext {ht} %rv to double");
                    b.push_str("  %out = call i64 @lumen_from_double(double %ext)\n  ret i64 %out\n");
                }
                NativeTy::F32 => {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    b.push_str("  %ext = fpext float %rv to double\n");
                    b.push_str("  %out = call i64 @lumen_from_double(double %ext)\n  ret i64 %out\n");
                }
                NativeTy::F64 => {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    b.push_str("  %out = call i64 @lumen_from_double(double %rv)\n  ret i64 %out\n");
                }
                NativeTy::Bool => {
                    self.need("lumen_bool", "i64 @lumen_bool(i32)");
                    b.push_str("  %bi = zext i1 %rv to i32\n  %out = call i64 @lumen_bool(i32 %bi)\n  ret i64 %out\n");
                }
                NativeTy::Ptr(_) | NativeTy::FnPtr => {
                    self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                    b.push_str("  %pi = ptrtoint ptr %rv to i64\n  %out = call i64 @lumen_from_int(i64 %pi)\n  ret i64 %out\n");
                }
                _ => {
                    self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                    let w = ret_ty.bit_width();
                    if w > 0 && w < 64 {
                        let op = if ret_ty.is_unsigned() { "zext" } else { "sext" };
                        let _ = writeln!(b, "  %xi = {op} {} %rv to i64", ret_ty.llty());
                        b.push_str("  %out = call i64 @lumen_from_int(i64 %xi)\n  ret i64 %out\n");
                    } else {
                        b.push_str("  %out = call i64 @lumen_from_int(i64 %rv)\n  ret i64 %out\n");
                    }
                }
            }
        }
        b.push_str("}\n\n");
        Ok(b)
    }
}
