//! Freestanding bare-metal and Windows kernel-driver LLVM IR backend.
//!
//! Targets:
//! - `i686-unknown-none`: 32-bit Multiboot ELF bare-metal images (requires `fn entry() -> i64`).
//! - `x86_64-pc-windows-msvc`: 64-bit native Windows kernel drivers `.sys` (requires `DriverEntry`).
//!
//! No GC, no libc, no runtime allocation: values are raw machine integers/booleans/pointers,
//! and `repr(C)`/`repr(C, packed)` structs, volatile MMIO, `mem.*`, `io.*`, and `cpu.*`
//! compile directly into freestanding LLVM IR.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

use crate::ast::{BinOp, Expr, FnDef, Item, Program, Stmt, Type, UnOp};
use crate::cabi::{self, CLayout, CType, ResolvedCAccess};

/// Executed bare-metal target. Multiboot (and therefore QEMU's `-kernel` loader)
/// enters in 32-bit protected mode, so the bare-metal ELF image is i686.
pub const TARGET: &str = "i686-unknown-none";

/// Native 64-bit Windows kernel driver PE target (`.sys`, `DriverEntry`).
pub const TARGET_WIN_DRIVER: &str = "x86_64-pc-windows-msvc";

pub fn generate_ir(prog: &Program) -> Result<String, String> {
    generate_ir_for_target(prog, TARGET)
}

pub fn generate_ir_for_target(prog: &Program, target: &str) -> Result<String, String> {
    let ptr_size = match target {
        t if t == TARGET => 4,
        t if t == TARGET_WIN_DRIVER => 8,
        other => {
            return Err(format!(
                "unsupported freestanding target '{other}' (supported: {TARGET}, {TARGET_WIN_DRIVER})"
            ));
        }
    };

    let mut expanded = prog.to_vec();
    crate::consts::expand_program(&mut expanded)?;
    cabi::expand_layout_intrinsics_with_ptr_size(&mut expanded, ptr_size)?;
    let cabi = CLayout::from_program_with_ptr_size(&expanded, ptr_size)?;
    let fns = collect(&expanded)?;

    if target == TARGET && !fns.contains_key("entry") {
        return Err(
            "freestanding build requires `fn entry() -> i64` (its result becomes the exit code)"
                .into(),
        );
    }
    if target == TARGET_WIN_DRIVER && !fns.contains_key("DriverEntry") {
        return Err(
            "Windows driver build requires `export fn DriverEntry(...)` (or `fn DriverEntry(...)`)"
                .into(),
        );
    }

    let mut decls = String::new();
    let mut declared = HashSet::new();
    let mut bodies = String::new();
    for f in fns.values() {
        bodies.push_str(&gen_fn(f, &fns, &cabi, target, ptr_size, &mut decls, &mut declared)?);
        bodies.push('\n');
        if target == TARGET_WIN_DRIVER && (f.exported || f.name == "DriverEntry") {
            bodies.push_str(&gen_c_export_wrapper(f)?);
            bodies.push('\n');
        }
    }

    let mut out = String::new();
    out.push_str("; Lumen freestanding kernel/driver IR -- no runtime, no libc, no GC\n");
    out.push_str("source_filename = \"lumen-freestanding\"\n");
    let _ = writeln!(out, "target triple = \"{target}\"");
    out.push('\n');
    if !decls.is_empty() {
        out.push_str(&decls);
        out.push('\n');
    }
    out.push_str(&bodies);
    Ok(out)
}

fn collect(prog: &Program) -> Result<BTreeMap<String, &FnDef>, String> {
    let mut fns = BTreeMap::new();
    for item in prog {
        match item {
            Item::Fn(f) => {
                fns.insert(f.name.clone(), f);
            }
            Item::Struct(s) => {
                if !s.repr_c {
                    return Err(format!(
                        "freestanding build does not support non-repr(C) managed struct '{}'",
                        s.name
                    ));
                }
            }
            Item::Const { .. } | Item::Stmt(Stmt::SrcLine(_)) => {}
            Item::Stmt(_) => {
                return Err(
                    "freestanding build does not support top-level statements; put code in `entry` or `DriverEntry`"
                        .into(),
                );
            }
            Item::ExternBlock(_) => {
                return Err("freestanding build does not support FFI/extern blocks".into());
            }
            Item::Import(_) => {
                return Err("freestanding build does not support imports yet".into());
            }
        }
    }
    Ok(fns)
}

fn require_fs_type(ty: &Type, cabi: &CLayout, what: &str) -> Result<(), String> {
    if is_allowed_fs_type(ty, cabi) {
        Ok(())
    } else {
        Err(format!(
            "freestanding subset: {what} must be `i64` or a pointer/fixed-width integer (found {ty:?})"
        ))
    }
}

fn is_allowed_fs_type(ty: &Type, cabi: &CLayout) -> bool {
    match ty {
        Type::Unknown | Type::Nil => true,
        Type::Named(n) => matches!(
            n.as_str(),
            "i64" | "u64" | "i32" | "u32" | "i16" | "u16" | "i8" | "u8" | "int" | "bool" | "ptr"
        ),
        Type::Ptr(inner) => cabi.resolve_type(inner).is_ok() || is_allowed_ptr_target(inner),
        Type::Array(_, _) | Type::Dynamic => false,
    }
}

