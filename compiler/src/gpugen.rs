//! Compiler-native GPU compute backend targeting NVIDIA NVPTX (`nvptx64-nvidia-cuda`),
//! AMD ROCm (`amdgcn-amd-amdhsa`), Vulkan compute GLSL 450, and Apple Metal MSL 3.0.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::ast::{BinOp, Expr, FnDef, Item, Program, Stmt, Type, UnOp};
use crate::cabi::CLayout;
use crate::llvm_nogc::NativeTy;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuBackend {
    Cuda,
    Rocm,
    Vulkan,
    Metal,
}

impl GpuBackend {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "cuda" | "nvptx" | "ptx" => Ok(Self::Cuda),
            "rocm" | "amd" | "amdgcn" | "hip" => Ok(Self::Rocm),
            "vulkan" | "spirv" | "glsl" => Ok(Self::Vulkan),
            "metal" | "msl" => Ok(Self::Metal),
            other => Err(format!(
                "unknown --gpu-backend '{other}' (expected cuda, rocm, vulkan, or metal)"
            )),
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Self::Cuda | Self::Rocm => "ll",
            Self::Vulkan => "comp",
            Self::Metal => "metal",
        }
    }
}

static GPU_TMP_SEQ: AtomicUsize = AtomicUsize::new(1);

pub fn has_gpu_kernels(prog: &Program) -> bool {
    prog.iter()
        .any(|it| matches!(it, Item::Fn(f) if f.has_attr("gpu")))
}

/// Generate backend code (LLVM IR / GLSL compute / Metal MSL) for `@gpu` + `@gpu_device` functions.
pub fn generate_gpu_code(prog: &Program, backend: GpuBackend) -> Result<String, String> {
    match backend {
        GpuBackend::Cuda => generate_llvm_gpu_ir(prog, GpuBackend::Cuda),
        GpuBackend::Rocm => generate_llvm_gpu_ir(prog, GpuBackend::Rocm),
        GpuBackend::Vulkan => generate_vulkan_glsl(prog),
        GpuBackend::Metal => generate_metal_msl(prog),
    }
}

/// Generate raw LLVM IR targeting `nvptx64-nvidia-cuda` for all `@gpu` and `@gpu_device` functions.
pub fn generate_nvptx_ir(prog: &Program) -> Result<String, String> {
    generate_llvm_gpu_ir(prog, GpuBackend::Cuda)
}

