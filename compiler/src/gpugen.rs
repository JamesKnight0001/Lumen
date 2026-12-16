//! Compiler-native GPU compute backend targeting LLVM `nvptx64-nvidia-cuda`.
//!
//! Compiles `@gpu` functions into PTX assembly via `nvptx64` LLVM IR + `clang --target=nvptx64-nvidia-cuda`,
//! allowing host executables to embed and launch GPU kernels directly on NVIDIA GPUs through `nvcuda.dll`.

use std::collections::HashMap;
use std::fmt::Write;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::ast::{BinOp, Expr, FnDef, Item, Program, Stmt, Type, UnOp};
use crate::cabi::CLayout;
use crate::llvm_nogc::NativeTy;

static GPU_TMP_SEQ: AtomicUsize = AtomicUsize::new(1);

pub fn has_gpu_kernels(prog: &Program) -> bool {
    prog.iter()
        .any(|it| matches!(it, Item::Fn(f) if f.has_attr("gpu")))
}

/// Generate raw LLVM IR targeting `nvptx64-nvidia-cuda` for all `@gpu` functions in `prog`.
pub fn generate_nvptx_ir(prog: &Program) -> Result<String, String> {
    let mut expanded = prog.to_vec();
    crate::consts::expand_program_with_ptr_size(&mut expanded, 8)?;
    crate::cabi::expand_layout_intrinsics_with_ptr_size(&mut expanded, 8)?;
    let cabi = CLayout::from_program_with_ptr_size(&expanded, 8)?;

    let mut kernels: Vec<&FnDef> = Vec::new();
    for it in &expanded {
        if let Item::Fn(f) = it {
            if f.has_attr("gpu") {
                kernels.push(f);
            }
        }
    }
    if kernels.is_empty() {
        return Ok(String::new());
    }

    let mut g = NvptxGen {
        cabi,
        decls: String::new(),
        shared_globals: String::new(),
        declared: std::collections::HashSet::new(),
        body: String::new(),
        tmp: 0,
        lbl: 0,
        shared_seq: 0,
        has_dyn_shared: false,
    };

    for k in &kernels {
        g.gen_kernel(k)?;
    }

    let mut out = String::new();
    out.push_str("; Lumen NVPTX64 GPU compute module\n");
    out.push_str("source_filename = \"lumen-gpu\"\n");
    out.push_str("target datalayout = \"e-p:64:64:64-i1:8:8-i8:8:8-i16:16:16-i32:32:32-i64:64:64-f32:32:32-f64:64:64-v16:16:16-v32:32:32-v64:64:64-v128:128:128-n16:32:64\"\n");
    out.push_str("target triple = \"nvptx64-nvidia-cuda\"\n\n");
    if !g.decls.is_empty() {
        out.push_str(&g.decls);
        out.push('\n');
    }
    if !g.shared_globals.is_empty() {
        out.push_str(&g.shared_globals);
        out.push('\n');
    }
    out.push_str(&g.body);
    out.push_str("!nvvm.annotations = !{");
    for (i, _) in kernels.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "!{i}");
    }
    out.push_str("}\n");
    for (i, k) in kernels.iter().enumerate() {
        let _ = writeln!(out, "!{i} = !{{ptr @{}, !\"kernel\", i32 1}}", k.name);
    }
    Ok(out)
}