fn is_allowed_ptr_target(ty: &Type) -> bool {
    match ty {
        Type::Named(n) => matches!(
            n.as_str(),
            "i64" | "u64" | "i32" | "u32" | "i16" | "u16" | "i8" | "u8" | "int" | "bool" | "ptr"
        ),
        Type::Ptr(inner) => is_allowed_ptr_target(inner),
        _ => false,
    }
}

fn c_abi_llty(ty: &Type) -> &'static str {
    match ty {
        Type::Nil => "void",
        Type::Named(n) if matches!(n.as_str(), "i8" | "u8" | "bool") => "i8",
        Type::Named(n) if matches!(n.as_str(), "i16" | "u16") => "i16",
        Type::Named(n) if matches!(n.as_str(), "i32" | "u32") => "i32",
        Type::Ptr(_) => "ptr",
        Type::Named(n) if n == "ptr" => "ptr",
        _ => "i64",
    }
}

struct Ctx<'a> {
    fns: &'a BTreeMap<String, &'a FnDef>,
    cabi: &'a CLayout,
    target: &'a str,
    ptr_size: usize,
    locals: HashMap<String, String>,
    var_types: HashMap<String, Type>,
    decls: &'a mut String,
    declared: &'a mut HashSet<String>,
    tmp: usize,
    label: usize,
    break_lbl: Vec<String>,
    cont_lbl: Vec<String>,
}

impl<'a> Ctx<'a> {
    fn reg(&mut self) -> String {
        self.tmp += 1;
        format!("%t{}", self.tmp)
    }

    fn lbl(&mut self, stem: &str) -> String {
        self.label += 1;
        format!("{stem}{}", self.label)
    }

    fn ptr_int_ty(&self) -> &'static str {
        if self.ptr_size == 4 { "i32" } else { "i64" }
    }

    fn need(&mut self, sym: &str, sig: &str) {
        if self.declared.insert(sym.to_string()) {
            let _ = writeln!(self.decls, "declare {sig}");
        }
    }

    fn slot(&mut self, name: &str, out: &mut String) -> String {
        if let Some(s) = self.locals.get(name) {
            return s.clone();
        }
        let s = format!("%v.{}", sanitize(name));
        let _ = writeln!(out, "  {s} = alloca i64");
        self.locals.insert(name.to_string(), s.clone());
        s
    }

    fn keep_only_stable_var_types(&mut self, before: &HashMap<String, Type>) {
        self.var_types
            .retain(|name, ty| before.get(name) == Some(&*ty));
    }
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