fn generate_llvm_gpu_ir(prog: &Program, backend: GpuBackend) -> Result<String, String> {
    let mut expanded = prog.to_vec();
    crate::consts::expand_program_with_ptr_size(&mut expanded, 8)?;
    crate::cabi::expand_layout_intrinsics_with_ptr_size(&mut expanded, 8)?;
    let cabi = CLayout::from_program_with_ptr_size(&expanded, 8)?;

    let mut device_fns: BTreeMap<String, FnDef> = BTreeMap::new();
    let mut kernels: Vec<&FnDef> = Vec::new();
    for it in &expanded {
        if let Item::Fn(f) = it {
            if f.has_attr("gpu_device") {
                device_fns.insert(f.name.clone(), f.clone());
            } else if f.has_attr("gpu") {
                kernels.push(f);
            }
        }
    }
    if kernels.is_empty() && device_fns.is_empty() {
        return Ok(String::new());
    }

    let mut g = NvptxGen {
        backend,
        cabi,
        device_fns,
        decls: String::new(),
        shared_globals: String::new(),
        declared: std::collections::HashSet::new(),
        body: String::new(),
        tmp: 0,
        lbl: 0,
        shared_seq: 0,
        has_dyn_shared: false,
    };

    let dev_list: Vec<FnDef> = g.device_fns.values().cloned().collect();
    for df in &dev_list {
        g.gen_fn_inner(df, false)?;
    }
    for k in &kernels {
        g.gen_fn_inner(k, true)?;
    }

    let mut out = String::new();
    if backend == GpuBackend::Rocm {
        out.push_str("; Lumen AMDGCN ROCm GPU compute module\n");
        out.push_str("source_filename = \"lumen-gpu-rocm\"\n");
        out.push_str("target datalayout = \"e-p:64:64-p1:64:64-p2:32:32-p3:32:32-p4:64:64-p5:32:32-p6:32:32-p7:160:256:256:32-p8:128:128-i64:64-v16:16-v24:32-v32:32-v48:64-v96:128-v192:256-v256:256-v512:512-v1024:1024-v2048:2048-n32:64-S32-A5-G1-ni:7:8:9\"\n");
        out.push_str("target triple = \"amdgcn-amd-amdhsa\"\n\n");
    } else {
        out.push_str("; Lumen NVPTX64 GPU compute module\n");
        out.push_str("source_filename = \"lumen-gpu\"\n");
        out.push_str("target datalayout = \"e-p:64:64:64-i1:8:8-i8:8:8-i16:16:16-i32:32:32-i64:64:64-f32:32:32-f64:64:64-v16:16:16-v32:32:32-v64:64:64-v128:128:128-n16:32:64\"\n");
        out.push_str("target triple = \"nvptx64-nvidia-cuda\"\n\n");
    }
    if !g.decls.is_empty() {
        out.push_str(&g.decls);
        out.push('\n');
    }
    if !g.shared_globals.is_empty() {
        out.push_str(&g.shared_globals);
        out.push('\n');
    }
    out.push_str(&g.body);
    if backend == GpuBackend::Cuda && !kernels.is_empty() {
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
    backend: GpuBackend,
    cabi: CLayout,
    device_fns: BTreeMap<String, FnDef>,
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
    is_kernel: bool,
    ret_ty: NativeTy,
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

    fn gen_fn_inner(&mut self, f: &FnDef, is_kernel: bool) -> Result<(), String> {
        self.tmp = 0;
        self.lbl = 0;
        let ret_ty = if is_kernel {
            if !matches!(f.ret, Type::Unknown | Type::Nil) {
                return Err(format!(
                    "@gpu kernel '{}' must return `void` / `nil`",
                    f.name
                ));
            }
            NativeTy::Void
        } else if matches!(f.ret, Type::Unknown | Type::Nil) || matches!(&f.ret, Type::Named(n) if n == "void") {
            NativeTy::Void
        } else {
            NativeTy::from_ast(&f.ret, &self.cabi)?
        };
        let mut params = Vec::with_capacity(f.params.len());
        for (i, p) in f.params.iter().enumerate() {
            let nty = NativeTy::from_ast(&p.ty, &self.cabi)?;
            if matches!(nty, NativeTy::Void) || nty.is_aggregate() {
                return Err(format!(
                    "@gpu {} '{}': param '{}' must be a scalar or pointer (*T)",
                    if is_kernel { "kernel" } else { "device fn" },
                    f.name,
                    p.name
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
        if is_kernel {
            let cc = if self.backend == GpuBackend::Rocm {
                "amdgpu_kernel "
            } else {
                "ptx_kernel "
            };
            let _ = writeln!(head, "define {cc}void @{}({sig}) {{", f.name);
        } else {
            let _ = writeln!(
                head,
                "define internal {} @{}({sig}) alwaysinline {{",
                ret_ty.llty(),
                f.name
            );
        }
        head.push_str("entry:\n");

        let mut ctx = GpuCtx {
            locals: HashMap::new(),
            var_types: HashMap::new(),
            loops: Vec::new(),
            fastmath: f.has_attr("fastmath"),
            is_kernel,
            ret_ty: ret_ty.clone(),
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
            if matches!(ret_ty, NativeTy::Void) {
                body.push_str("  ret void\n");
            } else {
                let zero = match &ret_ty {
                    NativeTy::F16 | NativeTy::Bf16 | NativeTy::F32 | NativeTy::F64 => "0.0",
                    NativeTy::Ptr(_) => "null",
                    _ => "0",
                };
                let _ = writeln!(body, "  ret {} {zero}", ret_ty.llty());
            }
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
                            "sync_threads" | "sync_warp" | "wmma_load_a" | "wmma_load_b"
                            | "wmma_load_c" | "wmma_mma" | "wmma_store" | "load_f32x4"
                            | "store_f32x4" | "load_f16x2" | "store_f16x2" | "cp_async_ca"
                            | "cp_async_cg" | "cp_async_commit" | "cp_async_wait" => NativeTy::Void,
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
                            "shared_u8" | "dynamic_shared_u8" => {
                                NativeTy::Ptr(Some(Box::new(NativeTy::U8)))
                            }
                            "shfl_down_f32" | "shfl_xor_f32" | "atomic_add_f32"
                            | "mma_sync_m16n8k16_f16" | "mma_sync_m16n8k16_bf16"
                            | "f8e4m3_to_f32" | "f8e5m2_to_f32" => NativeTy::F32,
                            "atomic_add_f64" => NativeTy::F64,
                            "shfl_sync" | "shfl_up_sync" | "shfl_down_sync" | "shfl_xor_sync" => {
                                if let Some(a1) = args.get(1) {
                                    self.infer_ty(a1, ctx).unwrap_or(NativeTy::I32)
                                } else {
                                    NativeTy::I32
                                }
                            }
                            "ballot_sync" | "match_any_sync" | "activemask" => NativeTy::U32,
                            "any_sync" | "all_sync" => NativeTy::Bool,
                            "f32_to_f8e4m3" | "f32_to_f8e5m2" | "pack_i4" => NativeTy::U8,
                            n if n.starts_with("atomic_") && n.ends_with("_u32") => NativeTy::U32,
                            n if n.starts_with("atomic_") && n.ends_with("_i64") => NativeTy::I64,
                            n if n.starts_with("atomic_") && n.ends_with("_u64") => NativeTy::U64,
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
            Expr::Call { callee, .. } => {
                if let Expr::Ident(name) = &**callee {
                    if let Some(df) = self.device_fns.get(name) {
                        if matches!(df.ret, Type::Unknown | Type::Nil)
                            || matches!(&df.ret, Type::Named(n) if n == "void")
                        {
                            return Ok(NativeTy::Void);
                        }
                        return NativeTy::from_ast(&df.ret, &self.cabi);
                    }
                }
                Ok(NativeTy::I32)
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
                if matches!(ctx.ret_ty, NativeTy::Void) {
                    out.push_str("  ret void\n");
                    *terminated = true;
                    Ok(())
                } else {
                    Err("@gpu_device function must return a value matching its return type".into())
                }
            }
            Stmt::Return(Some(val)) => {
                if ctx.is_kernel || matches!(ctx.ret_ty, NativeTy::Void) {
                    return Err("@gpu kernels cannot return a value".into());
                }
                let rty = ctx.ret_ty.clone();
                let (rv, rt) = self.gen_expr(val, Some(&rty), ctx, out)?;
                let cv = self.coerce(&rv, &rt, &rty, out)?;
                let _ = writeln!(out, "  ret {} {cv}", rty.llty());
                *terminated = true;
                Ok(())
            }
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
                let out_tys: Vec<NativeTy> = constraints
                    .split(',')
                    .map(str::trim)
                    .filter(|c| c.starts_with('='))
                    .map(Self::asm_ret_ty)
                    .collect();
                if *has_output && out_tys.len() > 1 {
                    let extra = out_tys.len() - 1;
                    if inputs.len() < extra {
                        return Err(format!(
                            "@gpu: multi-output asm has {} outputs but only {} args (pass trailing *T out pointers)",
                            out_tys.len(),
                            inputs.len()
                        ));
                    }
                    let split = inputs.len() - extra;
                    let mut arg_strs = Vec::with_capacity(split);
                    for a in &inputs[..split] {
                        let (v, ty) = self.gen_expr(a, None, ctx, out)?;
                        arg_strs.push(format!("{} {v}", ty.llty()));
                    }
                    let ret_agg = format!(
                        "{{ {} }}",
                        out_tys.iter().map(|t| t.llty()).collect::<Vec<_>>().join(", ")
                    );
                    let agg = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {agg} = call {ret_agg} asm sideeffect \"{template}\", \"{constraints}\"({})",
                        arg_strs.join(", ")
                    );
                    let r0 = self.vreg();
                    let _ = writeln!(out, "  {r0} = extractvalue {ret_agg} {agg}, 0");
                    for (idx, out_ptr) in inputs[split..].iter().enumerate() {
                        let (pv, pt) = self.gen_expr(out_ptr, Some(&NativeTy::Ptr(None)), ctx, out)?;
                        let p = self.coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                        let rv = self.vreg();
                        let ot = &out_tys[idx + 1];
                        let _ = writeln!(out, "  {rv} = extractvalue {ret_agg} {agg}, {}", idx + 1);
                        let _ = writeln!(
                            out,
                            "  store {} {rv}, ptr {p}, align {}",
                            ot.llty(),
                            ot.align(&self.cabi)
                        );
                    }
                    Ok((r0, out_tys[0].clone()))
                } else {
                    let mut arg_strs = Vec::with_capacity(inputs.len());
                    for a in inputs {
                        let (v, ty) = self.gen_expr(a, None, ctx, out)?;
                        arg_strs.push(format!("{} {v}", ty.llty()));
                    }
                    if *has_output {
                        let ret_ty = out_tys.into_iter().next().unwrap_or(NativeTy::I32);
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
            }
            Expr::Call { callee, args } => {
                let Expr::Ident(fname) = &**callee else {
                    return Err("@gpu: calls require a named @gpu_device function".into());
                };
                let df = self
                    .device_fns
                    .get(fname)
                    .cloned()
                    .ok_or_else(|| format!("@gpu: call to unknown or non-@gpu_device function '{fname}'"))?;
                if df.params.len() != args.len() {
                    return Err(format!(
                        "@gpu_device '{fname}' expects {} arg(s), got {}",
                        df.params.len(),
                        args.len()
                    ));
                }
                let mut call_args = Vec::with_capacity(args.len());
                for (a, p) in args.iter().zip(df.params.iter()) {
                    let pty = NativeTy::from_ast(&p.ty, &self.cabi)?;
                    let (v, vt) = self.gen_expr(a, Some(&pty), ctx, out)?;
                    let cv = self.coerce(&v, &vt, &pty, out)?;
                    call_args.push(format!("{} {cv}", pty.llty()));
                }
                let ret_ty = if matches!(df.ret, Type::Unknown | Type::Nil)
                    || matches!(&df.ret, Type::Named(n) if n == "void")
                {
                    NativeTy::Void
                } else {
                    NativeTy::from_ast(&df.ret, &self.cabi)?
                };
                if matches!(ret_ty, NativeTy::Void) {
                    let _ = writeln!(out, "  call void @{fname}({})", call_args.join(", "));
                    Ok(("0".into(), NativeTy::Void))
                } else {
                    let r = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {r} = call {} @{fname}({})",
                        ret_ty.llty(),
                        call_args.join(", ")
                    );
                    Ok((r, ret_ty))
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
            if self.backend == GpuBackend::Rocm {
                self.need("llvm.amdgcn.s.barrier", "void @llvm.amdgcn.s.barrier()");
                out.push_str("  call void @llvm.amdgcn.s.barrier()\n");
            } else {
                self.need("llvm.nvvm.barrier0", "void @llvm.nvvm.barrier0()");
                out.push_str("  call void @llvm.nvvm.barrier0()\n");
            }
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
            "shared_u8" => Some(NativeTy::U8),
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
            if self.backend == GpuBackend::Rocm {
                self.need("llvm.amdgcn.wave.barrier", "void @llvm.amdgcn.wave.barrier()");
                out.push_str("  call void @llvm.amdgcn.wave.barrier()\n");
            } else {
                out.push_str(&format!(
                    "  call void asm sideeffect \"bar.warp.sync $0;\", \"r\"(i32 {m32})\n"
                ));
            }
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
        if matches!(name, "shfl_sync" | "shfl_up_sync" | "shfl_down_sync" | "shfl_xor_sync") {
            if args.len() != 3 {
                return Err(format!("@gpu: gpu.{name}(mask, val, lane_or_delta) expects 3 args"));
            }
            let (m, mt) = self.gen_expr(&args[0], Some(&NativeTy::I32), ctx, out)?;
            let m32 = self.coerce(&m, &mt, &NativeTy::I32, out)?;
            let (v, vt) = self.gen_expr(&args[1], None, ctx, out)?;
            let (d, dt) = self.gen_expr(&args[2], Some(&NativeTy::I32), ctx, out)?;
            let d32 = self.coerce(&d, &dt, &NativeTy::I32, out)?;
            let mode = match name {
                "shfl_sync" => "idx",
                "shfl_up_sync" => "up",
                "shfl_down_sync" => "down",
                _ => "bfly",
            };
            let clamp = if mode == "up" { "0" } else { "31" };
            let r = self.vreg();
            if matches!(vt, NativeTy::F32) {
                let _ = writeln!(
                    out,
                    "  {r} = call float asm sideeffect \"shfl.sync.{mode}.b32 $0, $1, $2, {clamp}, $3;\", \"=f,f,r,r\"(float {v}, i32 {d32}, i32 {m32})"
                );
                return Ok((r, NativeTy::F32));
            }
            let v32 = self.coerce(&v, &vt, &NativeTy::I32, out)?;
            let _ = writeln!(
                out,
                "  {r} = call i32 asm sideeffect \"shfl.sync.{mode}.b32 $0, $1, $2, {clamp}, $3;\", \"=r,r,r,r\"(i32 {v32}, i32 {d32}, i32 {m32})"
            );
            return Ok((r, NativeTy::I32));
        }
        if name == "ballot_sync" || name == "match_any_sync" {
            if args.len() != 2 {
                return Err(format!("@gpu: gpu.{name}(mask, val) expects 2 args"));
            }
            let (m, mt) = self.gen_expr(&args[0], Some(&NativeTy::I32), ctx, out)?;
            let m32 = self.coerce(&m, &mt, &NativeTy::I32, out)?;
            let r = self.vreg();
            if name == "ballot_sync" {
                let (p, pt) = self.gen_expr(&args[1], Some(&NativeTy::Bool), ctx, out)?;
                let pb = self.coerce(&p, &pt, &NativeTy::Bool, out)?;
                let p32 = self.vreg();
                let _ = writeln!(out, "  {p32} = zext i1 {pb} to i32");
                let _ = writeln!(
                    out,
                    "  {r} = call i32 asm sideeffect \"{{ .reg .pred %p; setp.ne.u32 %p, $1, 0; vote.sync.ballot.b32 $0, %p, $2; }}\", \"=r,r,r\"(i32 {p32}, i32 {m32})"
                );
            } else {
                let (v, vt) = self.gen_expr(&args[1], Some(&NativeTy::I32), ctx, out)?;
                let v32 = self.coerce(&v, &vt, &NativeTy::I32, out)?;
                let _ = writeln!(
                    out,
                    "  {r} = call i32 asm sideeffect \"match.any.sync.b32 $0, $1, $2;\", \"=r,r,r\"(i32 {v32}, i32 {m32})"
                );
            }
            return Ok((r, NativeTy::U32));
        }
        if name == "any_sync" || name == "all_sync" {
            if args.len() != 2 {
                return Err(format!("@gpu: gpu.{name}(mask, pred) expects 2 args"));
            }
            let (m, mt) = self.gen_expr(&args[0], Some(&NativeTy::I32), ctx, out)?;
            let m32 = self.coerce(&m, &mt, &NativeTy::I32, out)?;
            let (p, pt) = self.gen_expr(&args[1], Some(&NativeTy::Bool), ctx, out)?;
            let pb = self.coerce(&p, &pt, &NativeTy::Bool, out)?;
            let p32 = self.vreg();
            let tmp32 = self.vreg();
            let b = self.vreg();
            let op = if name == "any_sync" { "any" } else { "all" };
            let _ = writeln!(out, "  {p32} = zext i1 {pb} to i32");
            let _ = writeln!(
                out,
                "  {tmp32} = call i32 asm sideeffect \"{{ .reg .pred %p, %q; setp.ne.u32 %p, $1, 0; vote.sync.{op}.pred %q, %p, $2; selp.b32 $0, 1, 0, %q; }}\", \"=r,r,r\"(i32 {p32}, i32 {m32})"
            );
            let _ = writeln!(out, "  {b} = icmp ne i32 {tmp32}, 0");
            return Ok((b, NativeTy::Bool));
        }
        if name == "activemask" {
            if !args.is_empty() {
                return Err("@gpu: gpu.activemask() expects 0 args".into());
            }
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = call i32 asm sideeffect \"activemask.b32 $0;\", \"=r\"()"
            );
            return Ok((r, NativeTy::U32));
        }
        if name == "mma_sync_m16n8k16_f16" || name == "mma_sync_m16n8k16_bf16" {
            if args.len() != 11 {
                return Err(format!("@gpu: gpu.{name}(d_ptr, a0..a3, b0, b1, c0..c3) expects 11 args"));
            }
            let (dp, dpt) = self.gen_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let d_ptr = self.coerce(&dp, &dpt, &NativeTy::Ptr(None), out)?;
            let mut reg_args = Vec::with_capacity(10);
            for (i, arg) in args[1..].iter().enumerate() {
                let want = if i < 6 { NativeTy::U32 } else { NativeTy::F32 };
                let (v, vt) = self.gen_expr(arg, Some(&want), ctx, out)?;
                let cv = self.coerce(&v, &vt, &want, out)?;
                reg_args.push(format!("{} {cv}", want.llty()));
            }
            let ty_tag = if name.ends_with("_bf16") { "bf16" } else { "f16" };
            let agg = self.vreg();
            let _ = writeln!(
                out,
                "  {agg} = call {{ float, float, float, float }} asm sideeffect \"mma.sync.aligned.m16n8k16.row.col.f32.{ty_tag}.{ty_tag}.f32 {{$0,$1,$2,$3}}, {{$4,$5,$6,$7}}, {{$8,$9}}, {{$10,$11,$12,$13}};\", \"=f,=f,=f,=f,r,r,r,r,r,r,f,f,f,f\"({})",
                reg_args.join(", ")
            );
            let mut d0 = String::new();
            for k in 0..4 {
                let dk = self.vreg();
                let gp = self.vreg();
                let _ = writeln!(out, "  {dk} = extractvalue {{ float, float, float, float }} {agg}, {k}");
                let _ = writeln!(out, "  {gp} = getelementptr inbounds float, ptr {d_ptr}, i64 {k}");
                let _ = writeln!(out, "  store float {dk}, ptr {gp}, align 4");
                if k == 0 {
                    d0 = dk;
                }
            }
            return Ok((d0, NativeTy::F32));
        }
        if matches!(name, "wmma_load_a" | "wmma_load_b" | "wmma_load_c" | "wmma_store") {
            if args.len() != 3 {
                return Err(format!("@gpu: gpu.{name}(frag, mem_ptr, ldm) expects 3 args"));
            }
            let (fp, fpt) = self.gen_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let fptr = self.coerce(&fp, &fpt, &NativeTy::Ptr(None), out)?;
            let (mp, mpt) = self.gen_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let mptr = self.coerce(&mp, &mpt, &NativeTy::Ptr(None), out)?;
            let (lv, lvt) = self.gen_expr(&args[2], Some(&NativeTy::I32), ctx, out)?;
            let ldm = self.coerce(&lv, &lvt, &NativeTy::I32, out)?;
            let (ptx_op, reg_c, is_load) = match name {
                "wmma_load_a" => ("wmma.load.a.sync.aligned.row.m16n16k16.f16", "r", true),
                "wmma_load_b" => ("wmma.load.b.sync.aligned.col.m16n16k16.f16", "r", true),
                "wmma_load_c" => ("wmma.load.c.sync.aligned.row.m16n16k16.f32", "f", true),
                _ => ("wmma.store.d.sync.aligned.row.m16n16k16.f32", "f", false),
            };
            let ll = if reg_c == "f" { "float" } else { "i32" };
            if is_load {
                let agg = self.vreg();
                let out_c = vec![format!("={reg_c}"); 8].join(",");
                let agg_ty = format!("{{ {} }}", [ll; 8].join(", "));
                let _ = writeln!(
                    out,
                    "  {agg} = call {agg_ty} asm sideeffect \"{ptx_op} {{$0,$1,$2,$3,$4,$5,$6,$7}}, [$8], $9;\", \"{out_c},l,r\"(ptr {mptr}, i32 {ldm})"
                );
                for k in 0..8 {
                    let ek = self.vreg();
                    let gp = self.vreg();
                    let _ = writeln!(out, "  {ek} = extractvalue {agg_ty} {agg}, {k}");
                    let _ = writeln!(out, "  {gp} = getelementptr inbounds {ll}, ptr {fptr}, i64 {k}");
                    let _ = writeln!(out, "  store {ll} {ek}, ptr {gp}, align 4");
                }
            } else {
                let mut fargs = vec![format!("ptr {mptr}")];
                let mut cs = vec!["l".to_string()];
                for k in 0..8 {
                    let gp = self.vreg();
                    let ev = self.vreg();
                    let _ = writeln!(out, "  {gp} = getelementptr inbounds float, ptr {fptr}, i64 {k}");
                    let _ = writeln!(out, "  {ev} = load float, ptr {gp}, align 4");
                    fargs.push(format!("float {ev}"));
                    cs.push("f".into());
                }
                fargs.push(format!("i32 {ldm}"));
                cs.push("r".into());
                let _ = writeln!(
                    out,
                    "  call void asm sideeffect \"{ptx_op} [$0], {{$1,$2,$3,$4,$5,$6,$7,$8}}, $9;\", \"{}\"({})",
                    cs.join(","),
                    fargs.join(", ")
                );
            }
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "wmma_mma" {
            if args.len() != 4 {
                return Err("@gpu: gpu.wmma_mma(d_frag, a_frag, b_frag, c_frag) expects 4 args".into());
            }
            let (dp, dpt) = self.gen_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let dptr = self.coerce(&dp, &dpt, &NativeTy::Ptr(None), out)?;
            let (ap, apt) = self.gen_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let aptr = self.coerce(&ap, &apt, &NativeTy::Ptr(None), out)?;
            let (bp, bpt) = self.gen_expr(&args[2], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let bptr = self.coerce(&bp, &bpt, &NativeTy::Ptr(None), out)?;
            let (cp, cpt) = self.gen_expr(&args[3], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let cptr = self.coerce(&cp, &cpt, &NativeTy::Ptr(None), out)?;
            let mut in_args = Vec::with_capacity(24);
            let mut in_cs = Vec::with_capacity(24);
            for (ptr_v, ll, c) in [(aptr, "i32", "r"), (bptr, "i32", "r"), (cptr, "float", "f")] {
                for k in 0..8 {
                    let gp = self.vreg();
                    let ev = self.vreg();
                    let _ = writeln!(out, "  {gp} = getelementptr inbounds {ll}, ptr {ptr_v}, i64 {k}");
                    let _ = writeln!(out, "  {ev} = load {ll}, ptr {gp}, align 4");
                    in_args.push(format!("{ll} {ev}"));
                    in_cs.push(c);
                }
            }
            let agg_ty = format!("{{ {} }}", ["float"; 8].join(", "));
            let agg = self.vreg();
            let _ = writeln!(
                out,
                "  {agg} = call {agg_ty} asm sideeffect \"wmma.mma.sync.aligned.row.col.m16n16k16.f32.f32 {{$0,$1,$2,$3,$4,$5,$6,$7}}, {{$8,$9,$10,$11,$12,$13,$14,$15}}, {{$16,$17,$18,$19,$20,$21,$22,$23}}, {{$24,$25,$26,$27,$28,$29,$30,$31}};\", \"=f,=f,=f,=f,=f,=f,=f,=f,{}\"({})",
                in_cs.join(","),
                in_args.join(", ")
            );
            for k in 0..8 {
                let ek = self.vreg();
                let gp = self.vreg();
                let _ = writeln!(out, "  {ek} = extractvalue {agg_ty} {agg}, {k}");
                let _ = writeln!(out, "  {gp} = getelementptr inbounds float, ptr {dptr}, i64 {k}");
                let _ = writeln!(out, "  store float {ek}, ptr {gp}, align 4");
            }
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "f32_to_f8e4m3" || name == "f32_to_f8e5m2" {
            if args.len() != 1 {
                return Err(format!("@gpu: gpu.{name}(x: f32) expects 1 arg"));
            }
            let (v, vt) = self.gen_expr(&args[0], Some(&NativeTy::F32), ctx, out)?;
            let f = self.coerce(&v, &vt, &NativeTy::F32, out)?;
            let bits = self.vreg();
            let sign = self.vreg();
            let exp32 = self.vreg();
            let mant32 = self.vreg();
            let _ = writeln!(out, "  {bits} = bitcast float {f} to i32");
            let _ = writeln!(out, "  {sign} = lshr i32 {bits}, 24");
            let s_bit = self.vreg();
            let _ = writeln!(out, "  {s_bit} = and i32 {sign}, 128");
            let e_raw = self.vreg();
            let _ = writeln!(out, "  {e_raw} = lshr i32 {bits}, 23");
            let _ = writeln!(out, "  {exp32} = and i32 {e_raw}, 255");
            let (bias_diff, exp_max, mant_shift, mant_bits, sat_val) = if name == "f32_to_f8e4m3" {
                (120, 15, 20, 7, 126) // bias 127 - 7 = 120
            } else {
                (112, 31, 21, 3, 127) // bias 127 - 15 = 112
            };
            let _ = writeln!(out, "  {mant32} = and i32 {bits}, 8388607");
            let e_sub = self.vreg();
            let e_zero = self.vreg();
            let e_ovf = self.vreg();
            let m_sh = self.vreg();
            let _ = writeln!(out, "  {e_sub} = sub nsw i32 {exp32}, {bias_diff}");
            let _ = writeln!(out, "  {e_zero} = icmp sle i32 {e_sub}, 0");
            let _ = writeln!(out, "  {e_ovf} = icmp sge i32 {e_sub}, {exp_max}");
            let _ = writeln!(out, "  {m_sh} = lshr i32 {mant32}, {mant_shift}");
            let e_sh = self.vreg();
            let norm = self.vreg();
            let m_and = self.vreg();
            let _ = writeln!(out, "  {m_and} = and i32 {m_sh}, {mant_bits}");
            let e_shift_amt = if name == "f32_to_f8e4m3" { 3 } else { 2 };
            let _ = writeln!(out, "  {e_sh} = shl i32 {e_sub}, {e_shift_amt}");
            let _ = writeln!(out, "  {norm} = or i32 {e_sh}, {m_and}");
            let b1 = self.vreg();
            let b2 = self.vreg();
            let out32 = self.vreg();
            let out8 = self.vreg();
            let _ = writeln!(out, "  {b1} = select i1 {e_zero}, i32 0, i32 {norm}");
            let _ = writeln!(out, "  {b2} = select i1 {e_ovf}, i32 {sat_val}, i32 {b1}");
            let _ = writeln!(out, "  {out32} = or i32 {b2}, {s_bit}");
            let _ = writeln!(out, "  {out8} = trunc i32 {out32} to i8");
            return Ok((out8, NativeTy::U8));
        }
        if name == "f8e4m3_to_f32" || name == "f8e5m2_to_f32" {
            if args.len() != 1 {
                return Err(format!("@gpu: gpu.{name}(b: u8) expects 1 arg"));
            }
            let (v, vt) = self.gen_expr(&args[0], Some(&NativeTy::U8), ctx, out)?;
            let b8 = self.coerce(&v, &vt, &NativeTy::U8, out)?;
            let b32 = self.vreg();
            let _ = writeln!(out, "  {b32} = zext i8 {b8} to i32");
            let sign = self.vreg();
            let _ = writeln!(out, "  {sign} = shl i32 {b32}, 24");
            let s32 = self.vreg();
            let _ = writeln!(out, "  {s32} = and i32 {sign}, -2147483648");
            let (e_shift, e_mask, bias_diff, m_mask, m_shift) = if name == "f8e4m3_to_f32" {
                (3, 15, 120, 7, 20)
            } else {
                (2, 31, 112, 3, 21)
            };
            let es = self.vreg();
            let eb = self.vreg();
            let is_z = self.vreg();
            let e_add = self.vreg();
            let e_pos = self.vreg();
            let m_raw = self.vreg();
            let m_pos = self.vreg();
            let body = self.vreg();
            let full = self.vreg();
            let z_full = self.vreg();
            let f = self.vreg();
            let _ = writeln!(out, "  {es} = lshr i32 {b32}, {e_shift}");
            let _ = writeln!(out, "  {eb} = and i32 {es}, {e_mask}");
            let _ = writeln!(out, "  {is_z} = icmp eq i32 {eb}, 0");
            let _ = writeln!(out, "  {e_add} = add i32 {eb}, {bias_diff}");
            let _ = writeln!(out, "  {e_pos} = shl i32 {e_add}, 23");
            let _ = writeln!(out, "  {m_raw} = and i32 {b32}, {m_mask}");
            let _ = writeln!(out, "  {m_pos} = shl i32 {m_raw}, {m_shift}");
            let _ = writeln!(out, "  {body} = or i32 {e_pos}, {m_pos}");
            let _ = writeln!(out, "  {full} = select i1 {is_z}, i32 0, i32 {body}");
            let _ = writeln!(out, "  {z_full} = or i32 {full}, {s32}");
            let _ = writeln!(out, "  {f} = bitcast i32 {z_full} to float");
            return Ok((f, NativeTy::F32));
        }
        if name == "pack_i4" {
            if args.len() != 2 {
                return Err("@gpu: gpu.pack_i4(lo, hi) expects 2 args".into());
            }
            let (a, at) = self.gen_expr(&args[0], Some(&NativeTy::I32), ctx, out)?;
            let a32 = self.coerce(&a, &at, &NativeTy::I32, out)?;
            let (b, bt) = self.gen_expr(&args[1], Some(&NativeTy::I32), ctx, out)?;
            let b32 = self.coerce(&b, &bt, &NativeTy::I32, out)?;
            let lo = self.vreg();
            let hi = self.vreg();
            let hs = self.vreg();
            let pk = self.vreg();
            let res = self.vreg();
            let _ = writeln!(out, "  {lo} = and i32 {a32}, 15");
            let _ = writeln!(out, "  {hi} = and i32 {b32}, 15");
            let _ = writeln!(out, "  {hs} = shl i32 {hi}, 4");
            let _ = writeln!(out, "  {pk} = or i32 {lo}, {hs}");
            let _ = writeln!(out, "  {res} = trunc i32 {pk} to i8");
            return Ok((res, NativeTy::U8));
        }
        if name == "unpack_i4_lo" || name == "unpack_i4_hi" {
            if args.len() != 1 {
                return Err(format!("@gpu: gpu.{name}(packed: u8) expects 1 arg"));
            }
            let (v, vt) = self.gen_expr(&args[0], Some(&NativeTy::U8), ctx, out)?;
            let b8 = self.coerce(&v, &vt, &NativeTy::U8, out)?;
            let b32 = self.vreg();
            let sh = self.vreg();
            let res = self.vreg();
            let sh_amt = if name == "unpack_i4_lo" { 28 } else { 24 };
            let _ = writeln!(out, "  {b32} = zext i8 {b8} to i32");
            let _ = writeln!(out, "  {sh} = shl i32 {b32}, {sh_amt}");
            let _ = writeln!(out, "  {res} = ashr i32 {sh}, 28");
            return Ok((res, NativeTy::I32));
        }
        if name == "load_f32x4" || name == "store_f32x4" {
            if args.len() != 2 {
                return Err(format!("@gpu: gpu.{name}(ptr_a, ptr_b) expects 2 args"));
            }
            let (a, at) = self.gen_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let pa = self.coerce(&a, &at, &NativeTy::Ptr(None), out)?;
            let (b, bt) = self.gen_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let pb = self.coerce(&b, &bt, &NativeTy::Ptr(None), out)?;
            let vec = self.vreg();
            if name == "load_f32x4" {
                let _ = writeln!(out, "  {vec} = load <4 x float>, ptr {pa}, align 16");
                let _ = writeln!(out, "  store <4 x float> {vec}, ptr {pb}, align 16");
            } else {
                let _ = writeln!(out, "  {vec} = load <4 x float>, ptr {pb}, align 16");
                let _ = writeln!(out, "  store <4 x float> {vec}, ptr {pa}, align 16");
            }
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "load_f16x2" {
            if args.len() != 2 {
                return Err("@gpu: gpu.load_f16x2(src: *f16, dst2: *f32) expects 2 args".into());
            }
            let (s, st) = self.gen_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let ps = self.coerce(&s, &st, &NativeTy::Ptr(None), out)?;
            let (d, dt) = self.gen_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let pd = self.coerce(&d, &dt, &NativeTy::Ptr(None), out)?;
            let hv = self.vreg();
            let fv = self.vreg();
            let _ = writeln!(out, "  {hv} = load <2 x half>, ptr {ps}, align 4");
            let _ = writeln!(out, "  {fv} = fpext <2 x half> {hv} to <2 x float>");
            let _ = writeln!(out, "  store <2 x float> {fv}, ptr {pd}, align 8");
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "store_f16x2" {
            if args.len() != 3 {
                return Err("@gpu: gpu.store_f16x2(dst: *f16, a: f32, b: f32) expects 3 args".into());
            }
            let (d, dt) = self.gen_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let pd = self.coerce(&d, &dt, &NativeTy::Ptr(None), out)?;
            let (a, at) = self.gen_expr(&args[1], Some(&NativeTy::F32), ctx, out)?;
            let af = self.coerce(&a, &at, &NativeTy::F32, out)?;
            let (b, bt) = self.gen_expr(&args[2], Some(&NativeTy::F32), ctx, out)?;
            let bf = self.coerce(&b, &bt, &NativeTy::F32, out)?;
            let ha = self.vreg();
            let hb = self.vreg();
            let v0 = self.vreg();
            let v1 = self.vreg();
            let _ = writeln!(out, "  {ha} = fptrunc float {af} to half");
            let _ = writeln!(out, "  {hb} = fptrunc float {bf} to half");
            let _ = writeln!(out, "  {v0} = insertelement <2 x half> undef, half {ha}, i32 0");
            let _ = writeln!(out, "  {v1} = insertelement <2 x half> {v0}, half {hb}, i32 1");
            let _ = writeln!(out, "  store <2 x half> {v1}, ptr {pd}, align 4");
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "cp_async_ca" || name == "cp_async_cg" {
            if args.len() != 3 {
                return Err(format!("@gpu: gpu.{name}(smem_dst, gmem_src, bytes) expects 3 args"));
            }
            let (dp, dpt) = self.gen_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let dst = self.coerce(&dp, &dpt, &NativeTy::Ptr(None), out)?;
            let (sp, spt) = self.gen_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
            let src = self.coerce(&sp, &spt, &NativeTy::Ptr(None), out)?;
            let nbytes = if let Expr::Int(n) = args[2] { n } else { 16 };
            let cache = if name == "cp_async_cg" { "cg" } else { "ca" };
            let sreg = self.vreg();
            let _ = writeln!(
                out,
                "  {sreg} = call i32 asm \"cvta.to.shared.u64 $0, $1;\", \"=l,l\"(ptr {dst})"
            );
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"cp.async.{cache}.shared.global [$0], [$1], {nbytes};\", \"r,l\"(i32 {sreg}, ptr {src})"
            );
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "cp_async_commit" {
            if !args.is_empty() {
                return Err("@gpu: gpu.cp_async_commit() expects 0 args".into());
            }
            out.push_str("  call void asm sideeffect \"cp.async.commit_group;\", \"\"()\n");
            return Ok(("0".into(), NativeTy::Void));
        }
        if name == "cp_async_wait" {
            if args.len() != 1 {
                return Err("@gpu: gpu.cp_async_wait(n) expects 1 arg".into());
            }
            if let Expr::Int(0) = args[0] {
                out.push_str("  call void asm sideeffect \"cp.async.wait_all;\", \"\"()\n");
            } else if let Expr::Int(n) = args[0] {
                let _ = writeln!(out, "  call void asm sideeffect \"cp.async.wait_group {n};\", \"\"()");
            } else {
                out.push_str("  call void asm sideeffect \"cp.async.wait_all;\", \"\"()\n");
            }
            return Ok(("0".into(), NativeTy::Void));
        }
        if let Some(rest) = name.strip_prefix("atomic_") {
            if let Some((op_raw, ty_raw)) = rest.rsplit_once('_') {
                let elem = match ty_raw {
                    "i32" => NativeTy::I32,
                    "u32" => NativeTy::U32,
                    "i64" => NativeTy::I64,
                    "u64" => NativeTy::U64,
                    "f32" => NativeTy::F32,
                    "f64" => NativeTy::F64,
                    _ => return Err(format!("@gpu: unsupported atomic type '{ty_raw}' in gpu.{name}")),
                };
                if op_raw == "cas" {
                    if args.len() != 3 {
                        return Err(format!("@gpu: gpu.{name}(ptr, cmp, new) expects 3 args"));
                    }
                    let (p, pt) = self.gen_expr(&args[0], None, ctx, out)?;
                    let ptr = self.coerce(&p, &pt, &NativeTy::Ptr(Some(Box::new(elem.clone()))), out)?;
                    let (c, ct) = self.gen_expr(&args[1], Some(&elem), ctx, out)?;
                    let cv = self.coerce(&c, &ct, &elem, out)?;
                    let (n, nt) = self.gen_expr(&args[2], Some(&elem), ctx, out)?;
                    let nv = self.coerce(&n, &nt, &elem, out)?;
                    let pair = self.vreg();
                    let old = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {pair} = cmpxchg ptr {ptr}, {} {cv}, {} {nv} monotonic monotonic",
                        elem.llty(),
                        elem.llty()
                    );
                    let _ = writeln!(out, "  {old} = extractvalue {{ {}, i1 }} {pair}, 0", elem.llty());
                    return Ok((old, elem));
                }
                let llvm_op = match (op_raw, elem.is_float(), elem.is_unsigned()) {
                    ("add", true, _) => "fadd",
                    ("add", false, _) => "add",
                    ("sub", true, _) => "fsub",
                    ("sub", false, _) => "sub",
                    ("min", false, false) => "min",
                    ("min", false, true) => "umin",
                    ("max", false, false) => "max",
                    ("max", false, true) => "umax",
                    ("and", false, _) => "and",
                    ("or", false, _) => "or",
                    ("xor", false, _) => "xor",
                    ("xchg", false, _) => "xchg",
                    _ => return Err(format!("@gpu: unsupported atomic intrinsic 'gpu.{name}'")),
                };
                if args.len() != 2 {
                    return Err(format!("@gpu: gpu.{name}(ptr, val) expects 2 args"));
                }
                let (p, pt) = self.gen_expr(&args[0], None, ctx, out)?;
                let ptr = self.coerce(&p, &pt, &NativeTy::Ptr(Some(Box::new(elem.clone()))), out)?;
                let (v, vt) = self.gen_expr(&args[1], Some(&elem), ctx, out)?;
                let cv = self.coerce(&v, &vt, &elem, out)?;
                let r = self.vreg();
                let _ = writeln!(
                    out,
                    "  {r} = atomicrmw {llvm_op} ptr {ptr}, {} {cv} monotonic",
                    elem.llty()
                );
                return Ok((r, elem));
            }
        }
        if self.backend == GpuBackend::Rocm {
            let amd = match name {
                "thread_x" => "llvm.amdgcn.workitem.id.x",
                "thread_y" => "llvm.amdgcn.workitem.id.y",
                "thread_z" => "llvm.amdgcn.workitem.id.z",
                "block_x" => "llvm.amdgcn.workgroup.id.x",
                "block_y" => "llvm.amdgcn.workgroup.id.y",
                "block_z" => "llvm.amdgcn.workgroup.id.z",
                "warp_size" => {
                    return Ok(("64".into(), NativeTy::I32));
                }
                "lane_id" => {
                    self.need("llvm.amdgcn.mbcnt.lo", "i32 @llvm.amdgcn.mbcnt.lo(i32, i32) readnone");
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = call i32 @llvm.amdgcn.mbcnt.lo(i32 -1, i32 0)");
                    return Ok((r, NativeTy::I32));
                }
                "block_dim_x" | "block_dim_y" | "block_dim_z" | "grid_dim_x" | "grid_dim_y"
                | "grid_dim_z" => {
                    return Ok(("1".into(), NativeTy::I32));
                }
                _ => return Err(format!("@gpu(rocm): unknown intrinsic gpu.{name}")),
            };
            self.need(amd, &format!("i32 @{amd}() readnone"));
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i32 @{amd}()");
            return Ok((r, NativeTy::I32));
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

fn shader_ty(ty: &Type, is_metal: bool) -> String {
    match ty {
        Type::Nil | Type::Unknown => "void".into(),
        Type::Named(n) => match n.as_str() {
            "f32" => "float".into(),
            "f64" | "float" => if is_metal { "float".into() } else { "double".into() },
            "f16" => "half".into(),
            "i32" | "int" => "int".into(),
            "u32" => "uint".into(),
            "i64" => if is_metal { "long".into() } else { "int64_t".into() },
            "u64" => if is_metal { "ulong".into() } else { "uint64_t".into() },
            "i8" | "u8" => if is_metal { "uchar".into() } else { "uint".into() },
            "bool" => "bool".into(),
            "void" => "void".into(),
            other => other.to_string(),
        },
        Type::Ptr(inner) => {
            if is_metal {
                format!("device {}*", shader_ty(inner, true))
            } else {
                shader_ty(inner, false)
            }
        }
        _ => "int".into(),
    }
}

fn shader_expr(e: &Expr, is_metal: bool) -> Result<String, String> {
    match e {
        Expr::Int(n) => Ok(n.to_string()),
        Expr::Float(f) => {
            let s = format!("{f:?}");
            Ok(if is_metal { format!("{s}f") } else { s })
        }
        Expr::Bool(b) => Ok(if *b { "true" } else { "false" }.into()),
        Expr::Ident(n) => Ok(n.clone()),
        Expr::Cast { expr, ty } => Ok(format!("({}({}))", shader_ty(ty, is_metal), shader_expr(expr, is_metal)?)),
        Expr::Index { obj, index } => Ok(format!("{}[{}]", shader_expr(obj, is_metal)?, shader_expr(index, is_metal)?)),
        Expr::Unary { op, expr } => {
            let s = shader_expr(expr, is_metal)?;
            let sym = match op { UnOp::Neg => "-", UnOp::Not => "!", UnOp::BitNot => "~" };
            Ok(format!("({sym}{s})"))
        }
        Expr::Binary { op, lhs, rhs } => {
            let l = shader_expr(lhs, is_metal)?;
            let r = shader_expr(rhs, is_metal)?;
            let sym = match op {
                BinOp::Add => "+", BinOp::Sub => "-", BinOp::Mul => "*", BinOp::Div => "/",
                BinOp::Mod => "%", BinOp::Eq => "==", BinOp::Ne => "!=", BinOp::Lt => "<",
                BinOp::Le => "<=", BinOp::Gt => ">", BinOp::Ge => ">=", BinOp::And => "&&",
                BinOp::Or => "||", BinOp::BitAnd => "&", BinOp::BitOr => "|", BinOp::BitXor => "^",
                BinOp::Shl => "<<", BinOp::Shr => ">>",
                _ => return Err(format!("@gpu shader: unsupported binary op {op:?}")),
            };
            Ok(format!("({l} {sym} {r})"))
        }
        Expr::Call { callee, args } => {
            let Expr::Ident(name) = &**callee else {
                return Err("@gpu shader: call requires identifier".into());
            };
            let sa: Result<Vec<String>, String> = args.iter().map(|a| shader_expr(a, is_metal)).collect();
            Ok(format!("{name}({})", sa?.join(", ")))
        }
        Expr::Method { obj, name, args } => {
            if let Expr::Ident(m) = &**obj {
                if m == "gpu" {
                    return Ok(match (name.as_str(), is_metal) {
                        ("thread_x", false) => "int(gl_LocalInvocationID.x)".into(),
                        ("thread_y", false) => "int(gl_LocalInvocationID.y)".into(),
                        ("thread_z", false) => "int(gl_LocalInvocationID.z)".into(),
                        ("block_x", false) => "int(gl_WorkGroupID.x)".into(),
                        ("block_y", false) => "int(gl_WorkGroupID.y)".into(),
                        ("block_z", false) => "int(gl_WorkGroupID.z)".into(),
                        ("block_dim_x", false) => "int(gl_WorkGroupSize.x)".into(),
                        ("block_dim_y", false) => "int(gl_WorkGroupSize.y)".into(),
                        ("block_dim_z", false) => "int(gl_WorkGroupSize.z)".into(),
                        ("grid_dim_x", false) => "int(gl_NumWorkGroups.x)".into(),
                        ("grid_dim_y", false) => "int(gl_NumWorkGroups.y)".into(),
                        ("grid_dim_z", false) => "int(gl_NumWorkGroups.z)".into(),
                        ("lane_id", false) => "int(gl_SubgroupInvocationID)".into(),
                        ("warp_size", false) => "int(gl_SubgroupSize)".into(),
                        ("sync_threads", false) => "barrier()".into(),
                        ("thread_x", true) => "int(__tid.x)".into(),
                        ("thread_y", true) => "int(__tid.y)".into(),
                        ("thread_z", true) => "int(__tid.z)".into(),
                        ("block_x", true) => "int(__bid.x)".into(),
                        ("block_y", true) => "int(__bid.y)".into(),
                        ("block_z", true) => "int(__bid.z)".into(),
                        ("block_dim_x", true) => "int(__bdim.x)".into(),
                        ("block_dim_y", true) => "int(__bdim.y)".into(),
                        ("block_dim_z", true) => "int(__bdim.z)".into(),
                        ("grid_dim_x", true) => "int(__gdim.x)".into(),
                        ("grid_dim_y", true) => "int(__gdim.y)".into(),
                        ("grid_dim_z", true) => "int(__gdim.z)".into(),
                        ("lane_id", true) => "int(__lane)".into(),
                        ("warp_size", true) => "32".into(),
                        ("sync_threads", true) => "threadgroup_barrier(mem_flags::mem_threadgroup)".into(),
                        ("atomic_add_i32" | "atomic_add_f32", false) => {
                            let p = shader_expr(&args[0], false)?;
                            let v = shader_expr(&args[1], false)?;
                            format!("atomicAdd({p}, {v})")
                        }
                        ("atomic_add_i32" | "atomic_add_f32", true) => {
                            let p = shader_expr(&args[0], true)?;
                            let v = shader_expr(&args[1], true)?;
                            format!("atomic_fetch_add_explicit((device atomic_int*)({p}), {v}, memory_order_relaxed)")
                        }
                        _ => format!("/* gpu.{name} */ 0"),
                    });
                }
                if m == "math" {
                    let sa: Result<Vec<String>, String> = args.iter().map(|a| shader_expr(a, is_metal)).collect();
                    return Ok(format!("{name}({})", sa?.join(", ")));
                }
            }
            Err("@gpu shader: unsupported method expression".into())
        }
        _ => Err("@gpu shader: unsupported expression".into()),
    }
}

fn shader_block(stmts: &[Stmt], indent: usize, is_metal: bool, shm_decls: &mut Vec<String>, out: &mut String) -> Result<(), String> {
    let pad = " ".repeat(indent);
    for st in stmts {
        match st {
            Stmt::SrcLine(_) => {}
            Stmt::Let { name, ty, value, .. } => {
                if let Expr::Method { obj, name: mn, args } = value {
                    if matches!(&**obj, Expr::Ident(m) if m == "gpu") && mn.starts_with("shared_") {
                        let el = match mn.as_str() {
                            "shared_i32" => "int",
                            "shared_f16" => "half",
                            _ => "float",
                        };
                        let n = if let Some(Expr::Int(k)) = args.first() { *k } else { 64 };
                        if is_metal {
                            let _ = writeln!(out, "{pad}threadgroup {el} {name}[{n}];");
                        } else {
                            shm_decls.push(format!("shared {el} {name}[{n}];"));
                        }
                        continue;
                    }
                }
                let ty_s = if matches!(ty, Type::Unknown) {
                    if matches!(value, Expr::Float(_)) { "float".into() } else { "auto".into() }
                } else {
                    shader_ty(ty, is_metal)
                };
                let decl_ty = if !is_metal && ty_s == "auto" { "float" } else { ty_s.as_str() };
                let _ = writeln!(out, "{pad}{decl_ty} {name} = {};", shader_expr(value, is_metal)?);
            }
            Stmt::Assign { target, value } => {
                let _ = writeln!(out, "{pad}{} = {};", shader_expr(target, is_metal)?, shader_expr(value, is_metal)?);
            }
            Stmt::Return(None) => { let _ = writeln!(out, "{pad}return;"); }
            Stmt::Return(Some(e)) => { let _ = writeln!(out, "{pad}return {};", shader_expr(e, is_metal)?); }
            Stmt::ExprStmt(e) => { let _ = writeln!(out, "{pad}{};", shader_expr(e, is_metal)?); }
            Stmt::Break => { let _ = writeln!(out, "{pad}break;"); }
            Stmt::Continue => { let _ = writeln!(out, "{pad}continue;"); }
            Stmt::If { cond, then, elifs, els } => {
                let _ = writeln!(out, "{pad}if ({}) {{", shader_expr(cond, is_metal)?);
                shader_block(then, indent + 4, is_metal, shm_decls, out)?;
                for (c, b) in elifs {
                    let _ = writeln!(out, "{pad}}} else if ({}) {{", shader_expr(c, is_metal)?);
                    shader_block(b, indent + 4, is_metal, shm_decls, out)?;
                }
                if let Some(eb) = els {
                    let _ = writeln!(out, "{pad}}} else {{");
                    shader_block(eb, indent + 4, is_metal, shm_decls, out)?;
                }
                let _ = writeln!(out, "{pad}}}");
            }
            Stmt::While { cond, body } => {
                let _ = writeln!(out, "{pad}while ({}) {{", shader_expr(cond, is_metal)?);
                shader_block(body, indent + 4, is_metal, shm_decls, out)?;
                let _ = writeln!(out, "{pad}}}");
            }
            Stmt::For { var, iter: Expr::Range { lo, hi }, body } => {
                let lv = shader_expr(lo, is_metal)?;
                let hv = shader_expr(hi, is_metal)?;
                let _ = writeln!(out, "{pad}for (int {var} = {lv}; {var} < {hv}; {var}++) {{");
                shader_block(body, indent + 4, is_metal, shm_decls, out)?;
                let _ = writeln!(out, "{pad}}}");
            }
            Stmt::Unsafe(b) => shader_block(b, indent, is_metal, shm_decls, out)?,
            _ => return Err("@gpu shader: unsupported statement".into()),
        }
    }
    Ok(())
}

fn generate_vulkan_glsl(prog: &Program) -> Result<String, String> {
    let mut out = String::from("// Lumen Vulkan GLSL 450 Compute Shader\n#version 450\nlayout(local_size_x = 64, local_size_y = 1, local_size_z = 1) in;\n\n");
    let mut shm = Vec::new();
    let mut dev_src = String::new();
    let mut kern_src = String::new();
    for it in prog {
        if let Item::Fn(f) = it {
            if f.has_attr("gpu_device") {
                let ps: Vec<String> = f.params.iter().map(|p| format!("{} {}", shader_ty(&p.ty, false), p.name)).collect();
                let _ = writeln!(dev_src, "{} {}({}) {{", shader_ty(&f.ret, false), f.name, ps.join(", "));
                shader_block(&f.body, 4, false, &mut shm, &mut dev_src)?;
                dev_src.push_str("}\n\n");
            } else if f.has_attr("gpu") {
                let mut binding = 0usize;
                let mut push_fields = Vec::new();
                for p in &f.params {
                    if let Type::Ptr(inner) = &p.ty {
                        let el = shader_ty(inner, false);
                        let _ = writeln!(out, "layout(std430, binding = {binding}) buffer Buf_{name} {{ {el} {name}[]; }};", name = p.name);
                        binding += 1;
                    } else {
                        push_fields.push(format!("{} {};", shader_ty(&p.ty, false), p.name));
                    }
                }
                if !push_fields.is_empty() {
                    let _ = writeln!(out, "layout(push_constant) uniform Params {{ {} }};", push_fields.join(" "));
                }
                let _ = writeln!(kern_src, "void main() {{ // kernel {}", f.name);
                shader_block(&f.body, 4, false, &mut shm, &mut kern_src)?;
                kern_src.push_str("}\n\n");
            }
        }
    }
    for s in &shm {
        let _ = writeln!(out, "{s}");
    }
    out.push('\n');
    out.push_str(&dev_src);
    out.push_str(&kern_src);
    Ok(out)
}

fn generate_metal_msl(prog: &Program) -> Result<String, String> {
    let mut out = String::from("// Lumen Apple Metal MSL 3.0 Compute Shader\n#include <metal_stdlib>\nusing namespace metal;\n\n");
    let mut shm = Vec::new();
    for it in prog {
        if let Item::Fn(f) = it {
            if f.has_attr("gpu_device") {
                let ps: Vec<String> = f.params.iter().map(|p| format!("{} {}", shader_ty(&p.ty, true), p.name)).collect();
                let _ = writeln!(out, "{} {}({}) {{", shader_ty(&f.ret, true), f.name, ps.join(", "));
                shader_block(&f.body, 4, true, &mut shm, &mut out)?;
                out.push_str("}\n\n");
            } else if f.has_attr("gpu") {
                let mut ps = Vec::new();
                for (idx, p) in f.params.iter().enumerate() {
                    if matches!(p.ty, Type::Ptr(_)) {
                        ps.push(format!("{} {} [[buffer({idx})]]", shader_ty(&p.ty, true), p.name));
                    } else {
                        ps.push(format!("constant {}& {} [[buffer({idx})]]", shader_ty(&p.ty, true), p.name));
                    }
                }
                ps.extend([
                    "uint3 __tid [[thread_position_in_threadgroup]]".into(),
                    "uint3 __bid [[threadgroup_position_in_grid]]".into(),
                    "uint3 __bdim [[threads_per_threadgroup]]".into(),
                    "uint3 __gdim [[threadgroups_per_grid]]".into(),
                    "uint __lane [[thread_index_in_simdgroup]]".into(),
                ]);
                let _ = writeln!(out, "kernel void {}(\n    {}\n) {{", f.name, ps.join(",\n    "));
                shader_block(&f.body, 4, true, &mut shm, &mut out)?;
                out.push_str("}\n\n");
            }
        }
    }
    Ok(out)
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

    #[test]
    fn wave_k3_gpu_device_tensor_fp8_warp_atomics_and_backends() {
        let src = concat!(
            "@gpu_device\n",
            "fn silu(x: f32) -> f32:\n",
            "    return x / (1.0 + math.exp(-x))\n",
            "@gpu\n",
            "fn k_all(out: *f32, dout: *f32, cnt: *u64, u32p: *u32, smem: *f32, gsrc: *f32):\n",
            "    let tid = gpu.thread_x()\n",
            "    let act = gpu.activemask()\n",
            "    let a = silu(out[tid])\n",
            "    let b = gpu.shfl_sync(-1, a, 0)\n",
            "    let u = gpu.shfl_up_sync(-1, b, 1)\n",
            "    let bal = gpu.ballot_sync(-1, u > 0.0)\n",
            "    let has_any = gpu.any_sync(-1, bal != 0u32)\n",
            "    let fp8 = gpu.f32_to_f8e4m3(u)\n",
            "    let back = gpu.f8e4m3_to_f32(fp8)\n",
            "    let pk = gpu.pack_i4(-3, 5)\n",
            "    let u4 = gpu.unpack_i4_lo(pk) + gpu.unpack_i4_hi(pk)\n",
            "    gpu.load_f32x4(gsrc, out)\n",
            "    gpu.store_f32x4(out, gsrc)\n",
            "    gpu.cp_async_ca(smem, gsrc, 16)\n",
            "    gpu.cp_async_commit()\n",
            "    gpu.cp_async_wait(0)\n",
            "    let mma0 = gpu.mma_sync_m16n8k16_f16(out, 1u32, 2u32, 3u32, 4u32, 5u32, 6u32, 0.0, 0.0, 0.0, 0.0)\n",
            "    gpu.atomic_max_u32(u32p, 7u32)\n",
            "    gpu.atomic_cas_u64(cnt, 0u64, 1u64)\n",
            "    gpu.atomic_add_f64(dout, 1.0 as f64)\n",
            "    if has_any:\n",
            "        out[tid] = back + mma0 + (u4 as f32)\n",
        );
        let prog = crate::parse_program(src).expect("parse");
        let ir = super::generate_nvptx_ir(&prog).expect("nvptx ir");
        assert!(ir.contains("define internal float @silu(float %a0) alwaysinline"), "{ir}");
        assert!(ir.contains("call float @silu("), "{ir}");
        assert!(ir.contains("activemask.b32"), "{ir}");
        assert!(ir.contains("shfl.sync.idx.b32") && ir.contains("shfl.sync.up.b32"), "{ir}");
        assert!(ir.contains("vote.sync.ballot.b32") && ir.contains("vote.sync.any.pred"), "{ir}");
        assert!(ir.contains("load <4 x float>") && ir.contains("store <4 x float>"), "{ir}");
        assert!(ir.contains("cp.async.ca.shared.global") && ir.contains("cp.async.commit_group") && ir.contains("cp.async.wait_all"), "{ir}");
        assert!(ir.contains("mma.sync.aligned.m16n8k16.row.col.f32.f16.f16.f32"), "{ir}");
        assert!(ir.contains("atomicrmw umax ptr") && ir.contains("cmpxchg ptr") && ir.contains("atomicrmw fadd ptr"), "{ir}");

        // Cross-vendor backends (ROCm, Vulkan, Metal)
        let portable_src = concat!(
            "@gpu_device\n",
            "fn helper(x: f32) -> f32:\n",
            "    return x * 2.0\n",
            "@gpu\n",
            "fn scale(buf: *f32, n: i32):\n",
            "    let i = gpu.thread_x() + gpu.block_x() * gpu.block_dim_x()\n",
            "    if i < n:\n",
            "        buf[i] = helper(buf[i])\n",
            "        gpu.sync_threads()\n",
        );
        let p2 = crate::parse_program(portable_src).expect("parse portable");
        let rocm = super::generate_gpu_code(&p2, super::GpuBackend::Rocm).expect("rocm");
        assert!(rocm.contains("target triple = \"amdgcn-amd-amdhsa\""), "{rocm}");
        assert!(rocm.contains("define amdgpu_kernel void @scale("), "{rocm}");
        assert!(rocm.contains("llvm.amdgcn.workitem.id.x") && rocm.contains("llvm.amdgcn.s.barrier"), "{rocm}");
        let vulkan = super::generate_gpu_code(&p2, super::GpuBackend::Vulkan).expect("vulkan");
        assert!(vulkan.contains("#version 450") && vulkan.contains("layout(std430, binding = 0) buffer Buf_buf"), "{vulkan}");
        assert!(vulkan.contains("gl_LocalInvocationID") && vulkan.contains("barrier();"), "{vulkan}");
        let metal = super::generate_gpu_code(&p2, super::GpuBackend::Metal).expect("metal");
        assert!(metal.contains("#include <metal_stdlib>") && metal.contains("kernel void scale("), "{metal}");
        assert!(metal.contains("threadgroup_barrier(mem_flags::mem_threadgroup)"), "{metal}");
    }
}