/// Compile `@gpu` kernels in `prog` to PTX text using `clang --target=nvptx64-nvidia-cuda`.
pub fn compile_program_to_ptx(prog: &Program, gpu_arch: &str) -> Result<Option<String>, String> {
    if !has_gpu_kernels(prog) {
        return Ok(None);
    }
    let ir = generate_nvptx_ir(prog)?;
    let clang = crate::llvm::find_clang_for_target("nvptx64").ok_or_else(|| {
        "@gpu compilation requires Clang with NVPTX target support (`clang --print-targets` showing nvptx64)"
            .to_string()
    })?;

    let seq = GPU_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir();
    let ll_path = dir.join(format!("lumen_gpu_{pid}_{seq}.ll"));
    let ptx_path = dir.join(format!("lumen_gpu_{pid}_{seq}.ptx"));
    std::fs::write(&ll_path, &ir).map_err(|e| format!("failed to write gpu IR: {e}"))?;

    let march = if gpu_arch.is_empty() { "sm_75" } else { gpu_arch };
    let mut cmd = std::process::Command::new(&clang.program);
    if let Some(bd) = &clang.bin_dir {
        if let Some(old) = std::env::var_os("PATH") {
            let mut paths = vec![bd.clone()];
            paths.extend(std::env::split_paths(&old));
            if let Ok(joined) = std::env::join_paths(paths) {
                cmd.env("PATH", joined);
            }
        }
    }
    cmd.args([
        "-x",
        "ir",
        &ll_path.to_string_lossy(),
        "--target=nvptx64-nvidia-cuda",
        &format!("-march={march}"),
        "-O3",
        "-S",
        "-o",
        &ptx_path.to_string_lossy(),
    ]);
    let out = cmd
        .output()
        .map_err(|e| format!("failed to invoke clang for nvptx64: {e}"))?;
    let _ = std::fs::remove_file(&ll_path);
    if !out.status.success() {
        let _ = std::fs::remove_file(&ptx_path);
        return Err(format!(
            "@gpu PTX compilation failed for {march}:\n{}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let ptx = std::fs::read_to_string(&ptx_path)
        .map_err(|e| format!("failed to read compiled PTX: {e}"))?;
    let _ = std::fs::remove_file(&ptx_path);
    Ok(Some(ptx))
}

struct NvptxGen {
    cabi: CLayout,
    decls: String,
    shared_globals: String,
    declared: std::collections::HashSet<String>,
    body: String,
    tmp: usize,
    lbl: usize,
    shared_seq: usize,
    has_dyn_shared: bool,
}

struct GpuCtx {
    locals: HashMap<String, (String, NativeTy)>,
    var_types: HashMap<String, Type>,
    loops: Vec<(String, String)>,
    fastmath: bool,
}

impl NvptxGen {
    fn vreg(&mut self) -> String {
        self.tmp += 1;
        format!("%g{}", self.tmp)
    }

    fn label(&mut self, base: &str) -> String {
        self.lbl += 1;
        format!("{base}{}", self.lbl)
    }

    fn need(&mut self, sym: &str, sig: &str) {
        if self.declared.insert(sym.to_string()) {
            let _ = writeln!(self.decls, "declare {sig}");
        }
    }

    fn gen_kernel(&mut self, f: &FnDef) -> Result<(), String> {
        self.tmp = 0;
        self.lbl = 0;
        if !matches!(f.ret, Type::Unknown | Type::Nil) {
            return Err(format!(
                "@gpu kernel '{}' must return `void` / `nil`",
                f.name
            ));
        }
        let mut params = Vec::with_capacity(f.params.len());
        for (i, p) in f.params.iter().enumerate() {
            let nty = NativeTy::from_ast(&p.ty, &self.cabi)?;
            if matches!(nty, NativeTy::Void) || nty.is_aggregate() {
                return Err(format!(
                    "@gpu kernel '{}': param '{}' must be a scalar or pointer (*T)",
                    f.name, p.name
                ));
            }
            let attr = if p.is_restrict && nty.is_ptr() {
                " noalias"
            } else {
                ""
            };
            params.push((p.name.clone(), p.ty.clone(), nty, attr, i));
        }

        let sig = params
            .iter()
            .map(|(_, _, nty, attr, i)| format!("{}{attr} %a{i}", nty.llty()))
            .collect::<Vec<_>>()
            .join(", ");

        let mut head = String::new();
        let _ = writeln!(head, "define ptx_kernel void @{}({sig}) {{", f.name);
        head.push_str("entry:\n");

        let mut ctx = GpuCtx {
            locals: HashMap::new(),
            var_types: HashMap::new(),
            loops: Vec::new(),
            fastmath: f.has_attr("fastmath"),
        };

        let mut body = String::new();
        for (pname, ast_ty, nty, _, i) in &params {
            let slot = format!("%p{i}.slot");
            let align = nty.align(&self.cabi);
            let _ = writeln!(body, "  {slot} = alloca {}, align {align}", nty.llty());
            let _ = writeln!(body, "  store {} %a{i}, ptr {slot}, align {align}", nty.llty());
            ctx.locals.insert(pname.clone(), (slot, nty.clone()));
            ctx.var_types.insert(pname.clone(), ast_ty.clone());
        }

        let mut terminated = false;
        for st in &f.body {
            self.gen_stmt(st, &mut ctx, &mut body, &mut terminated)?;
            if terminated {
                break;
            }
        }
        if !terminated {
            body.push_str("  ret void\n");
        }

        let mut hoisted = String::new();
        let mut rest = String::new();
        for line in body.lines() {
            if line.trim_start().contains(" = alloca ") {
                hoisted.push_str(line);
                hoisted.push('\n');
            } else {
                rest.push_str(line);
                rest.push('\n');
            }
        }
        head.push_str(&hoisted);
        head.push_str(&rest);
        head.push_str("}\n\n");
        self.body.push_str(&head);
        Ok(())
    }

    fn slot(&mut self, name: &str, nty: &NativeTy, ctx: &mut GpuCtx, out: &mut String) -> String {
        if let Some((s, existing)) = ctx.locals.get(name) {
            if existing == nty {
                return s.clone();
            }
        }
        let clean: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
            .collect();
        let s = format!("%gl.{clean}.{}", self.tmp + 1);
        self.tmp += 1;
        let align = nty.align(&self.cabi);
        let _ = writeln!(out, "  {s} = alloca {}, align {align}", nty.llty());
        ctx.locals.insert(name.to_string(), (s.clone(), nty.clone()));
        s
    }

    fn coerce(&mut self, v: &str, from: &NativeTy, to: &NativeTy, out: &mut String) -> Result<String, String> {
        if from == to {
            return Ok(v.to_string());
        }
        if matches!(to, NativeTy::Void) {
            return Ok("0".into());
        }
        let r = self.vreg();
        match (from, to) {
            (NativeTy::F16, NativeTy::F32)
            | (NativeTy::F16, NativeTy::F64)
            | (NativeTy::Bf16, NativeTy::F32)
            | (NativeTy::Bf16, NativeTy::F64)
            | (NativeTy::F32, NativeTy::F64) => {
                let _ = writeln!(out, "  {r} = fpext {} {v} to {}", from.llty(), to.llty());
                Ok(r)
            }
            (NativeTy::F64, NativeTy::F32)
            | (NativeTy::F64, NativeTy::F16)
            | (NativeTy::F64, NativeTy::Bf16)
            | (NativeTy::F32, NativeTy::F16)
            | (NativeTy::F32, NativeTy::Bf16) => {
                let _ = writeln!(out, "  {r} = fptrunc {} {v} to {}", from.llty(), to.llty());
                Ok(r)
            }
            (NativeTy::F16, NativeTy::Bf16) | (NativeTy::Bf16, NativeTy::F16) => {
                let f = self.vreg();
                let _ = writeln!(out, "  {f} = fpext {} {v} to float", from.llty());
                let _ = writeln!(out, "  {r} = fptrunc float {f} to {}", to.llty());
                Ok(r)
            }
            (f, t) if f.is_int() && t.is_float() => {
                let inst = if f.is_unsigned() { "uitofp" } else { "sitofp" };
                if matches!(t, NativeTy::F16 | NativeTy::Bf16) {
                    let f32v = self.vreg();
                    let _ = writeln!(out, "  {f32v} = {inst} {} {v} to float", f.llty());
                    let _ = writeln!(out, "  {r} = fptrunc float {f32v} to {}", t.llty());
                    Ok(r)
                } else {
                    let _ = writeln!(out, "  {r} = {inst} {} {v} to {}", f.llty(), t.llty());
                    Ok(r)
                }
            }
            (f, t) if f.is_float() && t.is_int() => {
                let inst = if t.is_unsigned() { "fptoui" } else { "fptosi" };
                if matches!(f, NativeTy::F16 | NativeTy::Bf16) {
                    let f32v = self.vreg();
                    let _ = writeln!(out, "  {f32v} = fpext {} {v} to float", f.llty());
                    let _ = writeln!(out, "  {r} = {inst} float {f32v} to {}", t.llty());
                    Ok(r)
                } else {
                    let _ = writeln!(out, "  {r} = {inst} {} {v} to {}", f.llty(), t.llty());
                    Ok(r)
                }
            }
            (f, NativeTy::Bool) if f.is_float() => {
                if matches!(f, NativeTy::F16 | NativeTy::Bf16) {
                    let f32v = self.vreg();
                    let _ = writeln!(out, "  {f32v} = fpext {} {v} to float", f.llty());
                    let _ = writeln!(out, "  {r} = fcmp one float {f32v}, 0.0");
                } else {
                    let _ = writeln!(out, "  {r} = fcmp one {} {v}, 0.0", f.llty());
                }
                Ok(r)
            }
            (f, NativeTy::Bool) if f.is_int() => {
                let _ = writeln!(out, "  {r} = icmp ne {} {v}, 0", f.llty());
                Ok(r)
            }
            (NativeTy::Bool, t) if t.is_int() => {
                let _ = writeln!(out, "  {r} = zext i1 {v} to {}", t.llty());
                Ok(r)
            }
            (f, t) if f.is_int() && t.is_int() => {
                let fw = f.bit_width();
                let tw = t.bit_width();
                if fw == tw {
                    Ok(v.to_string())
                } else if fw > tw {
                    let _ = writeln!(out, "  {r} = trunc {} {v} to {}", f.llty(), t.llty());
                    Ok(r)
                } else {
                    let op = if f.is_unsigned() { "zext" } else { "sext" };
                    let _ = writeln!(out, "  {r} = {op} {} {v} to {}", f.llty(), t.llty());
                    Ok(r)
                }
            }
            (f, NativeTy::Ptr(_)) if f.is_int() => {
                let i64v = self.coerce(v, from, &NativeTy::I64, out)?;
                let p = self.vreg();
                let _ = writeln!(out, "  {p} = inttoptr i64 {i64v} to ptr");
                Ok(p)
            }
            (NativeTy::Ptr(_), t) if t.is_int() => {
                let i64v = self.vreg();
                let _ = writeln!(out, "  {i64v} = ptrtoint ptr {v} to i64");
                self.coerce(&i64v, &NativeTy::I64, t, out)
            }
            (NativeTy::Ptr(_), NativeTy::Ptr(_)) => Ok(v.to_string()),
            _ => Err(format!("@gpu: unsupported cast {from:?} -> {to:?}")),
        }
    }

    fn infer_ty(&self, e: &Expr, ctx: &GpuCtx) -> Result<NativeTy, String> {
        match e {
            Expr::Int(_) => Ok(NativeTy::I32),
            Expr::Float(_) => Ok(NativeTy::F32),
            Expr::Bool(_) => Ok(NativeTy::Bool),
            Expr::Ident(n) => ctx
                .locals
                .get(n)
                .map(|(_, t)| t.clone())
                .ok_or_else(|| format!("@gpu: unknown variable '{n}'")),
            Expr::Cast { ty, .. } => NativeTy::from_ast(ty, &self.cabi),
            Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_) => {
                if let Some(acc) = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)? {
                    Ok(NativeTy::from_ctype(&acc.ty))
                } else {
                    Ok(NativeTy::I32)
                }
            }
            Expr::InlineAsm {
                constraints,
                has_output,
                ..
            } => {
                if !*has_output {
                    Ok(NativeTy::Void)
                } else {
                    Ok(Self::asm_ret_ty(constraints))
                }
            }
            Expr::Method { obj, name, args } => {
                if let Expr::Ident(m) = &**obj {
                    if m == "gpu" {
                        return Ok(match name.as_str() {
                            "sync_threads" | "sync_warp" => NativeTy::Void,
                            "shared_f32" | "dynamic_shared_f32" => {
                                NativeTy::Ptr(Some(Box::new(NativeTy::F32)))
                            }
                            "shared_i32" | "dynamic_shared_i32" => {
                                NativeTy::Ptr(Some(Box::new(NativeTy::I32)))
                            }
                            "shared_f64" | "dynamic_shared_f64" => {
                                NativeTy::Ptr(Some(Box::new(NativeTy::F64)))
                            }
                            "shared_f16" | "dynamic_shared_f16" => {
                                NativeTy::Ptr(Some(Box::new(NativeTy::F16)))
                            }
                            "shared_bf16" | "dynamic_shared_bf16" => {
                                NativeTy::Ptr(Some(Box::new(NativeTy::Bf16)))
                            }
                            "dynamic_shared_u8" => {
                                NativeTy::Ptr(Some(Box::new(NativeTy::U8)))
                            }
                            "shfl_down_f32" | "shfl_xor_f32" | "atomic_add_f32" => NativeTy::F32,
                            _ => NativeTy::I32,
                        });
                    }
                    if m == "math" {
                        if let Some(a0) = args.first() {
                            if matches!(self.infer_ty(a0, ctx), Ok(NativeTy::F64)) {
                                return Ok(NativeTy::F64);
                            }
                        }
                        return Ok(NativeTy::F32);
                    }
                }
                Ok(NativeTy::F32)
            }
            Expr::Binary { op, lhs, rhs } => {
                if matches!(
                    op,
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                        | BinOp::And | BinOp::Or
                ) {
                    return Ok(NativeTy::Bool);
                }
                let a = self.infer_ty(lhs, ctx)?;
                let b = self.infer_ty(rhs, ctx)?;
                if matches!(a, NativeTy::F64) || matches!(b, NativeTy::F64) {
                    Ok(NativeTy::F64)
                } else if matches!(a, NativeTy::F32)
                    || matches!(b, NativeTy::F32)
                    || (matches!(a, NativeTy::F16) && matches!(b, NativeTy::Bf16))
                    || (matches!(a, NativeTy::Bf16) && matches!(b, NativeTy::F16))
                {
                    Ok(NativeTy::F32)
                } else if matches!(a, NativeTy::F16) || matches!(b, NativeTy::F16) {
                    Ok(NativeTy::F16)
                } else if matches!(a, NativeTy::Bf16) || matches!(b, NativeTy::Bf16) {
                    Ok(NativeTy::Bf16)
                } else if matches!(a, NativeTy::I64 | NativeTy::U64)
                    || matches!(b, NativeTy::I64 | NativeTy::U64)
                {
                    if matches!(a, NativeTy::U64) || matches!(b, NativeTy::U64) {
                        Ok(NativeTy::U64)
                    } else {
                        Ok(NativeTy::I64)
                    }
                } else if matches!(a, NativeTy::U32) || matches!(b, NativeTy::U32) {
                    Ok(NativeTy::U32)
                } else {
                    Ok(NativeTy::I32)
                }
            }
            Expr::IfElse { then, .. } => self.infer_ty(then, ctx),
            _ => Ok(NativeTy::I32),
        }
    }

    fn gen_stmt(
        &mut self,
        s: &Stmt,
        ctx: &mut GpuCtx,
        out: &mut String,
        terminated: &mut bool,
    ) -> Result<(), String> {
        match s {
            Stmt::SrcLine(_) => Ok(()),
            Stmt::Let { name, ty, value, .. } => {
                let nty = if matches!(ty, Type::Unknown) {
                    self.infer_ty(value, ctx)?
                } else {
                    NativeTy::from_ast(ty, &self.cabi)?
                };
                let slot = self.slot(name, &nty, ctx, out);
                let (rv, rty) = self.gen_expr(value, Some(&nty), ctx, out)?;
                let cv = self.coerce(&rv, &rty, &nty, out)?;
                let align = nty.align(&self.cabi);
                let _ = writeln!(out, "  store {} {cv}, ptr {slot}, align {align}", nty.llty());
                if !matches!(ty, Type::Unknown) {
                    ctx.var_types.insert(name.clone(), ty.clone());
                } else {
                    ctx.var_types.insert(name.clone(), nty.to_ast());
                }
                Ok(())
            }
            Stmt::Assign { target, value } => {
                if let Expr::Ident(n) = target {
                    let (slot, nty) = ctx
                        .locals
                        .get(n)
                        .cloned()
                        .ok_or_else(|| format!("@gpu: undefined variable '{n}'"))?;
                    let (rv, rty) = self.gen_expr(value, Some(&nty), ctx, out)?;
                    let cv = self.coerce(&rv, &rty, &nty, out)?;
                    let align = nty.align(&self.cabi);
                    let _ = writeln!(out, "  store {} {cv}, ptr {slot}, align {align}", nty.llty());
                    return Ok(());
                }
                if let Some(acc) = crate::cabi::resolve_access(target, &self.cabi, &ctx.var_types)? {
                    return self.gen_store(&acc, value, ctx, out);
                }
                Err("@gpu: invalid assignment target".into())
            }
            Stmt::DerefAssign { ptr, value } => {
                let d = Expr::Deref(Box::new(ptr.clone()));
                if let Some(acc) = crate::cabi::resolve_access(&d, &self.cabi, &ctx.var_types)? {
                    return self.gen_store(&acc, value, ctx, out);
                }
                Err("@gpu: deref assignment requires *T".into())
            }
            Stmt::ExprStmt(e) => {
                let _ = self.gen_expr(e, None, ctx, out)?;
                Ok(())
            }
            Stmt::Return(None) => {
                out.push_str("  ret void\n");
                *terminated = true;
                Ok(())
            }
            Stmt::Return(Some(_)) => Err("@gpu kernels cannot return a value".into()),
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                let mut branches: Vec<(&Expr, &Vec<Stmt>)> = vec![(cond, then)];
                for (c, b) in elifs {
                    branches.push((c, b));
                }
                let end = self.label("g.ifend");
                let mut all_term = true;
                for (i, (c, b)) in branches.iter().enumerate() {
                    let (cv, ct) = self.gen_expr(c, Some(&NativeTy::Bool), ctx, out)?;
                    let cond1 = self.coerce(&cv, &ct, &NativeTy::Bool, out)?;
                    let t_lbl = self.label("g.then");
                    let n_lbl = self.label("g.else");
                    let _ = writeln!(out, "  br i1 {cond1}, label %{t_lbl}, label %{n_lbl}");
                    let _ = writeln!(out, "{t_lbl}:");
                    let mut tt = false;
                    for st in *b {
                        self.gen_stmt(st, ctx, out, &mut tt)?;
                        if tt {
                            break;
                        }
                    }
                    if !tt {
                        let _ = writeln!(out, "  br label %{end}");
                        all_term = false;
                    }
                    let _ = writeln!(out, "{n_lbl}:");
                    if i + 1 == branches.len() {
                        if let Some(eb) = els {
                            let mut et = false;
                            for st in eb {
                                self.gen_stmt(st, ctx, out, &mut et)?;
                                if et {
                                    break;
                                }
                            }
                            if !et {
                                let _ = writeln!(out, "  br label %{end}");
                                all_term = false;
                            }
                        } else {
                            let _ = writeln!(out, "  br label %{end}");
                            all_term = false;
                        }
                    }
                }
                if !all_term {
                    let _ = writeln!(out, "{end}:");
                } else {
                    *terminated = true;
                }
                Ok(())
            }
            Stmt::While { cond, body } => {
                let head = self.label("g.whead");
                let bl = self.label("g.wbody");
                let end = self.label("g.wend");
                let _ = writeln!(out, "  br label %{head}");
                let _ = writeln!(out, "{head}:");
                let (cv, ct) = self.gen_expr(cond, Some(&NativeTy::Bool), ctx, out)?;
                let c1 = self.coerce(&cv, &ct, &NativeTy::Bool, out)?;
                let _ = writeln!(out, "  br i1 {c1}, label %{bl}, label %{end}");
                let _ = writeln!(out, "{bl}:");
                ctx.loops.push((head.clone(), end.clone()));
                let mut bt = false;
                for st in body {
                    self.gen_stmt(st, ctx, out, &mut bt)?;
                    if bt {
                        break;
                    }
                }
                ctx.loops.pop();
                if !bt {
                    let _ = writeln!(out, "  br label %{head}");
                }
                let _ = writeln!(out, "{end}:");
                Ok(())
            }
            Stmt::For { var, iter, body } => {
                let Expr::Range { lo, hi } = iter else {
                    return Err("@gpu: `for` requires `lo..hi` range".into());
                };
                let (lv, lt) = self.gen_expr(lo, None, ctx, out)?;
                let (hv, ht) = self.gen_expr(hi, Some(&lt), ctx, out)?;
                let l_ty = if matches!(lt, NativeTy::I64 | NativeTy::U64)
                    || matches!(ht, NativeTy::I64 | NativeTy::U64)
                {
                    NativeTy::I64
                } else {
                    NativeTy::I32
                };
                let lc = self.coerce(&lv, &lt, &l_ty, out)?;
                let hc = self.coerce(&hv, &ht, &l_ty, out)?;
                let cslot = self.vreg();
                let lslot = self.vreg();
                let llty = l_ty.llty();
                let align = l_ty.align(&self.cabi);
                let _ = writeln!(out, "  {cslot} = alloca {llty}, align {align}");
                let _ = writeln!(out, "  store {llty} {lc}, ptr {cslot}, align {align}");
                let _ = writeln!(out, "  {lslot} = alloca {llty}, align {align}");
                let _ = writeln!(out, "  store {llty} {hc}, ptr {lslot}, align {align}");
                let vslot = self.slot(var, &l_ty, ctx, out);
                ctx.var_types.insert(var.clone(), l_ty.to_ast());

                let top = self.label("g.ftop");
                let bl = self.label("g.fbody");
                let cont = self.label("g.fcont");
                let end = self.label("g.fend");
                let _ = writeln!(out, "  br label %{top}");
                let _ = writeln!(out, "{top}:");
                let cur = self.vreg();
                let lim = self.vreg();
                let cmp = self.vreg();
                let _ = writeln!(out, "  {cur} = load {llty}, ptr {cslot}, align {align}");
                let _ = writeln!(out, "  {lim} = load {llty}, ptr {lslot}, align {align}");
                let _ = writeln!(out, "  {cmp} = icmp slt {llty} {cur}, {lim}");
                let _ = writeln!(out, "  br i1 {cmp}, label %{bl}, label %{end}");
                let _ = writeln!(out, "{bl}:");
                let _ = writeln!(out, "  store {llty} {cur}, ptr {vslot}, align {align}");
                ctx.loops.push((cont.clone(), end.clone()));
                let mut bt = false;
                for st in body {
                    self.gen_stmt(st, ctx, out, &mut bt)?;
                    if bt {
                        break;
                    }
                }
                ctx.loops.pop();
                if !bt {
                    let _ = writeln!(out, "  br label %{cont}");
                }
                let _ = writeln!(out, "{cont}:");
                let cur2 = self.vreg();
                let nxt = self.vreg();
                let _ = writeln!(out, "  {cur2} = load {llty}, ptr {cslot}, align {align}");
                let _ = writeln!(out, "  {nxt} = add nsw {llty} {cur2}, 1");
                let _ = writeln!(out, "  store {llty} {nxt}, ptr {cslot}, align {align}");
                let _ = writeln!(out, "  br label %{top}");
                let _ = writeln!(out, "{end}:");
                Ok(())
            }
            Stmt::Break => {
                let (_, end) = ctx
                    .loops
                    .last()
                    .ok_or_else(|| "@gpu: `break` outside loop".to_string())?
                    .clone();
                let _ = writeln!(out, "  br label %{end}");
                *terminated = true;
                Ok(())
            }
            Stmt::Continue => {
                let (cont, _) = ctx
                    .loops
                    .last()
                    .ok_or_else(|| "@gpu: `continue` outside loop".to_string())?
                    .clone();
                let _ = writeln!(out, "  br label %{cont}");
                *terminated = true;
                Ok(())
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                for st in body {
                    self.gen_stmt(st, ctx, out, terminated)?;
                    if *terminated {
                        break;
                    }
                }
                Ok(())
            }
            _ => Err("@gpu: unsupported statement inside GPU kernel".into()),
        }
    }

    fn gen_addr(&mut self, acc: &crate::cabi::ResolvedCAccess, ctx: &mut GpuCtx, out: &mut String) -> Result<String, String> {
        let (bv, bt) = self.gen_expr(&acc.base, Some(&NativeTy::Ptr(None)), ctx, out)?;
        let mut p = self.coerce(&bv, &bt, &NativeTy::Ptr(None), out)?;
        for (idx_e, stride) in &acc.dyn_terms {
            let (iv, it) = self.gen_expr(idx_e, Some(&NativeTy::I64), ctx, out)?;
            let i64v = self.coerce(&iv, &it, &NativeTy::I64, out)?;
            let off = if *stride == 1 {
                i64v
            } else {
                let s = self.vreg();
                let _ = writeln!(out, "  {s} = mul i64 {i64v}, {}", *stride as i64);
                s
            };
            let nx = self.vreg();
            let _ = writeln!(out, "  {nx} = getelementptr inbounds i8, ptr {p}, i64 {off}");
            p = nx;
        }
        if acc.const_offset != 0 {
            let nx = self.vreg();
            let _ = writeln!(out, "  {nx} = getelementptr inbounds i8, ptr {p}, i64 {}", acc.const_offset);
            p = nx;
        }
        Ok(p)
    }

    fn gen_load(&mut self, acc: &crate::cabi::ResolvedCAccess, ctx: &mut GpuCtx, out: &mut String) -> Result<(String, NativeTy), String> {
        let nty = NativeTy::from_ctype(&acc.ty);
        let a = self.gen_addr(acc, ctx, out)?;
        let vol = if acc.is_volatile { " volatile" } else { "" };
        let align = acc.align.max(1);
        let r = self.vreg();
        let ll = if matches!(nty, NativeTy::Bool) { "i8" } else { nty.llty() };
        let _ = writeln!(out, "  {r} = load{vol} {ll}, ptr {a}, align {align}");
        if matches!(nty, NativeTy::Bool) {
            let b = self.vreg();
            let _ = writeln!(out, "  {b} = icmp ne i8 {r}, 0");
            return Ok((b, NativeTy::Bool));
        }
        Ok((r, nty))
    }

    fn gen_store(&mut self, acc: &crate::cabi::ResolvedCAccess, val: &Expr, ctx: &mut GpuCtx, out: &mut String) -> Result<(), String> {
        let nty = NativeTy::from_ctype(&acc.ty);
        let (rv, rt) = self.gen_expr(val, Some(&nty), ctx, out)?;
        let cv = self.coerce(&rv, &rt, &nty, out)?;
        let a = self.gen_addr(acc, ctx, out)?;
        let vol = if acc.is_volatile { " volatile" } else { "" };
        let align = acc.align.max(1);
        if matches!(nty, NativeTy::Bool) {
            let b8 = self.vreg();
            let _ = writeln!(out, "  {b8} = zext i1 {cv} to i8");
            let _ = writeln!(out, "  store{vol} i8 {b8}, ptr {a}, align {align}");
        } else {
            let _ = writeln!(out, "  store{vol} {} {cv}, ptr {a}, align {align}", nty.llty());
        }
        Ok(())
    }

    fn gen_expr(
        &mut self,
        e: &Expr,
        hint: Option<&NativeTy>,
        ctx: &mut GpuCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match e {
            Expr::Int(n) => {
                let ty = match hint {
                    Some(t) if t.is_int() => t.clone(),
                    _ => NativeTy::I32,
                };
                Ok((n.to_string(), ty))
            }
            Expr::Float(f) => {
                let ty = match hint {
                    Some(NativeTy::F64) => NativeTy::F64,
                    Some(NativeTy::F16) => NativeTy::F16,
                    Some(NativeTy::Bf16) => NativeTy::Bf16,
                    _ => NativeTy::F32,
                };
                match ty {
                    NativeTy::F16 => {
                        let bits = ((*f as f32) as f64).to_bits();
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = fptrunc float 0x{bits:016X} to half");
                        Ok((r, NativeTy::F16))
                    }
                    NativeTy::Bf16 => {
                        let bits = ((*f as f32) as f64).to_bits();
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = fptrunc float 0x{bits:016X} to bfloat");
                        Ok((r, NativeTy::Bf16))
                    }
                    NativeTy::F32 => {
                        let bits = ((*f as f32) as f64).to_bits();
                        Ok((format!("0x{bits:016X}"), NativeTy::F32))
                    }
                    _ => Ok((format!("0x{:016X}", f.to_bits()), NativeTy::F64)),
                }
            }
            Expr::Bool(b) => Ok((if *b { "1" } else { "0" }.into(), NativeTy::Bool)),
            Expr::Ident(n) => {
                let (slot, nty) = ctx
                    .locals
                    .get(n)
                    .cloned()
                    .ok_or_else(|| format!("@gpu: unknown identifier '{n}'"))?;
                let align = nty.align(&self.cabi);
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load {}, ptr {slot}, align {align}", nty.llty());
                Ok((r, nty))
            }
            Expr::Cast { expr, ty } => {
                let to = NativeTy::from_ast(ty, &self.cabi)?;
                let (v, f) = self.gen_expr(expr, Some(&to), ctx, out)?;
                let cv = self.coerce(&v, &f, &to, out)?;
                Ok((cv, to))
            }
            Expr::Deref(_) | Expr::Field { .. } | Expr::Index { .. } => {
                let acc = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)?
                    .ok_or_else(|| "@gpu: memory access requires typed *T pointer".to_string())?;
                self.gen_load(&acc, ctx, out)
            }
            Expr::Unary { op, expr } => {
                let (v, ty) = self.gen_expr(expr, hint, ctx, out)?;
                let r = self.vreg();
                match op {
                    UnOp::Neg => {
                        if ty.is_float() {
                            let fm = if ctx.fastmath { " fast" } else { "" };
                            let _ = writeln!(out, "  {r} = fneg{fm} {} {v}", ty.llty());
                        } else {
                            let _ = writeln!(out, "  {r} = sub {} 0, {v}", ty.llty());
                        }
                        Ok((r, ty))
                    }
                    UnOp::BitNot => {
                        let _ = writeln!(out, "  {r} = xor {} {v}, -1", ty.llty());
                        Ok((r, ty))
                    }
                    UnOp::Not => {
                        let b = self.coerce(&v, &ty, &NativeTy::Bool, out)?;
                        let _ = writeln!(out, "  {r} = xor i1 {b}, true");
                        Ok((r, NativeTy::Bool))
                    }
                }
            }
            Expr::Binary { op, lhs, rhs } => {
                if matches!(op, BinOp::And | BinOp::Or) {
                    let slot = self.vreg();
                    let rhs_bb = self.label("g.sc.rhs");
                    let short_bb = self.label("g.sc.short");
                    let end_bb = self.label("g.sc.end");
                    let _ = writeln!(out, "  {slot} = alloca i1, align 1");
                    let (a, at) = self.gen_expr(lhs, Some(&NativeTy::Bool), ctx, out)?;
                    let a1 = self.coerce(&a, &at, &NativeTy::Bool, out)?;
                    if *op == BinOp::And {
                        let _ = writeln!(out, "  br i1 {a1}, label %{rhs_bb}, label %{short_bb}");
                    } else {
                        let _ = writeln!(out, "  br i1 {a1}, label %{short_bb}, label %{rhs_bb}");
                    }
                    let _ = writeln!(out, "{short_bb}:");
                    let sv = if *op == BinOp::And { "0" } else { "1" };
                    let _ = writeln!(out, "  store i1 {sv}, ptr {slot}, align 1");
                    let _ = writeln!(out, "  br label %{end_bb}");
                    let _ = writeln!(out, "{rhs_bb}:");
                    let (b, bt) = self.gen_expr(rhs, Some(&NativeTy::Bool), ctx, out)?;
                    let b1 = self.coerce(&b, &bt, &NativeTy::Bool, out)?;
                    let _ = writeln!(out, "  store i1 {b1}, ptr {slot}, align 1");
                    let _ = writeln!(out, "  br label %{end_bb}");
                    let _ = writeln!(out, "{end_bb}:");
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = load i1, ptr {slot}, align 1");
                    return Ok((r, NativeTy::Bool));
                }
                let wt = self.infer_ty(e, ctx)?;
                let (la, lt) = self.gen_expr(lhs, if wt == NativeTy::Bool { None } else { Some(&wt) }, ctx, out)?;
                let (rb, rt) = self.gen_expr(rhs, Some(&lt), ctx, out)?;
                let op_ty = if wt == NativeTy::Bool {
                    if lt.is_float() || rt.is_float() {
                        if matches!(lt, NativeTy::F64) || matches!(rt, NativeTy::F64) {
                            NativeTy::F64
                        } else if matches!(lt, NativeTy::F32)
                            || matches!(rt, NativeTy::F32)
                            || (matches!(lt, NativeTy::F16) && matches!(rt, NativeTy::Bf16))
                            || (matches!(lt, NativeTy::Bf16) && matches!(rt, NativeTy::F16))
                        {
                            NativeTy::F32
                        } else if matches!(lt, NativeTy::F16) || matches!(rt, NativeTy::F16) {
                            NativeTy::F16
                        } else {
                            NativeTy::Bf16
                        }
                    } else if matches!(lt, NativeTy::I64 | NativeTy::U64)
                        || matches!(rt, NativeTy::I64 | NativeTy::U64)
                    {
                        if matches!(lt, NativeTy::U64) || matches!(rt, NativeTy::U64) { NativeTy::U64 } else { NativeTy::I64 }
                    } else if matches!(lt, NativeTy::U32) || matches!(rt, NativeTy::U32) {
                        NativeTy::U32
                    } else {
                        NativeTy::I32
                    }
                } else {
                    wt
                };
                let a = self.coerce(&la, &lt, &op_ty, out)?;
                let b = self.coerce(&rb, &rt, &op_ty, out)?;
                let r = self.vreg();
                if matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
                    if op_ty.is_float() {
                        let cc = match op {
                            BinOp::Eq => "oeq",
                            BinOp::Ne => "une",
                            BinOp::Lt => "olt",
                            BinOp::Le => "ole",
                            BinOp::Gt => "ogt",
                            _ => "oge",
                        };
                        let _ = writeln!(out, "  {r} = fcmp {cc} {} {a}, {b}", op_ty.llty());
                    } else {
                        let uns = op_ty.is_unsigned();
                        let cc = match op {
                            BinOp::Eq => "eq",
                            BinOp::Ne => "ne",
                            BinOp::Lt => if uns { "ult" } else { "slt" },
                            BinOp::Le => if uns { "ule" } else { "sle" },
                            BinOp::Gt => if uns { "ugt" } else { "sgt" },
                            _ => if uns { "uge" } else { "sge" },
                        };
                        let _ = writeln!(out, "  {r} = icmp {cc} {} {a}, {b}", op_ty.llty());
                    }
                    return Ok((r, NativeTy::Bool));
                }
                if op_ty.is_float() {
                    let fm = if ctx.fastmath { " fast" } else { "" };
                    let inst = match op {
                        BinOp::Add => "fadd",
                        BinOp::Sub => "fsub",
                        BinOp::Mul => "fmul",
                        BinOp::Div => "fdiv",
                        _ => return Err(format!("@gpu: unsupported float op {op:?}")),
                    };
                    let _ = writeln!(out, "  {r} = {inst}{fm} {} {a}, {b}", op_ty.llty());
                    return Ok((r, op_ty));
                }
                let inst = match op {
                    BinOp::Add => "add",
                    BinOp::Sub => "sub",
                    BinOp::Mul => "mul",
                    BinOp::Div => if op_ty.is_unsigned() { "udiv" } else { "sdiv" },
                    BinOp::Mod => if op_ty.is_unsigned() { "urem" } else { "srem" },
                    BinOp::BitAnd => "and",
                    BinOp::BitOr => "or",
                    BinOp::BitXor => "xor",
                    BinOp::Shl => "shl",
                    BinOp::Shr => if op_ty.is_unsigned() { "lshr" } else { "ashr" },
                    _ => return Err(format!("@gpu: unsupported int op {op:?}")),
                };
                let _ = writeln!(out, "  {r} = {inst} {} {a}, {b}", op_ty.llty());
                Ok((r, op_ty))
            }
            Expr::IfElse { cond, then, els } => {
                let ty = match hint {
                    Some(t) if !matches!(t, NativeTy::Void) => t.clone(),
                    _ => self.infer_ty(then, ctx)?,
                };
                let slot = self.vreg();
                let align = ty.align(&self.cabi);
                let _ = writeln!(out, "  {slot} = alloca {}, align {align}", ty.llty());
                let (cv, cty) = self.gen_expr(cond, Some(&NativeTy::Bool), ctx, out)?;
                let c1 = self.coerce(&cv, &cty, &NativeTy::Bool, out)?;
                let tl = self.label("g.ie.then");
                let fl = self.label("g.ie.else");
                let el = self.label("g.ie.end");
                let _ = writeln!(out, "  br i1 {c1}, label %{tl}, label %{fl}");
                let _ = writeln!(out, "{tl}:");
                let (tv, t_ty) = self.gen_expr(then, Some(&ty), ctx, out)?;
                let tc = self.coerce(&tv, &t_ty, &ty, out)?;
                let _ = writeln!(out, "  store {} {tc}, ptr {slot}, align {align}", ty.llty());
                let _ = writeln!(out, "  br label %{el}");
                let _ = writeln!(out, "{fl}:");
                let (ev, e_ty) = self.gen_expr(els, Some(&ty), ctx, out)?;
                let ec = self.coerce(&ev, &e_ty, &ty, out)?;
                let _ = writeln!(out, "  store {} {ec}, ptr {slot}, align {align}", ty.llty());
                let _ = writeln!(out, "  br label %{el}");
                let _ = writeln!(out, "{el}:");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load {}, ptr {slot}, align {align}", ty.llty());
                Ok((r, ty))
            }
            Expr::InlineAsm {
                template,
                constraints,
                inputs,
                has_output,
            } => {
                let mut arg_strs = Vec::with_capacity(inputs.len());
                for a in inputs {
                    let (v, ty) = self.gen_expr(a, None, ctx, out)?;
                    arg_strs.push(format!("{} {v}", ty.llty()));
                }
                if *has_output {
                    let ret_ty = Self::asm_ret_ty(constraints);
                    let r = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {r} = call {} asm sideeffect \"{template}\", \"{constraints}\"({})",
                        ret_ty.llty(),
                        arg_strs.join(", ")
                    );
                    Ok((r, ret_ty))
                } else {
                    let _ = writeln!(
                        out,
                        "  call void asm sideeffect \"{template}\", \"{constraints}\"({})",
                        arg_strs.join(", ")
                    );
                    Ok(("0".into(), NativeTy::Void))
                }
            }
            Expr::Method { obj, name, args } => {
                if let Expr::Ident(m) = &**obj {
                    if m == "gpu" {
                        return self.gen_gpu_intrinsic(name, args, ctx, out);
                    }
                    if m == "math" {
                        return self.gen_gpu_math(name, args, hint, ctx, out);
                    }
                }
                Err("@gpu: only gpu.* and math.* intrinsics supported inside GPU kernels".into())
            }
            _ => Err("@gpu: unsupported expression inside GPU kernel".into()),
        }
    }

    fn gen_gpu_intrinsic(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut GpuCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        if name == "sync_threads" {
            self.need("llvm.nvvm.barrier0", "void @llvm.nvvm.barrier0()");
            out.push_str("  call void @llvm.nvvm.barrier0()\n");
            return Ok(("0".into(), NativeTy::Void));
        }
        if let Some(elem_ty) = match name {
            "dynamic_shared_f32" => Some(NativeTy::F32),
            "dynamic_shared_i32" => Some(NativeTy::I32),
            "dynamic_shared_f64" => Some(NativeTy::F64),
            "dynamic_shared_f16" => Some(NativeTy::F16),
            "dynamic_shared_bf16" => Some(NativeTy::Bf16),
            "dynamic_shared_u8" => Some(NativeTy::U8),
            _ => None,
        } {
            if !args.is_empty() {
                return Err(format!("@gpu: gpu.{name}() expects 0 arguments"));
            }
            if !self.has_dyn_shared {
                self.has_dyn_shared = true;
                let _ = writeln!(
                    self.shared_globals,
                    "@__lumen_dyn_shm = external addrspace(3) global [0 x i8], align 16"
                );
            }
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = addrspacecast ptr addrspace(3) @__lumen_dyn_shm to ptr"
            );
            return Ok((r, NativeTy::Ptr(Some(Box::new(elem_ty)))));
        }
        if let Some(elem_ty) = match name {
            "shared_f32" => Some(NativeTy::F32),
            "shared_i32" => Some(NativeTy::I32),
            "shared_f64" => Some(NativeTy::F64),
            "shared_f16" => Some(NativeTy::F16),
            "shared_bf16" => Some(NativeTy::Bf16),
            _ => None,
        } {
            if args.len() != 1 {
                return Err(format!("@gpu: gpu.{name} expects 1 constant size arg"));
            }
            let Expr::Int(n) = args[0] else {
                return Err(format!("@gpu: gpu.{name}(N) requires constant integer length"));
            };
            if n <= 0 {
                return Err(format!("@gpu: gpu.{name}(N) requires N > 0"));
            }
            self.shared_seq += 1;
            let sym = format!("__lumen_shm_{}", self.shared_seq);
            let llty = elem_ty.llty();
            let _ = writeln!(
                self.shared_globals,
                "@{sym} = internal addrspace(3) global [{n} x {llty}] undef, align 16"
            );
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = addrspacecast ptr addrspace(3) @{sym} to ptr"
            );
            return Ok((r, NativeTy::Ptr(Some(Box::new(elem_ty)))));
        }
        if name == "sync_warp" {
            if args.len() != 1 {
                return Err("@gpu: gpu.sync_warp(mask) expects 1 arg".into());
            }
            let (m, mt) = self.gen_expr(&args[0], Some(&NativeTy::I32), ctx, out)?;
            let m32 = self.coerce(&m, &mt, &NativeTy::I32, out)?;
            out.push_str(&format!(
                "  call void asm sideeffect \"bar.warp.sync $0;\", \"r\"(i32 {m32})\n"
            ));
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "shfl_down_f32" || name == "shfl_xor_f32" {
            if args.len() != 3 {
                return Err(format!("@gpu: gpu.{name}(mask, val, lane_or_delta) expects 3 args"));
            }
            let (m, mt) = self.gen_expr(&args[0], Some(&NativeTy::I32), ctx, out)?;
            let m32 = self.coerce(&m, &mt, &NativeTy::I32, out)?;
            let (v, vt) = self.gen_expr(&args[1], Some(&NativeTy::F32), ctx, out)?;
            let vf = self.coerce(&v, &vt, &NativeTy::F32, out)?;
            let (d, dt) = self.gen_expr(&args[2], Some(&NativeTy::I32), ctx, out)?;
            let d32 = self.coerce(&d, &dt, &NativeTy::I32, out)?;
            let r = self.vreg();
            let op = if name == "shfl_down_f32" { "down" } else { "bfly" };
            let _ = writeln!(
                out,
                "  {r} = call float asm sideeffect \"shfl.sync.{op}.b32 $0, $1, $2, 31, $3;\", \"=f,f,r,r\"(float {vf}, i32 {d32}, i32 {m32})"
            );
            return Ok((r, NativeTy::F32));
        }
        if name == "atomic_add_f32" || name == "atomic_add_i32" {
            if args.len() != 2 {
                return Err(format!("@gpu: gpu.{name}(ptr, val) expects 2 args"));
            }
            let elem = if name == "atomic_add_f32" {
                NativeTy::F32
            } else {
                NativeTy::I32
            };
            let (p, pt) = self.gen_expr(&args[0], None, ctx, out)?;
            let ptr = self.coerce(&p, &pt, &NativeTy::Ptr(Some(Box::new(elem.clone()))), out)?;
            let (v, vt) = self.gen_expr(&args[1], Some(&elem), ctx, out)?;
            let cv = self.coerce(&v, &vt, &elem, out)?;
            let r = self.vreg();
            let op = if elem == NativeTy::F32 { "fadd" } else { "add" };
            let _ = writeln!(
                out,
                "  {r} = atomicrmw {op} ptr {ptr}, {} {cv} monotonic",
                elem.llty()
            );
            return Ok((r, elem));
        }
        let sreg = match name {
            "thread_x" => "llvm.nvvm.read.ptx.sreg.tid.x",
            "thread_y" => "llvm.nvvm.read.ptx.sreg.tid.y",
            "thread_z" => "llvm.nvvm.read.ptx.sreg.tid.z",
            "block_x" => "llvm.nvvm.read.ptx.sreg.ctaid.x",
            "block_y" => "llvm.nvvm.read.ptx.sreg.ctaid.y",
            "block_z" => "llvm.nvvm.read.ptx.sreg.ctaid.z",
            "block_dim_x" => "llvm.nvvm.read.ptx.sreg.ntid.x",
            "block_dim_y" => "llvm.nvvm.read.ptx.sreg.ntid.y",
            "block_dim_z" => "llvm.nvvm.read.ptx.sreg.ntid.z",
            "grid_dim_x" => "llvm.nvvm.read.ptx.sreg.nctaid.x",
            "grid_dim_y" => "llvm.nvvm.read.ptx.sreg.nctaid.y",
            "grid_dim_z" => "llvm.nvvm.read.ptx.sreg.nctaid.z",
            "lane_id" => "llvm.nvvm.read.ptx.sreg.laneid",
            "warp_size" => "llvm.nvvm.read.ptx.sreg.warpsize",
            _ => return Err(format!("@gpu: unknown intrinsic gpu.{name}")),
        };
        self.need(sreg, &format!("i32 @{sreg}() readnone"));
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = call i32 @{sreg}()");
        Ok((r, NativeTy::I32))
    }

    fn asm_ret_ty(constraints: &str) -> NativeTy {
        let first = constraints.split(',').next().unwrap_or("").trim();
        if first.starts_with("=f") {
            NativeTy::F32
        } else if first.starts_with("=d") {
            NativeTy::F64
        } else if first.starts_with("=h") {
            NativeTy::U16
        } else if first.starts_with("=l") {
            NativeTy::I64
        } else {
            NativeTy::I32
        }
    }

    fn gen_gpu_math(
        &mut self,
        name: &str,
        args: &[Expr],
        hint: Option<&NativeTy>,
        ctx: &mut GpuCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        let arg0_f64 = args
            .first()
            .is_some_and(|a| matches!(self.infer_ty(a, ctx), Ok(NativeTy::F64)));
        let is_f64 = matches!(hint, Some(NativeTy::F64)) || arg0_f64;
        let ty = if is_f64 { NativeTy::F64 } else { NativeTy::F32 };
        let ll = ty.llty();
        let suf = if is_f64 { "f64" } else { "f32" };
        let fm = if ctx.fastmath { " fast" } else { "" };
        match name {
            "fma" if args.len() == 3 => {
                let (a, at) = self.gen_expr(&args[0], Some(&ty), ctx, out)?;
                let (b, bt) = self.gen_expr(&args[1], Some(&ty), ctx, out)?;
                let (c, ct) = self.gen_expr(&args[2], Some(&ty), ctx, out)?;
                let ac = self.coerce(&a, &at, &ty, out)?;
                let bc = self.coerce(&b, &bt, &ty, out)?;
                let cc = self.coerce(&c, &ct, &ty, out)?;
                let sym = format!("llvm.fma.{suf}");
                self.need(&sym, &format!("{ll} @{sym}({ll}, {ll}, {ll})"));
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call{fm} {ll} @{sym}({ll} {ac}, {ll} {bc}, {ll} {cc})");
                Ok((r, ty))
            }
            "min" | "max" if args.len() == 2 => {
                let (a, at) = self.gen_expr(&args[0], Some(&ty), ctx, out)?;
                let (b, bt) = self.gen_expr(&args[1], Some(&ty), ctx, out)?;
                let ac = self.coerce(&a, &at, &ty, out)?;
                let bc = self.coerce(&b, &bt, &ty, out)?;
                let op = if name == "min" { "minnum" } else { "maxnum" };
                let sym = format!("llvm.{op}.{suf}");
                self.need(&sym, &format!("{ll} @{sym}({ll}, {ll})"));
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call{fm} {ll} @{sym}({ll} {ac}, {ll} {bc})");
                Ok((r, ty))
            }
            "rsqrt" if args.len() == 1 => {
                let (a, at) = self.gen_expr(&args[0], Some(&ty), ctx, out)?;
                let ac = self.coerce(&a, &at, &ty, out)?;
                if !is_f64 {
                    let r = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {r} = call float asm \"rsqrt.approx.f32 $0, $1;\", \"=f,f\"(float {ac})"
                    );
                    Ok((r, NativeTy::F32))
                } else {
                    self.need("llvm.sqrt.f64", "double @llvm.sqrt.f64(double)");
                    let s = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {s} = call{fm} double @llvm.sqrt.f64(double {ac})");
                    let _ = writeln!(out, "  {r} = fdiv{fm} double 1.0, {s}");
                    Ok((r, NativeTy::F64))
                }
            }
            "pow" if args.len() == 2 => {
                let (a, at) = self.gen_expr(&args[0], Some(&NativeTy::F32), ctx, out)?;
                let (b, bt) = self.gen_expr(&args[1], Some(&NativeTy::F32), ctx, out)?;
                let ac = self.coerce(&a, &at, &NativeTy::F32, out)?;
                let bc = self.coerce(&b, &bt, &NativeTy::F32, out)?;
                let l2 = self.vreg();
                let prod = self.vreg();
                let e2 = self.vreg();
                let _ = writeln!(out, "  {l2} = call float asm \"lg2.approx.f32 $0, $1;\", \"=f,f\"(float {ac})");
                let _ = writeln!(out, "  {prod} = fmul{fm} float {bc}, {l2}");
                let _ = writeln!(out, "  {e2} = call float asm \"ex2.approx.f32 $0, $1;\", \"=f,f\"(float {prod})");
                if is_f64 {
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = fpext float {e2} to double");
                    Ok((r, NativeTy::F64))
                } else {
                    Ok((e2, NativeTy::F32))
                }
            }
            "tanh" if args.len() == 1 => {
                let (a, at) = self.gen_expr(&args[0], Some(&NativeTy::F32), ctx, out)?;
                let ac = self.coerce(&a, &at, &NativeTy::F32, out)?;
                self.need("llvm.fabs.f32", "float @llvm.fabs.f32(float)");
                let ax = self.vreg();
                let sc = self.vreg();
                let ex = self.vreg();
                let num = self.vreg();
                let den = self.vreg();
                let q = self.vreg();
                let is_neg = self.vreg();
                let neg_q = self.vreg();
                let res32 = self.vreg();
                let _ = writeln!(out, "  {ax} = call{fm} float @llvm.fabs.f32(float {ac})");
                let _ = writeln!(out, "  {sc} = fmul{fm} float {ax}, 0xC007154760000000");
                let _ = writeln!(out, "  {ex} = call float asm \"ex2.approx.f32 $0, $1;\", \"=f,f\"(float {sc})");
                let _ = writeln!(out, "  {num} = fsub{fm} float 1.0, {ex}");
                let _ = writeln!(out, "  {den} = fadd{fm} float 1.0, {ex}");
                let _ = writeln!(out, "  {q} = fdiv{fm} float {num}, {den}");
                let _ = writeln!(out, "  {is_neg} = fcmp olt float {ac}, 0.0");
                let _ = writeln!(out, "  {neg_q} = fneg{fm} float {q}");
                let _ = writeln!(out, "  {res32} = select i1 {is_neg}, float {neg_q}, float {q}");
                if is_f64 {
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = fpext float {res32} to double");
                    Ok((r, NativeTy::F64))
                } else {
                    Ok((res32, NativeTy::F32))
                }
            }
            "sin" | "cos" | "exp" | "log" if args.len() == 1 => {
                let (a, at) = self.gen_expr(&args[0], Some(&NativeTy::F32), ctx, out)?;
                let ac = self.coerce(&a, &at, &NativeTy::F32, out)?;
                let res32 = match name {
                    "sin" => {
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = call float asm \"sin.approx.f32 $0, $1;\", \"=f,f\"(float {ac})");
                        r
                    }
                    "cos" => {
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = call float asm \"cos.approx.f32 $0, $1;\", \"=f,f\"(float {ac})");
                        r
                    }
                    "exp" => {
                        let scaled = self.vreg();
                        let r = self.vreg();
                        let _ = writeln!(out, "  {scaled} = fmul{fm} float {ac}, 0x3FF7154760000000");
                        let _ = writeln!(out, "  {r} = call float asm \"ex2.approx.f32 $0, $1;\", \"=f,f\"(float {scaled})");
                        r
                    }
                    _ => {
                        let l2 = self.vreg();
                        let r = self.vreg();
                        let _ = writeln!(out, "  {l2} = call float asm \"lg2.approx.f32 $0, $1;\", \"=f,f\"(float {ac})");
                        let _ = writeln!(out, "  {r} = fmul{fm} float {l2}, 0x3FE62E4300000000");
                        r
                    }
                };
                if is_f64 {
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = fpext float {res32} to double");
                    Ok((r, NativeTy::F64))
                } else {
                    Ok((res32, NativeTy::F32))
                }
            }
            "sqrt" | "abs" | "floor" | "ceil" if args.len() == 1 => {
                let (a, at) = self.gen_expr(&args[0], Some(&ty), ctx, out)?;
                let ac = self.coerce(&a, &at, &ty, out)?;
                let intr = match name {
                    "sqrt" => "sqrt",
                    "abs" => "fabs",
                    "floor" => "floor",
                    _ => "ceil",
                };
                let sym = format!("llvm.{intr}.{suf}");
                self.need(&sym, &format!("{ll} @{sym}({ll})"));
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call{fm} {ll} @{sym}({ll} {ac})");
                Ok((r, ty))
            }
            _ => Err(format!("@gpu: unsupported math.{name}")),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn compiles_wave_f_f16_bf16_asm_dynshm_math_to_ptx() {
        let src = concat!(
            "@gpu\n",
            "fn attn_probe(q: *f16, bf: *bf16, out: *f32, n: i32):\n",
            "    let sm = gpu.dynamic_shared_f32()\n",
            "    let sh16 = gpu.shared_f16(16)\n",
            "    let i = gpu.thread_x()\n",
            "    if i < n:\n",
            "        sh16[i] = q[i]\n",
            "        let bval: f32 = bf[i] as f32\n",
            "        let qval: f32 = sh16[i] as f32\n",
            "        let x = math.tanh(qval + bval) + math.floor(1.7) + math.ceil(1.2)\n",
            "        let y = math.pow(2.0, 3.0) * math.rsqrt(4.0)\n",
            "        let z: f32 = asm(\"rsqrt.approx.f32 $0, $1;\", \"=f,f\", x + y)\n",
            "        sm[i] = z\n",
            "        gpu.sync_threads()\n",
            "        out[i] = sm[i]\n",
            "fn main():\n",
            "    print(0)\n",
        );
        let prog = crate::parse_program(src).expect("parse");
        if crate::llvm::find_clang_for_target("nvptx64").is_some() {
            let ptx = super::compile_program_to_ptx(&prog, "sm_75")
                .expect("ptx compile")
                .expect("ptx string");
            assert!(ptx.contains("__lumen_dyn_shm"), "{ptx}");
            assert!(ptx.contains("rsqrt.approx.f32"), "{ptx}");
        } else {
            let ir = super::generate_nvptx_ir(&prog).expect("ir");
            assert!(ir.contains("half") && ir.contains("bfloat"), "{ir}");
            assert!(ir.contains("@__lumen_dyn_shm"), "{ir}");
        }
    }
}