fn gen_c_export_wrapper(f: &FnDef) -> Result<String, String> {
    let ret_ty = c_abi_llty(&f.ret);
    let params: Vec<String> = f
        .params
        .iter()
        .enumerate()
        .map(|(i, p)| format!("{} %a{i}", c_abi_llty(&p.ty)))
        .collect();

    let mut out = String::new();
    let _ = writeln!(out, "define {ret_ty} @{}({}) {{", f.name, params.join(", "));
    out.push_str("entry:\n");
    let mut call_args = Vec::with_capacity(f.params.len());
    for (i, p) in f.params.iter().enumerate() {
        let pt = c_abi_llty(&p.ty);
        let arg = match &p.ty {
            Type::Ptr(_) => {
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
        "ptr" => {
            out.push_str("  %rv = inttoptr i64 %res to ptr\n");
            out.push_str("  ret ptr %rv\n");
        }
        "i8" | "i16" | "i32" => {
            let _ = writeln!(out, "  %rv = trunc i64 %res to {ret_ty}");
            let _ = writeln!(out, "  ret {ret_ty} %rv");
        }
        _ => out.push_str("  ret i64 %res\n"),
    }
    out.push_str("}\n");
    Ok(out)
}

fn gen_fn(
    f: &FnDef,
    fns: &BTreeMap<String, &FnDef>,
    cabi: &CLayout,
    target: &str,
    ptr_size: usize,
    decls: &mut String,
    declared: &mut HashSet<String>,
) -> Result<String, String> {
    if f.is_method {
        return Err("freestanding subset does not support methods".into());
    }
    require_fs_type(&f.ret, cabi, &format!("fn '{}' return type", f.name))?;
    let mut out = String::new();
    let params: Vec<String> = f
        .params
        .iter()
        .enumerate()
        .map(|(i, _p)| format!("i64 %a{i}"))
        .collect();
    let _ = writeln!(
        out,
        "define i64 @fs_{}({}) {{",
        f.name,
        params.join(", ")
    );
    out.push_str("entry:\n");
    let mut ctx = Ctx {
        fns,
        cabi,
        target,
        ptr_size,
        locals: HashMap::new(),
        var_types: HashMap::new(),
        decls,
        declared,
        tmp: 0,
        label: 0,
        break_lbl: Vec::new(),
        cont_lbl: Vec::new(),
    };
    for (i, p) in f.params.iter().enumerate() {
        require_fs_type(
            &p.ty,
            cabi,
            &format!("fn '{}' parameter '{}'", f.name, p.name),
        )?;
        let s = ctx.slot(&p.name, &mut out);
        let _ = writeln!(out, "  store i64 %a{i}, ptr {s}");
        if !matches!(p.ty, Type::Unknown) {
            ctx.var_types.insert(p.name.clone(), p.ty.clone());
        }
    }
    let terminated = gen_block(&f.body, &mut ctx, &mut out)?;
    if !terminated {
        out.push_str("  ret i64 0\n");
    }
    out.push_str("}\n");
    Ok(out)
}

fn gen_block(stmts: &[Stmt], ctx: &mut Ctx, out: &mut String) -> Result<bool, String> {
    for s in stmts {
        if gen_stmt(s, ctx, out)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn gen_stmt(s: &Stmt, ctx: &mut Ctx, out: &mut String) -> Result<bool, String> {
    match s {
        Stmt::SrcLine(_) => Ok(false),
        Stmt::Let { name, ty, value, .. } => {
            require_fs_type(ty, ctx.cabi, &format!("local '{name}'"))?;
            let v = gen_expr(value, ctx, out)?;
            if !matches!(ty, Type::Unknown) {
                ctx.var_types.insert(name.clone(), ty.clone());
            } else {
                ctx.var_types.remove(name);
            }
            let slot = ctx.slot(name, out);
            let _ = writeln!(out, "  store i64 {v}, ptr {slot}");
            Ok(false)
        }
        Stmt::DerefAssign { ptr, value } => {
            let v = gen_expr(value, ctx, out)?;
            let deref = Expr::Deref(Box::new(ptr.clone()));
            match cabi::resolve_access(&deref, ctx.cabi, &ctx.var_types)? {
                Some(acc) => gen_caccess_store(&acc, &v, ctx, out)?,
                None => return Err("freestanding: dereference assignment requires a typed pointer (*T)".into()),
            }
            Ok(false)
        }
        Stmt::Assign { target, value } => match target {
            Expr::Ident(name) => {
                let v = gen_expr(value, ctx, out)?;
                let slot = ctx.slot(name, out);
                let _ = writeln!(out, "  store i64 {v}, ptr {slot}");
                Ok(false)
            }
            Expr::Field { .. } | Expr::Index { .. } => {
                let v = gen_expr(value, ctx, out)?;
                match cabi::resolve_access(target, ctx.cabi, &ctx.var_types)? {
                    Some(acc) => {
                        gen_caccess_store(&acc, &v, ctx, out)?;
                        Ok(false)
                    }
                    None => Err("freestanding: field/index assignment requires a typed C pointer (*T)".into()),
                }
            }
            _ => Err("freestanding subset: invalid assignment target".into()),
        },
        Stmt::ExprStmt(e @ (Expr::Call { .. } | Expr::Method { .. })) => {
            gen_expr(e, ctx, out)?;
            Ok(false)
        }
        Stmt::ExprStmt(_) => {
            Err("freestanding subset: only function or hardware-intrinsic calls are allowed as statements".into())
        }
        Stmt::Return(Some(e)) => {
            let v = gen_expr(e, ctx, out)?;
            let _ = writeln!(out, "  ret i64 {v}");
            Ok(true)
        }
        Stmt::Return(None) => {
            out.push_str("  ret i64 0\n");
            Ok(true)
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            let before_types = ctx.var_types.clone();
            let mut branches: Vec<(&Expr, &Vec<Stmt>)> = vec![(cond, then)];
            for (c, b) in elifs {
                branches.push((c, b));
            }
            let end = ctx.lbl("if.end");
            let mut all_term = true;
            for (i, (c, body)) in branches.iter().enumerate() {
                if i > 0 {
                    ctx.var_types = before_types.clone();
                }
                let v = gen_expr(c, ctx, out)?;
                let nz = ctx.reg();
                let _ = writeln!(out, "  {nz} = icmp ne i64 {v}, 0");
                let this = ctx.lbl("if.then");
                let next = ctx.lbl("if.next");
                let _ = writeln!(out, "  br i1 {nz}, label %{this}, label %{next}");
                let _ = writeln!(out, "{this}:");
                let term = gen_block(body, ctx, out)?;
                if !term {
                    let _ = writeln!(out, "  br label %{end}");
                    all_term = false;
                }
                let _ = writeln!(out, "{next}:");
                if i + 1 == branches.len() {
                    ctx.var_types = before_types.clone();
                    match els {
                        Some(b) => {
                            let term = gen_block(b, ctx, out)?;
                            if !term {
                                let _ = writeln!(out, "  br label %{end}");
                                all_term = false;
                            }
                        }
                        None => {
                            let _ = writeln!(out, "  br label %{end}");
                            all_term = false;
                        }
                    }
                }
            }
            let _ = writeln!(out, "{end}:");
            ctx.keep_only_stable_var_types(&before_types);
            Ok(all_term)
        }
        Stmt::While { cond, body } => {
            let before_types = ctx.var_types.clone();
            let head = ctx.lbl("while.head");
            let body_l = ctx.lbl("while.body");
            let end = ctx.lbl("while.end");
            let _ = writeln!(out, "  br label %{head}");
            let _ = writeln!(out, "{head}:");
            let v = gen_expr(cond, ctx, out)?;
            let nz = ctx.reg();
            let _ = writeln!(out, "  {nz} = icmp ne i64 {v}, 0");
            let _ = writeln!(out, "  br i1 {nz}, label %{body_l}, label %{end}");
            let _ = writeln!(out, "{body_l}:");
            ctx.break_lbl.push(end.clone());
            ctx.cont_lbl.push(head.clone());
            let term = gen_block(body, ctx, out)?;
            ctx.break_lbl.pop();
            ctx.cont_lbl.pop();
            if !term {
                let _ = writeln!(out, "  br label %{head}");
            }
            let _ = writeln!(out, "{end}:");
            ctx.keep_only_stable_var_types(&before_types);
            Ok(false)
        }
        Stmt::Break => {
            let l = ctx
                .break_lbl
                .last()
                .ok_or_else(|| "freestanding subset: `break` outside a loop".to_string())?;
            let _ = writeln!(out, "  br label %{l}");
            Ok(true)
        }
        Stmt::Continue => {
            let l = ctx
                .cont_lbl
                .last()
                .ok_or_else(|| "freestanding subset: `continue` outside a loop".to_string())?;
            let _ = writeln!(out, "  br label %{l}");
            Ok(true)
        }
        Stmt::For { .. } => Err(
            "freestanding subset: `for` is not supported; use `while` with an explicit index"
                .into(),
        ),
        Stmt::Unsafe(body) => gen_block(body, ctx, out),
        Stmt::Try { .. } | Stmt::Raise(_) => {
            Err("freestanding subset does not support exceptions".into())
        }
    }
}

fn int_to_ptr(v: &str, ctx: &mut Ctx, out: &mut String) -> String {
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

fn ptr_to_int(p: &str, ctx: &mut Ctx, out: &mut String) -> String {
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

fn gen_caccess_addr(
    acc: &ResolvedCAccess,
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<String, String> {
    let base_v = gen_expr(&acc.base, ctx, out)?;
    let mut p = int_to_ptr(&base_v, ctx, out);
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

fn gen_caccess_load(
    acc: &ResolvedCAccess,
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<String, String> {
    if matches!(acc.ty, CType::Struct(_) | CType::Array(_, _)) {
        return Err("freestanding: cannot read C aggregate as scalar".into());
    }
    let a = gen_caccess_addr(acc, ctx, out)?;
    let vol = if acc.is_volatile { " volatile" } else { "" };
    let align = if acc.is_volatile { "" } else { ", align 1" };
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
        CType::Ptr(_) => {
            let v = ctx.reg();
            let _ = writeln!(out, "  {v} = load{vol} ptr, ptr {a}{align}");
            Ok(ptr_to_int(&v, ctx, out))
        }
        CType::F32 | CType::F64 => {
            Err("freestanding subset does not support floating-point C fields".into())
        }
        CType::Struct(_) | CType::Array(_, _) => unreachable!(),
    }
}

fn gen_caccess_store(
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
    let align = if acc.is_volatile { "" } else { ", align 1" };
    match &acc.ty {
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
        CType::Ptr(_) => {
            let pv = int_to_ptr(v, ctx, out);
            let _ = writeln!(out, "  store{vol} ptr {pv}, ptr {a}{align}");
        }
        CType::F32 | CType::F64 => {
            return Err("freestanding subset does not support floating-point C fields".into());
        }
        CType::Struct(_) | CType::Array(_, _) => unreachable!(),
    }
    Ok(())
}

fn check_arity(what: &str, got: usize, want: usize) -> Result<(), String> {
    if got == want {
        Ok(())
    } else {
        Err(format!("freestanding: {what} expects {want} argument(s), got {got}"))
    }
}

fn gen_intrinsic(
    module: &str,
    name: &str,
    args: &[Expr],
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<String, String> {
    match (module, name) {
        ("cpu", "hlt") => {
            check_arity("cpu.hlt", args.len(), 0)?;
            out.push_str("  call void asm sideeffect \"hlt\", \"~{dirflag},~{fpsr},~{flags}\"()\n");
            Ok("0".into())
        }
        ("cpu", "cli") => {
            check_arity("cpu.cli", args.len(), 0)?;
            out.push_str("  call void asm sideeffect \"cli\", \"~{dirflag},~{fpsr},~{flags}\"()\n");
            Ok("0".into())
        }
        ("cpu", "sti") => {
            check_arity("cpu.sti", args.len(), 0)?;
            out.push_str("  call void asm sideeffect \"sti\", \"~{dirflag},~{fpsr},~{flags}\"()\n");
            Ok("0".into())
        }
        ("cpu", "pause") => {
            check_arity("cpu.pause", args.len(), 0)?;
            out.push_str("  call void asm sideeffect \"pause\", \"~{dirflag},~{fpsr},~{flags}\"()\n");
            Ok("0".into())
        }
        ("io", "in8" | "in16" | "in32") => {
            check_arity(&format!("io.{name}"), args.len(), 1)?;
            let port = gen_expr(&args[0], ctx, out)?;
            let p16 = ctx.reg();
            let _ = writeln!(out, "  {p16} = trunc i64 {port} to i16");
            let raw = ctx.reg();
            let (ty, op, reg) = match name {
                "in8" => ("i8", "inb", "{al}"),
                "in16" => ("i16", "inw", "{ax}"),
                _ => ("i32", "inl", "{eax}"),
            };
            let _ = writeln!(
                out,
                "  {raw} = call {ty} asm sideeffect \"{op} $1, $0\", \"={reg},{{dx}},~{{dirflag}},~{{fpsr}},~{{flags}}\"(i16 {p16})"
            );
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = zext {ty} {raw} to i64");
            Ok(r)
        }
        ("io", "out8" | "out16" | "out32") => {
            check_arity(&format!("io.{name}"), args.len(), 2)?;
            let port = gen_expr(&args[0], ctx, out)?;
            let val = gen_expr(&args[1], ctx, out)?;
            let p16 = ctx.reg();
            let _ = writeln!(out, "  {p16} = trunc i64 {port} to i16");
            let (ty, op, reg) = match name {
                "out8" => ("i8", "outb", "{al}"),
                "out16" => ("i16", "outw", "{ax}"),
                _ => ("i32", "outl", "{eax}"),
            };
            let v = ctx.reg();
            let _ = writeln!(out, "  {v} = trunc i64 {val} to {ty}");
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"{op} $0, $1\", \"{reg},{{dx}},~{{dirflag}},~{{fpsr}},~{{flags}}\"({ty} {v}, i16 {p16})"
            );
            Ok("0".into())
        }
        ("mem", "null") => {
            check_arity("mem.null", args.len(), 0)?;
            Ok("0".into())
        }
        ("mem", "fence") => {
            check_arity("mem.fence", args.len(), 0)?;
            out.push_str("  fence seq_cst\n");
            Ok("0".into())
        }
        ("mem", "copy") => {
            check_arity("mem.copy", args.len(), 3)?;
            let d = gen_expr(&args[0], ctx, out)?;
            let s = gen_expr(&args[1], ctx, out)?;
            let n = gen_expr(&args[2], ctx, out)?;
            let dp = int_to_ptr(&d, ctx, out);
            let sp = int_to_ptr(&s, ctx, out);
            let pos = ctx.reg();
            let _ = writeln!(out, "  {pos} = icmp sgt i64 {n}, 0");
            let sz64 = ctx.reg();
            let _ = writeln!(out, "  {sz64} = select i1 {pos}, i64 {n}, i64 0");
            let pty = ctx.ptr_int_ty();
            let sz = if ctx.ptr_size == 4 {
                let t = ctx.reg();
                let _ = writeln!(out, "  {t} = trunc i64 {sz64} to i32");
                t
            } else {
                sz64
            };
            let sym = format!("llvm.memmove.p0.p0.{pty}");
            ctx.need(&sym, &format!("void @{sym}(ptr, ptr, {pty}, i1)"));
            let _ = writeln!(out, "  call void @{sym}(ptr {dp}, ptr {sp}, {pty} {sz}, i1 false)");
            Ok("0".into())
        }
        ("mem", "set") => {
            check_arity("mem.set", args.len(), 3)?;
            let d = gen_expr(&args[0], ctx, out)?;
            let b = gen_expr(&args[1], ctx, out)?;
            let n = gen_expr(&args[2], ctx, out)?;
            let dp = int_to_ptr(&d, ctx, out);
            let b8 = ctx.reg();
            let _ = writeln!(out, "  {b8} = trunc i64 {b} to i8");
            let pos = ctx.reg();
            let _ = writeln!(out, "  {pos} = icmp sgt i64 {n}, 0");
            let sz64 = ctx.reg();
            let _ = writeln!(out, "  {sz64} = select i1 {pos}, i64 {n}, i64 0");
            let pty = ctx.ptr_int_ty();
            let sz = if ctx.ptr_size == 4 {
                let t = ctx.reg();
                let _ = writeln!(out, "  {t} = trunc i64 {sz64} to i32");
                t
            } else {
                sz64
            };
            let sym = format!("llvm.memset.p0.{pty}");
            ctx.need(&sym, &format!("void @{sym}(ptr, i8, {pty}, i1)"));
            let _ = writeln!(out, "  call void @{sym}(ptr {dp}, i8 {b8}, {pty} {sz}, i1 false)");
            Ok("0".into())
        }
        ("mem", "alloc" | "realloc" | "free") => {
            Err(format!("freestanding build: mem.{name} requires a heap allocator and is unavailable without a runtime"))
        }
        ("mem", _) => {
            if let Some(ty) = name.strip_prefix("vread_").or_else(|| name.strip_prefix("read_")) {
                check_arity(&format!("mem.{name}"), args.len(), 1)?;
                let volatile = name.starts_with("vread_");
                let vol = if volatile { " volatile" } else { "" };
                let align = if volatile { "" } else { ", align 1" };
                let a = gen_expr(&args[0], ctx, out)?;
                let p = int_to_ptr(&a, ctx, out);
                match ty {
                    "i8" | "u8" => {
                        let v = ctx.reg();
                        let _ = writeln!(out, "  {v} = load{vol} i8, ptr {p}{align}");
                        let r = ctx.reg();
                        let op = if ty == "i8" { "sext" } else { "zext" };
                        let _ = writeln!(out, "  {r} = {op} i8 {v} to i64");
                        return Ok(r);
                    }
                    "i16" | "u16" => {
                        let v = ctx.reg();
                        let _ = writeln!(out, "  {v} = load{vol} i16, ptr {p}{align}");
                        let r = ctx.reg();
                        let op = if ty == "i16" { "sext" } else { "zext" };
                        let _ = writeln!(out, "  {r} = {op} i16 {v} to i64");
                        return Ok(r);
                    }
                    "i32" | "u32" => {
                        let v = ctx.reg();
                        let _ = writeln!(out, "  {v} = load{vol} i32, ptr {p}{align}");
                        let r = ctx.reg();
                        let op = if ty == "i32" { "sext" } else { "zext" };
                        let _ = writeln!(out, "  {r} = {op} i32 {v} to i64");
                        return Ok(r);
                    }
                    "i64" | "u64" => {
                        let v = ctx.reg();
                        let _ = writeln!(out, "  {v} = load{vol} i64, ptr {p}{align}");
                        return Ok(v);
                    }
                    "ptr" => {
                        let v = ctx.reg();
                        let _ = writeln!(out, "  {v} = load{vol} ptr, ptr {p}{align}");
                        return Ok(ptr_to_int(&v, ctx, out));
                    }
                    _ => {}
                }
            }
            if let Some(ty) = name.strip_prefix("vwrite_").or_else(|| name.strip_prefix("write_")) {
                check_arity(&format!("mem.{name}"), args.len(), 2)?;
                let volatile = name.starts_with("vwrite_");
                let vol = if volatile { " volatile" } else { "" };
                let align = if volatile { "" } else { ", align 1" };
                let a = gen_expr(&args[0], ctx, out)?;
                let val = gen_expr(&args[1], ctx, out)?;
                let p = int_to_ptr(&a, ctx, out);
                match ty {
                    "i8" | "u8" => {
                        let t = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {val} to i8");
                        let _ = writeln!(out, "  store{vol} i8 {t}, ptr {p}{align}");
                        return Ok("0".into());
                    }
                    "i16" | "u16" => {
                        let t = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {val} to i16");
                        let _ = writeln!(out, "  store{vol} i16 {t}, ptr {p}{align}");
                        return Ok("0".into());
                    }
                    "i32" | "u32" => {
                        let t = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {val} to i32");
                        let _ = writeln!(out, "  store{vol} i32 {t}, ptr {p}{align}");
                        return Ok("0".into());
                    }
                    "i64" | "u64" => {
                        let _ = writeln!(out, "  store{vol} i64 {val}, ptr {p}{align}");
                        return Ok("0".into());
                    }
                    "ptr" => {
                        let pv = int_to_ptr(&val, ctx, out);
                        let _ = writeln!(out, "  store{vol} ptr {pv}, ptr {p}{align}");
                        return Ok("0".into());
                    }
                    _ => {}
                }
            }
            Err(format!("freestanding: unsupported intrinsic 'mem.{name}'"))
        }
        _ => Err(format!("freestanding: unsupported method call '{module}.{name}'")),
    }
}

fn gen_expr(e: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
    match e {
        Expr::Int(n) => Ok(crate::ast::wrap48(*n).to_string()),
        Expr::Bool(b) => Ok(if *b { "1" } else { "0" }.into()),
        Expr::Nil => Ok("0".into()),
        Expr::Ident(n) => {
            let slot = ctx.slot(n, out);
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
            Ok(r)
        }
        Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
            let n = cabi::eval_layout_intrinsic(e, ctx.cabi, &HashMap::new())?
                .ok_or_else(|| "freestanding: failed to evaluate layout intrinsic".to_string())?;
            Ok(crate::ast::wrap48(n).to_string())
        }
        Expr::Deref(_) => match cabi::resolve_access(e, ctx.cabi, &ctx.var_types)? {
            Some(acc) => gen_caccess_load(&acc, ctx, out),
            None => Err("freestanding: dereference '*' requires a typed pointer (*T)".into()),
        },
        Expr::Field { .. } | Expr::Index { .. } => {
            match cabi::resolve_access(e, ctx.cabi, &ctx.var_types)? {
                Some(acc) => gen_caccess_load(&acc, ctx, out),
                None => Err("freestanding: field/index read requires a typed C pointer (*T)".into()),
            }
        }
        Expr::Unary {
            op: UnOp::Neg,
            expr,
        } => {
            let v = gen_expr(expr, ctx, out)?;
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = sub i64 0, {v}");
            Ok(wrap48(r, ctx, out))
        }
        Expr::Unary {
            op: UnOp::BitNot,
            expr,
        } => {
            let v = gen_expr(expr, ctx, out)?;
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = xor i64 {v}, -1");
            Ok(wrap48(r, ctx, out))
        }
        Expr::Unary {
            op: UnOp::Not,
            expr,
        } => {
            let v = gen_expr(expr, ctx, out)?;
            let c = ctx.reg();
            let _ = writeln!(out, "  {c} = icmp eq i64 {v}, 0");
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = zext i1 {c} to i64");
            Ok(r)
        }
        Expr::Binary { op: BinOp::And, lhs, rhs } => {
            let a = gen_expr(lhs, ctx, out)?;
            let c1 = ctx.reg();
            let _ = writeln!(out, "  {c1} = icmp ne i64 {a}, 0");
            let res_slot = ctx.reg();
            let _ = writeln!(out, "  {res_slot} = alloca i64");
            let rhs_l = ctx.lbl("and.rhs");
            let false_l = ctx.lbl("and.false");
            let end_l = ctx.lbl("and.end");
            let _ = writeln!(out, "  br i1 {c1}, label %{rhs_l}, label %{false_l}");
            let _ = writeln!(out, "{false_l}:");
            let _ = writeln!(out, "  store i64 0, ptr {res_slot}");
            let _ = writeln!(out, "  br label %{end_l}");
            let _ = writeln!(out, "{rhs_l}:");
            let b = gen_expr(rhs, ctx, out)?;
            let c2 = ctx.reg();
            let _ = writeln!(out, "  {c2} = icmp ne i64 {b}, 0");
            let z2 = ctx.reg();
            let _ = writeln!(out, "  {z2} = zext i1 {c2} to i64");
            let _ = writeln!(out, "  store i64 {z2}, ptr {res_slot}");
            let _ = writeln!(out, "  br label %{end_l}");
            let _ = writeln!(out, "{end_l}:");
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = load i64, ptr {res_slot}");
            Ok(r)
        }
        Expr::Binary { op: BinOp::Or, lhs, rhs } => {
            let a = gen_expr(lhs, ctx, out)?;
            let c1 = ctx.reg();
            let _ = writeln!(out, "  {c1} = icmp ne i64 {a}, 0");
            let res_slot = ctx.reg();
            let _ = writeln!(out, "  {res_slot} = alloca i64");
            let true_l = ctx.lbl("or.true");
            let rhs_l = ctx.lbl("or.rhs");
            let end_l = ctx.lbl("or.end");
            let _ = writeln!(out, "  br i1 {c1}, label %{true_l}, label %{rhs_l}");
            let _ = writeln!(out, "{true_l}:");
            let _ = writeln!(out, "  store i64 1, ptr {res_slot}");
            let _ = writeln!(out, "  br label %{end_l}");
            let _ = writeln!(out, "{rhs_l}:");
            let b = gen_expr(rhs, ctx, out)?;
            let c2 = ctx.reg();
            let _ = writeln!(out, "  {c2} = icmp ne i64 {b}, 0");
            let z2 = ctx.reg();
            let _ = writeln!(out, "  {z2} = zext i1 {c2} to i64");
            let _ = writeln!(out, "  store i64 {z2}, ptr {res_slot}");
            let _ = writeln!(out, "  br label %{end_l}");
            let _ = writeln!(out, "{end_l}:");
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = load i64, ptr {res_slot}");
            Ok(r)
        }
        Expr::Binary { op, lhs, rhs } => {
            let a = gen_expr(lhs, ctx, out)?;
            let b = gen_expr(rhs, ctx, out)?;
            let r = ctx.reg();
            match op {
                BinOp::Add | BinOp::Sub | BinOp::Mul => {
                    let opn = match op {
                        BinOp::Add => "add",
                        BinOp::Sub => "sub",
                        _ => "mul",
                    };
                    let _ = writeln!(out, "  {r} = {opn} i64 {a}, {b}");
                    Ok(wrap48(r, ctx, out))
                }
                BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                    let opn = match op {
                        BinOp::BitAnd => "and",
                        BinOp::BitOr => "or",
                        _ => "xor",
                    };
                    let _ = writeln!(out, "  {r} = {opn} i64 {a}, {b}");
                    Ok(wrap48(r, ctx, out))
                }
                BinOp::Shl | BinOp::Shr => {
                    let is_shr = matches!(op, BinOp::Shr);
                    let opn = if is_shr { "ashr" } else { "shl" };
                    let in_range = ctx.reg();
                    let _ = writeln!(out, "  {in_range} = icmp ult i64 {b}, 48");
                    let safe_b = ctx.reg();
                    let _ = writeln!(out, "  {safe_b} = select i1 {in_range}, i64 {b}, i64 0");
                    let shifted = ctx.reg();
                    let _ = writeln!(out, "  {shifted} = {opn} i64 {a}, {safe_b}");
                    let wrapped = wrap48(shifted, ctx, out);
                    let fallback = if is_shr {
                        let sgn = ctx.reg();
                        let _ = writeln!(out, "  {sgn} = ashr i64 {a}, 63");
                        sgn
                    } else {
                        "0".to_string()
                    };
                    let _ = writeln!(out, "  {r} = select i1 {in_range}, i64 {wrapped}, i64 {fallback}");
                    Ok(r)
                }
                BinOp::Div | BinOp::Mod => {
                    if ctx.target == TARGET_WIN_DRIVER {
                        let opn = if matches!(op, BinOp::Div) { "sdiv" } else { "srem" };
                        let _ = writeln!(out, "  {r} = {opn} i64 {a}, {b}");
                        Ok(wrap48(r, ctx, out))
                    } else {
                        Err(
                            "freestanding i686 subset: i64 division/modulo needs compiler-rt helpers that are not linked; use +, -, *, or a subtraction loop"
                                .into(),
                        )
                    }
                }
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    let cc = match op {
                        BinOp::Eq => "eq",
                        BinOp::Ne => "ne",
                        BinOp::Lt => "slt",
                        BinOp::Le => "sle",
                        BinOp::Gt => "sgt",
                        _ => "sge",
                    };
                    let _ = writeln!(out, "  {r} = icmp {cc} i64 {a}, {b}");
                    let z = ctx.reg();
                    let _ = writeln!(out, "  {z} = zext i1 {r} to i64");
                    Ok(z)
                }
                _ => Err(format!(
                    "freestanding subset: operator {:?} is not supported",
                    op
                )),
            }
        }
        Expr::Method { obj, name, args } => {
            if let Expr::Ident(m) = &**obj {
                if matches!(m.as_str(), "mem" | "io" | "cpu") {
                    return gen_intrinsic(m, name, args, ctx, out);
                }
            }
            Err("freestanding subset: only `mem.*`, `io.*`, and `cpu.*` intrinsics are supported".into())
        }
        Expr::Call { callee, args } => {
            let Expr::Ident(name) = &**callee else {
                return Err("freestanding subset: only direct calls to named functions".into());
            };
            let Some(f) = ctx.fns.get(name) else {
                return Err(format!(
                    "freestanding subset: call to unknown function '{name}' (runtime builtins are unavailable)"
                ));
            };
            if f.params.len() != args.len() {
                return Err(format!(
                    "freestanding subset: '{name}' expects {} argument(s), got {}",
                    f.params.len(),
                    args.len()
                ));
            }
            let mut vals = Vec::new();
            for a in args {
                vals.push(gen_expr(a, ctx, out)?);
            }
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {r} = call i64 @fs_{}({})",
                name,
                vals.iter()
                    .map(|v| format!("i64 {v}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            Ok(r)
        }
        Expr::IfElse { .. } => Err("freestanding subset: expression-form `if` is not supported".into()),
        _ => Err(
            "freestanding subset: only integer/bool/pointer expressions, repr(C) accesses, intrinsics, calls, and `if`/`while` are supported"
                .into(),
        ),
    }
}

fn wrap48(v: String, ctx: &mut Ctx, out: &mut String) -> String {
    let m = ctx.reg();
    let _ = writeln!(out, "  {m} = and i64 {v}, 281474976710655");
    let s = ctx.reg();
    let _ = writeln!(out, "  {s} = shl i64 {m}, 16");
    let r = ctx.reg();
    let _ = writeln!(out, "  {r} = ashr i64 {s}, 16");
    r
}

/// `_start` shim. The Multiboot header lets QEMU load the ELF directly; the
/// function result is sent to QEMU's isa-debug-exit port, whose process exit
/// code is `(value << 1) | 1`.
pub fn start_asm() -> &'static str {
    r#".file "lumen-freestanding-start"
.intel_syntax noprefix
.section .multiboot,"a"
.align 4
.long 0x1BADB002
.long 0
.long -(0x1BADB002)

.section .bss
.align 16
stack_bottom:
.skip 65536
stack_top:

.section .text
.globl _start
_start:
    mov esp, offset stack_top
    call fs_entry
    mov edx, eax
    out 0xf4, eax
1:  hlt
    jmp 1b
"#
}

pub fn linker_script() -> &'static str {
    r#"ENTRY(_start)
SECTIONS {
  . = 1M;
  .text : { *(.multiboot) *(.text .text.*) }
  .rodata : { *(.rodata .rodata.*) }
  .data : { *(.data .data.*) }
  .bss : { *(.bss .bss.*) *(COMMON) }
}
"#
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ir(src: &str) -> Result<String, String> {
        let prog = crate::parse_program(src).expect("parse");
        generate_ir(&prog)
    }

    fn ir_target(src: &str, target: &str) -> Result<String, String> {
        let prog = crate::parse_program(src).expect("parse");
        generate_ir_for_target(&prog, target)
    }

    #[test]
    fn emits_entry_and_wraps_arithmetic() {
        let s = ir("fn entry() -> i64:\n    let x = 2\n    return x * 3\n").unwrap();
        assert!(s.contains("define i64 @fs_entry()"));
        assert!(s.contains("target triple = \"i686-unknown-none\""));
        assert!(s.contains("and i64"));
        assert!(s.contains("ashr i64"));
        assert!(s.contains("ret i64"));
    }

    #[test]
    fn supports_while_and_calls() {
        let s = ir(
            "fn fib(n: i64) -> i64:\n    let a = 0\n    let b = 1\n    let i = 0\n    while i < n:\n        let t = a + b\n        a = b\n        b = t\n        i = i + 1\n    return a\nfn entry() -> i64:\n    return fib(10)\n",
        )
        .unwrap();
        assert!(s.contains("while.head"));
        assert!(s.contains("call i64 @fs_fib(i64 10)"));
    }

    #[test]
    fn rejects_runtime_features_with_source_level_errors() {
        assert!(ir("fn entry() -> i64:\n    print(1)\n    return 0\n")
            .unwrap_err()
            .contains("runtime builtins"));
        assert!(ir("fn entry() -> i64:\n    return str(1)\n")
            .unwrap_err()
            .contains("runtime builtins"));
        assert!(ir("fn entry() -> i64:\n    return 1\nprint(\"top\")\n")
            .unwrap_err()
            .contains("top-level"));
        assert!(ir("fn f(x: f64) -> i64:\n    return 1\nfn entry() -> i64:\n    return 0\n")
            .unwrap_err()
            .contains("must be `i64`"));
    }

    #[test]
    fn requires_entry() {
        assert!(ir("fn main() -> i64:\n    return 0\n")
            .unwrap_err()
            .contains("requires `fn entry"));
    }

    #[test]
    fn baremetal_mmio_io_cpu_and_win_driver_ir() {
        let bare = ir(concat!(
            "repr(C) struct Vga:\n",
            "    volatile cell: u16\n",
            "fn entry() -> i64:\n",
            "    unsafe:\n",
            "        let v: *Vga = 0xB8000\n",
            "        v.cell = 0x0F41\n",
            "        io.out8(0x3F8, 65)\n",
            "        let st = io.in8(0x3FD)\n",
            "        mem.fence()\n",
            "        cpu.pause()\n",
            "        return st + sizeof(*u8)\n",
        ))
        .unwrap();
        assert!(bare.contains("store volatile i16"));
        assert!(bare.contains("outb"));
        assert!(bare.contains("inb"));
        assert!(bare.contains("fence seq_cst"));
        assert!(bare.contains("\"pause\""));
        assert!(bare.contains("4"));

        let drv = ir_target(
            concat!(
                "repr(C) struct DriverObject:\n",
                "    typ: i16\n",
                "    size: i16\n",
                "    volatile flags: u32\n",
                "export fn DriverEntry(drv: *DriverObject, reg: ptr) -> i32:\n",
                "    unsafe:\n",
                "        drv.flags = 1\n",
                "        mem.fence()\n",
                "    return 0\n",
            ),
            TARGET_WIN_DRIVER,
        )
        .unwrap();
        assert!(drv.contains("target triple = \"x86_64-pc-windows-msvc\""));
        assert!(drv.contains("define i32 @DriverEntry(ptr %a0, ptr %a1)"));
        assert!(drv.contains("store volatile i32"));
        assert!(drv.contains("fence seq_cst"));

        assert!(ir("fn entry() -> i64:\n    return 0\n").is_ok());
        assert!(ir_target("fn entry() -> i64:\n    return 0\n", "x86_64-unknown-none")
            .unwrap_err()
            .contains("unsupported freestanding target"));
    }
}
