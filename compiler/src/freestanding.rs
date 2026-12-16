//! Freestanding bare-metal, OS kernel, UEFI, and Windows kernel-driver LLVM IR backend.
//!
//! Targets:
//! - `i686-unknown-none`: 32-bit Multiboot ELF bare-metal images (requires `fn entry() -> i64`).
//! - `x86_64-unknown-none`: 64-bit x86-64 OS kernel ELF/Multiboot long-mode images (`kmain` or `entry`).
//! - `aarch64-unknown-none`: 64-bit ARM AArch64 OS kernel ELF images (`kmain` or `entry`).
//! - `x86_64-pc-windows-msvc`: 64-bit native Windows kernel drivers `.sys` (requires `DriverEntry`).
//! - `x86_64-unknown-uefi`: 64-bit UEFI `.efi` applications (requires `efi_main`).
//!
//! No GC, no libc, no runtime allocation: values are full-width 64-bit machine integers,
//! booleans, and pointers (without 48-bit truncation), supporting `repr(C)` structs/unions/impl,
//! `static [mut]`, `extern` FFI (with `dllimport` for `.sys`), volatile MMIO, `mem.*`, `io.*`,
//! `cpu.*`, `atomic.*`, and inline `asm(...)`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;

use crate::ast::{ArrayLen, BinOp, Expr, ExternFn, FnDef, Item, Program, Stmt, Type, UnOp};
use crate::cabi::{self, CLayout, CType, ResolvedCAccess};

/// 32-bit bare-metal Multiboot ELF target (i686).
pub const TARGET: &str = "i686-unknown-none";

/// 64-bit x86-64 OS kernel ELF target.
pub const TARGET_X86_64: &str = "x86_64-unknown-none";

/// 64-bit AArch64 OS kernel ELF target.
pub const TARGET_AARCH64: &str = "aarch64-unknown-none";

/// Native 64-bit Windows kernel driver PE target (`.sys`, `DriverEntry`).
pub const TARGET_WIN_DRIVER: &str = "x86_64-pc-windows-msvc";

/// Native 64-bit UEFI application PE target (`.efi`, `efi_main`).
pub const TARGET_UEFI: &str = "x86_64-unknown-uefi";

pub fn is_supported_target(target: &str) -> bool {
    matches!(
        target,
        t if t == TARGET
            || t == TARGET_X86_64
            || t == TARGET_AARCH64
            || t == TARGET_WIN_DRIVER
            || t == TARGET_UEFI
    )
}

pub fn ptr_size_for_target(target: &str) -> Result<usize, String> {
    if target == TARGET {
        Ok(4)
    } else if is_supported_target(target) {
        Ok(8)
    } else {
        Err(format!(
            "unsupported freestanding target '{target}' (supported: {TARGET}, {TARGET_X86_64}, {TARGET_AARCH64}, {TARGET_WIN_DRIVER}, {TARGET_UEFI})"
        ))
    }
}

pub fn generate_ir(prog: &Program) -> Result<String, String> {
    generate_ir_for_target(prog, TARGET)
}

struct FsCollect<'a> {
    fns: BTreeMap<String, &'a FnDef>,
    methods: BTreeMap<(String, String), &'a FnDef>,
    externs: BTreeMap<String, (&'a ExternFn, bool, Option<String>)>, // (ef, dllimport, abi)
    statics: Vec<(&'a str, &'a Type, &'a Expr, bool, Vec<crate::ast::Attr>)>,
}

pub fn generate_ir_for_target(prog: &Program, target: &str) -> Result<String, String> {
    let ptr_size = ptr_size_for_target(target)?;

    let mut expanded = prog.to_vec();
    crate::consts::expand_program_with_ptr_size(&mut expanded, ptr_size)?;
    cabi::expand_layout_intrinsics_with_ptr_size(&mut expanded, ptr_size)?;
    let cabi = CLayout::from_program_with_ptr_size(&expanded, ptr_size)?;
    let collected = collect(&expanded, target)?;

    if target == TARGET && !collected.fns.contains_key("entry") {
        return Err(
            "freestanding build requires `fn entry() -> i64` (its result becomes the exit code)"
                .into(),
        );
    }
    if (target == TARGET_X86_64 || target == TARGET_AARCH64)
        && !collected.fns.contains_key("kmain")
        && !collected.fns.contains_key("entry")
    {
        return Err(
            "freestanding 64-bit OS build requires `fn kmain(...)` or `fn entry() -> i64`".into(),
        );
    }
    if target == TARGET_WIN_DRIVER && !collected.fns.contains_key("DriverEntry") {
        return Err(
            "Windows driver build requires `export fn DriverEntry(...)` (or `fn DriverEntry(...)`)"
                .into(),
        );
    }
    if target == TARGET_UEFI && !collected.fns.contains_key("efi_main") {
        return Err("UEFI build requires `export fn efi_main(...)` (or `fn efi_main(...)`)".into());
    }

    let mut globals = String::new();
    let mut statics_map: HashMap<String, (String, Type)> = HashMap::new();
    for (name, ty, init_expr, mutable, attrs) in &collected.statics {
        require_fs_type(ty, &cabi, &format!("static '{name}'"))?;
        let sym = format!("fs_stat_{}", sanitize(name));
        let linkage = if *mutable {
            "internal global"
        } else {
            "internal constant"
        };
        let sec = attrs
            .iter()
            .find(|a| a.name == "section")
            .and_then(|a| a.arg.as_deref())
            .map(|s| format!(", section \"{s}\""))
            .unwrap_or_default();
        let (llty, align, init) = fs_static_init(&cabi, ty, init_expr, name)?;
        let _ = writeln!(globals, "@{sym} = {linkage} {llty} {init}, align {align}{sec}");
        statics_map.insert((*name).to_string(), (sym, (*ty).clone()));
    }

    let mut decls = String::new();
    let mut declared = HashSet::new();
    let mut c_wrappers_needed: HashSet<String> = HashSet::new();
    let mut str_count = 0usize;
    let mut bodies = String::new();

    for f in collected.fns.values() {
        let mut ctx = Ctx {
            fns: &collected.fns,
            methods: &collected.methods,
            externs: &collected.externs,
            statics: &statics_map,
            cabi: &cabi,
            target,
            ptr_size,
            locals: HashMap::new(),
            var_types: HashMap::new(),
            decls: &mut decls,
            declared: &mut declared,
            globals: &mut globals,
            str_count: &mut str_count,
            c_wrappers_needed: &mut c_wrappers_needed,
            tmp: 0,
            label: 0,
            break_lbl: Vec::new(),
            cont_lbl: Vec::new(),
        };
        bodies.push_str(&gen_fn(f, None, &mut ctx)?);
        bodies.push('\n');
        let export_this = f.exported
            || (target == TARGET_WIN_DRIVER && f.name == "DriverEntry")
            || (target == TARGET_UEFI && f.name == "efi_main")
            || ((target == TARGET_X86_64 || target == TARGET_AARCH64) && f.name == "kmain")
            || f.has_attr("interrupt");
        if export_this {
            bodies.push_str(&gen_c_export_wrapper(f, target)?);
            bodies.push('\n');
            c_wrappers_needed.remove(&f.name);
        }
    }

    // If x86_64 / aarch64 OS wrote `fn entry()` instead of `fn kmain()`, expose `@kmain` forwarding to `@fs_entry`.
    if (target == TARGET_X86_64 || target == TARGET_AARCH64) && !collected.fns.contains_key("kmain") {
        if let Some(entry_fn) = collected.fns.get("entry") {
            let mut kfn = (*entry_fn).clone();
            kfn.name = "kmain".into();
            bodies.push_str("define i64 @kmain() {\nentry:\n  %r = call i64 @fs_entry()\n  ret i64 %r\n}\n\n");
            let _ = kfn;
        }
    }

    // Emit methods on repr(C) structs.
    for ((sname, _mname), m) in &collected.methods {
        let mut ctx = Ctx {
            fns: &collected.fns,
            methods: &collected.methods,
            externs: &collected.externs,
            statics: &statics_map,
            cabi: &cabi,
            target,
            ptr_size,
            locals: HashMap::new(),
            var_types: HashMap::new(),
            decls: &mut decls,
            declared: &mut declared,
            globals: &mut globals,
            str_count: &mut str_count,
            c_wrappers_needed: &mut c_wrappers_needed,
            tmp: 0,
            label: 0,
            break_lbl: Vec::new(),
            cont_lbl: Vec::new(),
        };
        bodies.push_str(&gen_fn(m, Some(sname.as_str()), &mut ctx)?);
        bodies.push('\n');
    }

    // Emit C-ABI wrappers for internal functions whose address was taken via `&fn_name`.
    let mut emitted_wrappers: HashSet<String> = HashSet::new();
    for name in c_wrappers_needed {
        if emitted_wrappers.insert(name.clone()) {
            if let Some(f) = collected.fns.get(&name) {
                let already_exported = f.exported
                    || (target == TARGET_WIN_DRIVER && f.name == "DriverEntry")
                    || (target == TARGET_UEFI && f.name == "efi_main")
                    || ((target == TARGET_X86_64 || target == TARGET_AARCH64) && f.name == "kmain")
                    || f.has_attr("interrupt");
                if !already_exported {
                    bodies.push_str(&gen_c_export_wrapper(f, target)?);
                    bodies.push('\n');
                }
            }
        }
    }

    let mut out = String::new();
    out.push_str("; Lumen freestanding kernel/driver IR -- no runtime, no libc, no GC\n");
    out.push_str("source_filename = \"lumen-freestanding\"\n");
    let _ = writeln!(out, "target triple = \"{target}\"");
    out.push('\n');
    if !globals.is_empty() {
        out.push_str(&globals);
        out.push('\n');
    }
    if !decls.is_empty() {
        out.push_str(&decls);
        out.push('\n');
    }
    out.push_str(&bodies);
    Ok(out)
}

fn collect<'a>(prog: &'a Program, target: &str) -> Result<FsCollect<'a>, String> {
    let mut res = FsCollect {
        fns: BTreeMap::new(),
        methods: BTreeMap::new(),
        externs: BTreeMap::new(),
        statics: Vec::new(),
    };
    for item in prog {
        match item {
            Item::Fn(f) => {
                if !f.has_attr("gpu") {
                    res.fns.insert(f.name.clone(), f);
                }
            }
            Item::Struct(s) => {
                // Bare `impl Foo:` parses as `Item::Struct { fields: [], methods: [...], repr_c: false }`.
                if !s.fields.is_empty() && !s.repr_c {
                    return Err(format!(
                        "freestanding build does not support non-repr(C) managed struct '{}'",
                        s.name
                    ));
                }
                for m in &s.methods {
                    res.methods.insert((s.name.clone(), m.name.clone()), m);
                }
            }
            Item::ExternBlock(eb) => {
                let dllimport = target == TARGET_WIN_DRIVER && !eb.lib.is_empty();
                for ef in &eb.fns {
                    res.externs.insert(ef.name.clone(), (ef, dllimport, Some(eb.abi.clone())));
                }
            }
            Item::Static {
                name,
                ty,
                value,
                mutable,
                attrs,
                ..
            } => {
                res.statics
                    .push((name.as_str(), ty, value, *mutable, attrs.clone()));
            }
            Item::Const { .. }
            | Item::Trait(_)
            | Item::Enum(_)
            | Item::TypeAlias { .. }
            | Item::Stmt(Stmt::SrcLine(_))
            | Item::Import(_) => {}
            Item::Stmt(_) => {
                return Err(
                    "freestanding build does not support top-level statements; put code in `entry`, `kmain`, `efi_main`, or `DriverEntry`"
                        .into(),
                );
            }
        }
    }
    Ok(res)
}

fn fs_scalar_llty(ty: &Type) -> Result<(&'static str, usize), String> {
    match ty {
        Type::Named(n) => match n.as_str() {
            "i8" | "u8" => Ok(("i8", 1)),
            "bool" => Ok(("i8", 1)),
            "i16" | "u16" => Ok(("i16", 2)),
            "i32" | "u32" => Ok(("i32", 4)),
            "i64" | "u64" | "int" => Ok(("i64", 8)),
            "ptr" => Ok(("ptr", 8)),
            _ => Err(format!("freestanding static: unsupported scalar type '{n}'")),
        },
        Type::Ptr(_) | Type::FnPtr { .. } => Ok(("ptr", 8)),
        other => Err(format!("freestanding static: unsupported type {other:?}")),
    }
}

fn fs_static_init(
    cabi: &CLayout,
    ty: &Type,
    val: &Expr,
    name: &str,
) -> Result<(String, usize, String), String> {
    if matches!(val, Expr::Zeroed) {
        if let Ok(ct) = cabi.resolve_type(ty) {
            let sz = ct.size(cabi);
            let align = ct.align(cabi).max(1);
            return Ok((format!("[{sz} x i8]"), align, "zeroinitializer".into()));
        }
        let (llty, align) = fs_scalar_llty(ty)?;
        let init = if llty == "ptr" { "null" } else { "0" };
        return Ok((llty.to_string(), align, init.to_string()));
    }
    let (llty, align) = fs_scalar_llty(ty)?;
    let init = match val {
        Expr::Int(n) => {
            if llty == "ptr" {
                if *n == 0 {
                    "null".into()
                } else {
                    format!("inttoptr (i64 {n} to ptr)")
                }
            } else {
                n.to_string()
            }
        }
        Expr::Bool(b) => if *b { "1" } else { "0" }.into(),
        Expr::Nil => {
            if llty == "ptr" {
                "null".into()
            } else {
                "0".into()
            }
        }
        _ => {
            return Err(format!(
                "freestanding static '{name}': initializer must be a constant scalar or zeroed()"
            ))
        }
    };
    Ok((llty.to_string(), align, init))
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
        Type::Named(n) => {
            matches!(
                n.as_str(),
                "i64" | "u64" | "i32" | "u32" | "i16" | "u16" | "i8" | "u8" | "int" | "bool" | "ptr"
            ) || cabi.get(n).is_some()
        }
        Type::Ptr(inner) => cabi.resolve_type(inner).is_ok() || is_allowed_ptr_target(inner),
        Type::Array(elem, ArrayLen::Lit(_)) => cabi.resolve_type(elem).is_ok(),
        Type::FnPtr { .. } => true,
        Type::Array(_, _)
        | Type::Slice(_)
        | Type::Dynamic
        | Type::Generic(_, _)
        | Type::Optional(_)
        | Type::Tuple(_) => false,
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
        Type::Ptr(_) | Type::FnPtr { .. } => "ptr",
        Type::Named(n) if n == "ptr" => "ptr",
        _ => "i64",
    }
}

fn fs_abi_cc(abi: Option<&str>, target: &str) -> &'static str {
    match abi {
        Some("win64") | Some("system") if target != TARGET => "win64cc ",
        Some("sysv64") => "x86_64_sysvcc ",
        _ => {
            if target == TARGET_UEFI {
                "win64cc "
            } else {
                ""
            }
        }
    }
}

struct Ctx<'a> {
    fns: &'a BTreeMap<String, &'a FnDef>,
    methods: &'a BTreeMap<(String, String), &'a FnDef>,
    externs: &'a BTreeMap<String, (&'a ExternFn, bool, Option<String>)>,
    statics: &'a HashMap<String, (String, Type)>,
    cabi: &'a CLayout,
    target: &'a str,
    ptr_size: usize,
    locals: HashMap<String, String>,
    var_types: HashMap<String, Type>,
    decls: &'a mut String,
    declared: &'a mut HashSet<String>,
    globals: &'a mut String,
    str_count: &'a mut usize,
    c_wrappers_needed: &'a mut HashSet<String>,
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

    fn add_bytes_global(&mut self, bytes: &[u8]) -> String {
        let g = format!("@.fs_bstr{}", *self.str_count);
        *self.str_count += 1;
        let mut enc = String::with_capacity(bytes.len() * 3);
        for &b in bytes {
            if (0x20..=0x7e).contains(&b) && b != b'\\' && b != b'"' {
                enc.push(b as char);
            } else {
                let _ = write!(enc, "\\{b:02X}");
            }
        }
        let n = bytes.len();
        let _ = writeln!(
            self.globals,
            "{g} = private unnamed_addr constant [{n} x i8] c\"{enc}\", align 1"
        );
        g
    }

    fn add_utf16_global(&mut self, units: &[u16]) -> String {
        let g = format!("@.fs_ustr{}", *self.str_count);
        *self.str_count += 1;
        let elems: Vec<String> = units.iter().map(|u| format!("i16 {u}")).collect();
        let n = units.len();
        let _ = writeln!(
            self.globals,
            "{g} = private unnamed_addr constant [{n} x i16] [{}], align 2",
            elems.join(", ")
        );
        g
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

    fn is_unsigned_expr(&self, e: &Expr) -> bool {
        match e {
            Expr::Ident(n) => matches!(
                self.var_types.get(n),
                Some(Type::Named(t)) if matches!(t.as_str(), "u8" | "u16" | "u32" | "u64" | "ptr")
            ) || matches!(
                self.var_types.get(n),
                Some(Type::Ptr(_) | Type::FnPtr { .. })
            ),
            Expr::Cast { ty, .. } => matches!(
                ty,
                Type::Named(t) if matches!(t.as_str(), "u8" | "u16" | "u32" | "u64" | "ptr")
            ) || matches!(ty, Type::Ptr(_) | Type::FnPtr { .. }),
            Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_) => {
                cabi::resolve_access(e, self.cabi, &self.var_types)
                    .ok()
                    .flatten()
                    .is_some_and(|a| {
                        matches!(
                            a.ty,
                            CType::U8 | CType::U16 | CType::U32 | CType::U64 | CType::Ptr(_) | CType::FnPtr
                        )
                    })
            }
            _ => false,
        }
    }
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

fn msym(s: &str, m: &str) -> String {
    format!("fs_{}__{}", sanitize(s), sanitize(m))
}

fn gen_c_export_wrapper(f: &FnDef, target: &str) -> Result<String, String> {
    let is_intr = f.has_attr("interrupt");
    let ret_ty = if is_intr { "void" } else { c_abi_llty(&f.ret) };
    let cc = if is_intr {
        "x86_intrcc "
    } else {
        fs_abi_cc(f.abi.as_deref(), target)
    };
    let naked = if f.has_attr("naked") { " naked" } else { "" };
    let sec = f
        .attr_arg("section")
        .map(|s| format!(" section \"{s}\""))
        .unwrap_or_default();

    let params: Vec<String> = f
        .params
        .iter()
        .enumerate()
        .map(|(i, p)| format!("{} %a{i}", c_abi_llty(&p.ty)))
        .collect();

    let mut out = String::new();
    let _ = writeln!(
        out,
        "define {cc}{ret_ty} @{}({}){naked}{sec} {{",
        f.name,
        params.join(", ")
    );
    out.push_str("entry:\n");
    let mut call_args = Vec::with_capacity(f.params.len());
    for (i, p) in f.params.iter().enumerate() {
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

fn gen_fn(f: &FnDef, struct_hint: Option<&str>, ctx: &mut Ctx) -> Result<String, String> {
    if f.is_method && struct_hint.is_none() {
        return Err("freestanding subset: methods only supported inside `impl Struct:` blocks".into());
    }
    require_fs_type(&f.ret, ctx.cabi, &format!("fn '{}' return type", f.name))?;
    let mut head = String::new();
    let params: Vec<String> = f
        .params
        .iter()
        .enumerate()
        .map(|(i, _p)| format!("i64 %a{i}"))
        .collect();
    let fn_sym = match struct_hint {
        Some(sh) => msym(sh, &f.name),
        None => format!("fs_{}", f.name),
    };
    let inline_attr = if f.has_attr("inline") {
        " alwaysinline"
    } else {
        ""
    };
    let _ = writeln!(
        head,
        "define i64 @{fn_sym}({}){inline_attr} {{",
        params.join(", ")
    );
    head.push_str("entry:\n");

    let mut body = String::new();
    for (i, p) in f.params.iter().enumerate() {
        let effective_ty = if p.name == "self" && matches!(&p.ty, Type::Named(s) if s == "Self") {
            if let Some(sh) = struct_hint {
                Type::Ptr(Box::new(Type::Named(sh.to_string())))
            } else {
                p.ty.clone()
            }
        } else {
            p.ty.clone()
        };
        require_fs_type(
            &effective_ty,
            ctx.cabi,
            &format!("fn '{}' parameter '{}'", f.name, p.name),
        )?;
        let s = ctx.slot(&p.name, &mut body);
        let _ = writeln!(body, "  store i64 %a{i}, ptr {s}");
        if !matches!(effective_ty, Type::Unknown) {
            ctx.var_types.insert(p.name.clone(), effective_ty);
        }
    }
    let terminated = gen_block(&f.body, ctx, &mut body)?;
    if !terminated {
        body.push_str("  ret i64 0\n");
    }

    // Hoist alloca instructions into entry block so loops/branches stay valid SSA.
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
    head.push_str("}\n");
    Ok(head)
}

fn gen_block(stmts: &[Stmt], ctx: &mut Ctx, out: &mut String) -> Result<bool, String> {
    for s in stmts {
        if gen_stmt(s, ctx, out)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_aggregate_type(ty: &Type, cabi: &CLayout) -> Option<(usize, usize)> {
    match ty {
        Type::Named(s) if cabi.get(s).is_some() => {
            let ct = cabi.resolve_type(ty).ok()?;
            Some((ct.size(cabi), ct.align(cabi).max(1)))
        }
        Type::Array(_, ArrayLen::Lit(_)) => {
            let ct = cabi.resolve_type(ty).ok()?;
            Some((ct.size(cabi), ct.align(cabi).max(1)))
        }
        _ => None,
    }
}

fn gen_stmt(s: &Stmt, ctx: &mut Ctx, out: &mut String) -> Result<bool, String> {
    match s {
        Stmt::SrcLine(_) => Ok(false),
        Stmt::Let { name, ty, value, .. } => {
            require_fs_type(ty, ctx.cabi, &format!("local '{name}'"))?;
            if let Some((sz, align)) = is_aggregate_type(ty, ctx.cabi) {
                let buf = ctx.reg();
                let _ = writeln!(out, "  {buf} = alloca [{sz} x i8], align {align}");
                if matches!(value, Expr::Zeroed) {
                    let pty = ctx.ptr_int_ty();
                    let sym = format!("llvm.memset.p0.{pty}");
                    ctx.need(&sym, &format!("void @{sym}(ptr, i8, {pty}, i1)"));
                    let _ = writeln!(
                        out,
                        "  call void @{sym}(ptr {buf}, i8 0, {pty} {sz}, i1 false)"
                    );
                } else {
                    return Err(format!(
                        "freestanding: local aggregate '{name}' must be initialized with zeroed()"
                    ));
                }
                let addr_i = ptr_to_int(&buf, ctx, out);
                let slot = ctx.slot(name, out);
                let _ = writeln!(out, "  store i64 {addr_i}, ptr {slot}");
                ctx.var_types.insert(name.clone(), ty.clone());
                return Ok(false);
            }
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
                if let Some((sym, sty)) = ctx.statics.get(name).cloned() {
                    let (llty, align) = fs_scalar_llty(&sty)?;
                    if llty == "ptr" {
                        let pv = int_to_ptr(&v, ctx, out);
                        let _ = writeln!(out, "  store ptr {pv}, ptr @{sym}, align {align}");
                    } else if llty == "i64" {
                        let _ = writeln!(out, "  store i64 {v}, ptr @{sym}, align {align}");
                    } else {
                        let t = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {v} to {llty}");
                        let _ = writeln!(out, "  store {llty} {t}, ptr @{sym}, align {align}");
                    }
                    return Ok(false);
                }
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
        Stmt::ExprStmt(e @ (Expr::Call { .. } | Expr::Method { .. } | Expr::InlineAsm { .. })) => {
            gen_expr(e, ctx, out)?;
            Ok(false)
        }
        Stmt::ExprStmt(_) => {
            Err("freestanding subset: only function, hardware-intrinsic, or `asm` calls are allowed as statements".into())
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
        Stmt::For { var, iter, body } => {
            let Expr::Range { lo, hi } = iter else {
                return Err("freestanding: `for` only supports `lo..hi` ranges".into());
            };
            let before_types = ctx.var_types.clone();
            let lov = gen_expr(lo, ctx, out)?;
            let hiv = gen_expr(hi, ctx, out)?;
            let cslot = ctx.reg();
            let lslot = ctx.reg();
            let _ = writeln!(out, "  {cslot} = alloca i64");
            let _ = writeln!(out, "  store i64 {lov}, ptr {cslot}");
            let _ = writeln!(out, "  {lslot} = alloca i64");
            let _ = writeln!(out, "  store i64 {hiv}, ptr {lslot}");
            let vslot = ctx.slot(var, out);

            let top = ctx.lbl("for.top");
            let body_l = ctx.lbl("for.body");
            let cont = ctx.lbl("for.cont");
            let end = ctx.lbl("for.end");
            let _ = writeln!(out, "  br label %{top}");
            let _ = writeln!(out, "{top}:");
            let cur = ctx.reg();
            let lim = ctx.reg();
            let cmp = ctx.reg();
            let _ = writeln!(out, "  {cur} = load i64, ptr {cslot}");
            let _ = writeln!(out, "  {lim} = load i64, ptr {lslot}");
            let _ = writeln!(out, "  {cmp} = icmp slt i64 {cur}, {lim}");
            let _ = writeln!(out, "  br i1 {cmp}, label %{body_l}, label %{end}");
            let _ = writeln!(out, "{body_l}:");
            let _ = writeln!(out, "  store i64 {cur}, ptr {vslot}");
            ctx.break_lbl.push(end.clone());
            ctx.cont_lbl.push(cont.clone());
            let term = gen_block(body, ctx, out)?;
            ctx.break_lbl.pop();
            ctx.cont_lbl.pop();
            if !term {
                let _ = writeln!(out, "  br label %{cont}");
            }
            let _ = writeln!(out, "{cont}:");
            let nxt = ctx.reg();
            let cur2 = ctx.reg();
            let _ = writeln!(out, "  {cur2} = load i64, ptr {cslot}");
            let _ = writeln!(out, "  {nxt} = add i64 {cur2}, 1");
            let _ = writeln!(out, "  store i64 {nxt}, ptr {cslot}");
            let _ = writeln!(out, "  br label %{top}");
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
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            gen_block(body, ctx, out)
        }
        Stmt::Try { .. } | Stmt::Raise(_) | Stmt::Yield(_) => {
            Err("freestanding subset does not support exceptions or generators".into())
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

fn gen_caccess_load(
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
        CType::F16 | CType::Bf16 | CType::F32 | CType::F64 => {
            Err("freestanding subset does not support floating-point C fields".into())
        }
        CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => unreachable!(),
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
    let align = if acc.is_volatile {
        String::new()
    } else {
        format!(", align {}", acc.align.max(1))
    };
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
        CType::Ptr(_) | CType::FnPtr => {
            let pv = int_to_ptr(v, ctx, out);
            let _ = writeln!(out, "  store{vol} ptr {pv}, ptr {a}{align}");
        }
        CType::F16 | CType::Bf16 | CType::F32 | CType::F64 => {
            return Err("freestanding subset does not support floating-point C fields".into());
        }
        CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => unreachable!(),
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
            if ctx.target == TARGET_AARCH64 {
                out.push_str("  call void asm sideeffect \"wfi\", \"\"()\n");
            } else {
                out.push_str("  call void asm sideeffect \"hlt\", \"~{dirflag},~{fpsr},~{flags}\"()\n");
            }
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
            if ctx.target == TARGET_AARCH64 {
                out.push_str("  call void asm sideeffect \"yield\", \"\"()\n");
            } else {
                out.push_str("  call void asm sideeffect \"pause\", \"~{dirflag},~{fpsr},~{flags}\"()\n");
            }
            Ok("0".into())
        }
        ("cpu", "rdtsc") => {
            check_arity("cpu.rdtsc", args.len(), 0)?;
            let lo = ctx.reg();
            let hi = ctx.reg();
            let pair = ctx.reg();
            let lo64 = ctx.reg();
            let hi64 = ctx.reg();
            let hi_sh = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {pair} = call {{ i32, i32 }} asm sideeffect \"rdtsc\", \"={{ax}},={{dx}},~{{dirflag}},~{{fpsr}},~{{flags}}\"()"
            );
            let _ = writeln!(out, "  {lo} = extractvalue {{ i32, i32 }} {pair}, 0");
            let _ = writeln!(out, "  {hi} = extractvalue {{ i32, i32 }} {pair}, 1");
            let _ = writeln!(out, "  {lo64} = zext i32 {lo} to i64");
            let _ = writeln!(out, "  {hi64} = zext i32 {hi} to i64");
            let _ = writeln!(out, "  {hi_sh} = shl i64 {hi64}, 32");
            let _ = writeln!(out, "  {r} = or i64 {hi_sh}, {lo64}");
            Ok(r)
        }
        ("cpu", "rdmsr") => {
            check_arity("cpu.rdmsr", args.len(), 1)?;
            let msr = gen_expr(&args[0], ctx, out)?;
            let m32 = ctx.reg();
            let _ = writeln!(out, "  {m32} = trunc i64 {msr} to i32");
            let pair = ctx.reg();
            let lo = ctx.reg();
            let hi = ctx.reg();
            let lo64 = ctx.reg();
            let hi64 = ctx.reg();
            let hi_sh = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {pair} = call {{ i32, i32 }} asm sideeffect \"rdmsr\", \"={{ax}},={{dx}},{{cx}},~{{dirflag}},~{{fpsr}},~{{flags}}\"(i32 {m32})"
            );
            let _ = writeln!(out, "  {lo} = extractvalue {{ i32, i32 }} {pair}, 0");
            let _ = writeln!(out, "  {hi} = extractvalue {{ i32, i32 }} {pair}, 1");
            let _ = writeln!(out, "  {lo64} = zext i32 {lo} to i64");
            let _ = writeln!(out, "  {hi64} = zext i32 {hi} to i64");
            let _ = writeln!(out, "  {hi_sh} = shl i64 {hi64}, 32");
            let _ = writeln!(out, "  {r} = or i64 {hi_sh}, {lo64}");
            Ok(r)
        }
        ("cpu", "wrmsr") => {
            check_arity("cpu.wrmsr", args.len(), 2)?;
            let msr = gen_expr(&args[0], ctx, out)?;
            let val = gen_expr(&args[1], ctx, out)?;
            let m32 = ctx.reg();
            let lo32 = ctx.reg();
            let hi64 = ctx.reg();
            let hi32 = ctx.reg();
            let _ = writeln!(out, "  {m32} = trunc i64 {msr} to i32");
            let _ = writeln!(out, "  {lo32} = trunc i64 {val} to i32");
            let _ = writeln!(out, "  {hi64} = lshr i64 {val}, 32");
            let _ = writeln!(out, "  {hi32} = trunc i64 {hi64} to i32");
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"wrmsr\", \"{{cx}},{{ax}},{{dx}},~{{dirflag}},~{{fpsr}},~{{flags}}\"(i32 {m32}, i32 {lo32}, i32 {hi32})"
            );
            Ok("0".into())
        }
        ("cpu", "read_cr0" | "read_cr2" | "read_cr3" | "read_cr4") => {
            check_arity(&format!("cpu.{name}"), args.len(), 0)?;
            let reg = &name[5..];
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {r} = call i64 asm sideeffect \"mov %{reg}, $0\", \"=r,~{{dirflag}},~{{fpsr}},~{{flags}}\"()"
            );
            Ok(r)
        }
        ("cpu", "write_cr0" | "write_cr3" | "write_cr4") => {
            check_arity(&format!("cpu.{name}"), args.len(), 1)?;
            let reg = &name[6..];
            let val = gen_expr(&args[0], ctx, out)?;
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"mov $0, %{reg}\", \"r,~{{memory}},~{{dirflag}},~{{fpsr}},~{{flags}}\"(i64 {val})"
            );
            Ok("0".into())
        }
        ("cpu", "invlpg") => {
            check_arity("cpu.invlpg", args.len(), 1)?;
            let addr = gen_expr(&args[0], ctx, out)?;
            let p = int_to_ptr(&addr, ctx, out);
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"invlpg ($0)\", \"r,~{{memory}}\"(ptr {p})"
            );
            Ok("0".into())
        }
        ("cpu", "lgdt" | "lidt") => {
            check_arity(&format!("cpu.{name}"), args.len(), 1)?;
            let addr = gen_expr(&args[0], ctx, out)?;
            let p = int_to_ptr(&addr, ctx, out);
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"{name} ($0)\", \"r,~{{memory}}\"(ptr {p})"
            );
            Ok("0".into())
        }
        ("cpu", "cpuid") => {
            check_arity("cpu.cpuid", args.len(), 3)?;
            let leaf = gen_expr(&args[0], ctx, out)?;
            let sub = gen_expr(&args[1], ctx, out)?;
            let outp = gen_expr(&args[2], ctx, out)?;
            let l32 = ctx.reg();
            let s32 = ctx.reg();
            let p = int_to_ptr(&outp, ctx, out);
            let _ = writeln!(out, "  {l32} = trunc i64 {leaf} to i32");
            let _ = writeln!(out, "  {s32} = trunc i64 {sub} to i32");
            let q = ctx.reg();
            let _ = writeln!(
                out,
                "  {q} = call {{ i32, i32, i32, i32 }} asm sideeffect \"cpuid\", \"={{ax}},={{bx}},={{cx}},={{dx}},{{ax}},{{cx}},~{{dirflag}},~{{fpsr}},~{{flags}}\"(i32 {l32}, i32 {s32})"
            );
            for idx in 0..4 {
                let v = ctx.reg();
                let gp = ctx.reg();
                let _ = writeln!(out, "  {v} = extractvalue {{ i32, i32, i32, i32 }} {q}, {idx}");
                let _ = writeln!(out, "  {gp} = getelementptr i32, ptr {p}, i64 {idx}");
                let _ = writeln!(out, "  store i32 {v}, ptr {gp}, align 4");
            }
            Ok("0".into())
        }
        ("atomic", _) => gen_fs_atomic(name, args, ctx, out),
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
        ("mem", "ptr_add") => {
            check_arity("mem.ptr_add", args.len(), 2)?;
            let p = gen_expr(&args[0], ctx, out)?;
            let off = gen_expr(&args[1], ctx, out)?;
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = add i64 {p}, {off}");
            Ok(r)
        }
        ("mem", "ptr_sub") => {
            check_arity("mem.ptr_sub", args.len(), 2)?;
            let a = gen_expr(&args[0], ctx, out)?;
            let b = gen_expr(&args[1], ctx, out)?;
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = sub i64 {a}, {b}");
            Ok(r)
        }
        ("mem", "zero") => {
            check_arity("mem.zero", args.len(), 2)?;
            let d = gen_expr(&args[0], ctx, out)?;
            let n = gen_expr(&args[1], ctx, out)?;
            let dp = int_to_ptr(&d, ctx, out);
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
            let _ = writeln!(out, "  call void @{sym}(ptr {dp}, i8 0, {pty} {sz}, i1 false)");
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
        ("mem", "alloc" | "realloc" | "free" | "alloc_aligned" | "free_aligned" | "virtual_alloc" | "virtual_free") => {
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

fn gen_fs_atomic(
    name: &str,
    args: &[Expr],
    ctx: &mut Ctx,
    out: &mut String,
) -> Result<String, String> {
    if name == "fence" {
        check_arity("atomic.fence", args.len(), 0)?;
        out.push_str("  fence seq_cst\n");
        return Ok("0".into());
    }
    let is_u32 = name.ends_with("_u32") || name.ends_with("_i32");
    let ty = if is_u32 { "i32" } else { "i64" };
    let align = if is_u32 { 4 } else { 8 };
    let base = name
        .strip_suffix("_u32")
        .or_else(|| name.strip_suffix("_i32"))
        .or_else(|| name.strip_suffix("_u64"))
        .or_else(|| name.strip_suffix("_i64"))
        .unwrap_or(name);

    match base {
        "load" => {
            check_arity(&format!("atomic.{name}"), args.len(), 1)?;
            let a = gen_expr(&args[0], ctx, out)?;
            let p = int_to_ptr(&a, ctx, out);
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = load atomic {ty}, ptr {p} seq_cst, align {align}");
            if is_u32 {
                let z = ctx.reg();
                let _ = writeln!(out, "  {z} = zext i32 {r} to i64");
                Ok(z)
            } else {
                Ok(r)
            }
        }
        "store" => {
            check_arity(&format!("atomic.{name}"), args.len(), 2)?;
            let a = gen_expr(&args[0], ctx, out)?;
            let v = gen_expr(&args[1], ctx, out)?;
            let p = int_to_ptr(&a, ctx, out);
            let sv = if is_u32 {
                let t = ctx.reg();
                let _ = writeln!(out, "  {t} = trunc i64 {v} to i32");
                t
            } else {
                v
            };
            let _ = writeln!(out, "  store atomic {ty} {sv}, ptr {p} seq_cst, align {align}");
            Ok("0".into())
        }
        "add" | "sub" | "xchg" => {
            check_arity(&format!("atomic.{name}"), args.len(), 2)?;
            let a = gen_expr(&args[0], ctx, out)?;
            let v = gen_expr(&args[1], ctx, out)?;
            let p = int_to_ptr(&a, ctx, out);
            let av = if is_u32 {
                let t = ctx.reg();
                let _ = writeln!(out, "  {t} = trunc i64 {v} to i32");
                t
            } else {
                v
            };
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {r} = atomicrmw {base} ptr {p}, {ty} {av} seq_cst, align {align}"
            );
            if is_u32 {
                let z = ctx.reg();
                let _ = writeln!(out, "  {z} = zext i32 {r} to i64");
                Ok(z)
            } else {
                Ok(r)
            }
        }
        "cas" => {
            check_arity(&format!("atomic.{name}"), args.len(), 3)?;
            let a = gen_expr(&args[0], ctx, out)?;
            let exp = gen_expr(&args[1], ctx, out)?;
            let newv = gen_expr(&args[2], ctx, out)?;
            let p = int_to_ptr(&a, ctx, out);
            let (ev, nv) = if is_u32 {
                let t1 = ctx.reg();
                let t2 = ctx.reg();
                let _ = writeln!(out, "  {t1} = trunc i64 {exp} to i32");
                let _ = writeln!(out, "  {t2} = trunc i64 {newv} to i32");
                (t1, t2)
            } else {
                (exp, newv)
            };
            let pair = ctx.reg();
            let ok = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {pair} = cmpxchg ptr {p}, {ty} {ev}, {ty} {nv} seq_cst seq_cst, align {align}"
            );
            let _ = writeln!(out, "  {ok} = extractvalue {{ {ty}, i1 }} {pair}, 1");
            let _ = writeln!(out, "  {r} = zext i1 {ok} to i64");
            Ok(r)
        }
        _ => Err(format!("freestanding: unsupported atomic intrinsic 'atomic.{name}'")),
    }
}

fn declare_fs_extern(
    ef: &ExternFn,
    dllimport: bool,
    abi: Option<&str>,
    ctx: &mut Ctx,
) -> Result<(String, Vec<&'static str>), String> {
    let rty = c_abi_llty(&ef.ret).to_string();
    let ptys: Vec<&'static str> = ef.params.iter().map(|p| c_abi_llty(&p.ty)).collect();
    if ctx.declared.insert(ef.name.clone()) {
        let cc = fs_abi_cc(abi, ctx.target);
        let imp = if dllimport { "dllimport " } else { "" };
        let _ = writeln!(
            ctx.decls,
            "declare {imp}{cc}{rty} @{}({})",
            ef.name,
            ptys.join(", ")
        );
    }
    Ok((rty, ptys))
}

fn gen_expr(e: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
    match e {
        Expr::Int(n) => Ok(n.to_string()),
        Expr::Bool(b) => Ok(if *b { "1" } else { "0" }.into()),
        Expr::Nil | Expr::Zeroed => Ok("0".into()),
        Expr::ByteStr(bytes) => {
            let g = ctx.add_bytes_global(bytes);
            Ok(ptr_to_int(&g, ctx, out))
        }
        Expr::Utf16Str(units) => {
            let g = ctx.add_utf16_global(units);
            Ok(ptr_to_int(&g, ctx, out))
        }
        Expr::SelfExpr => {
            let slot = ctx.slot("self", out);
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
            Ok(r)
        }
        Expr::Ident(n) => {
            if let Some((sym, sty)) = ctx.statics.get(n).cloned() {
                if is_aggregate_type(&sty, ctx.cabi).is_some() {
                    return Ok(ptr_to_int(&format!("@{sym}"), ctx, out));
                }
                let (llty, align) = fs_scalar_llty(&sty)?;
                if llty == "ptr" {
                    let p = ctx.reg();
                    let _ = writeln!(out, "  {p} = load ptr, ptr @{sym}, align {align}");
                    return Ok(ptr_to_int(&p, ctx, out));
                }
                let v = ctx.reg();
                let _ = writeln!(out, "  {v} = load {llty}, ptr @{sym}, align {align}");
                if llty == "i64" {
                    return Ok(v);
                }
                let is_unsigned = matches!(
                    &sty,
                    Type::Named(s) if matches!(s.as_str(), "u8" | "u16" | "u32" | "bool")
                );
                let op = if is_unsigned { "zext" } else { "sext" };
                let r = ctx.reg();
                let _ = writeln!(out, "  {r} = {op} {llty} {v} to i64");
                return Ok(r);
            }
            let slot = ctx.slot(n, out);
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
            Ok(r)
        }
        Expr::AddrOf(inner) => {
            if let Expr::Ident(n) = &**inner {
                if let Some((sym, _)) = ctx.statics.get(n) {
                    return Ok(ptr_to_int(&format!("@{sym}"), ctx, out));
                }
                if let Some((ef, dllimport, abi)) = ctx.externs.get(n).cloned() {
                    declare_fs_extern(ef, dllimport, abi.as_deref(), ctx)?;
                    return Ok(ptr_to_int(&format!("@{}", ef.name), ctx, out));
                }
                if ctx.fns.contains_key(n) {
                    ctx.c_wrappers_needed.insert(n.clone());
                    return Ok(ptr_to_int(&format!("@{n}"), ctx, out));
                }
                if let Some(sty) = ctx.var_types.get(n) {
                    if is_aggregate_type(sty, ctx.cabi).is_some() {
                        let slot = ctx.slot(n, out);
                        let r = ctx.reg();
                        let _ = writeln!(out, "  {r} = load i64, ptr {slot}");
                        return Ok(r);
                    }
                }
                let slot = ctx.slot(n, out);
                return Ok(ptr_to_int(&slot, ctx, out));
            }
            if let Some(acc) = cabi::resolve_addr(inner, ctx.cabi, &ctx.var_types)? {
                let p = gen_caccess_addr(&acc, ctx, out)?;
                return Ok(ptr_to_int(&p, ctx, out));
            }
            Err("freestanding: cannot take address '&' of non-lvalue".into())
        }
        Expr::Cast { expr, ty } => {
            let v = gen_expr(expr, ctx, out)?;
            let r = match ty {
                Type::Named(tn) => match tn.as_str() {
                    "bool" => {
                        let c = ctx.reg();
                        let z = ctx.reg();
                        let _ = writeln!(out, "  {c} = icmp ne i64 {v}, 0");
                        let _ = writeln!(out, "  {z} = zext i1 {c} to i64");
                        z
                    }
                    "i8" => {
                        let t = ctx.reg();
                        let x = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {v} to i8");
                        let _ = writeln!(out, "  {x} = sext i8 {t} to i64");
                        x
                    }
                    "u8" => {
                        let t = ctx.reg();
                        let x = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {v} to i8");
                        let _ = writeln!(out, "  {x} = zext i8 {t} to i64");
                        x
                    }
                    "i16" => {
                        let t = ctx.reg();
                        let x = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {v} to i16");
                        let _ = writeln!(out, "  {x} = sext i16 {t} to i64");
                        x
                    }
                    "u16" => {
                        let t = ctx.reg();
                        let x = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {v} to i16");
                        let _ = writeln!(out, "  {x} = zext i16 {t} to i64");
                        x
                    }
                    "i32" => {
                        let t = ctx.reg();
                        let x = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {v} to i32");
                        let _ = writeln!(out, "  {x} = sext i32 {t} to i64");
                        x
                    }
                    "u32" => {
                        let t = ctx.reg();
                        let x = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {v} to i32");
                        let _ = writeln!(out, "  {x} = zext i32 {t} to i64");
                        x
                    }
                    _ => v,
                },
                _ => v,
            };
            Ok(r)
        }
        Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
            let n = cabi::eval_layout_intrinsic(e, ctx.cabi, &HashMap::new())?
                .ok_or_else(|| "freestanding: failed to evaluate layout intrinsic".to_string())?;
            Ok(n.to_string())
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
            Ok(r)
        }
        Expr::Unary {
            op: UnOp::BitNot,
            expr,
        } => {
            let v = gen_expr(expr, ctx, out)?;
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = xor i64 {v}, -1");
            Ok(r)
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
            let unsigned = ctx.is_unsigned_expr(lhs) || ctx.is_unsigned_expr(rhs);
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
                    Ok(r)
                }
                BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                    let opn = match op {
                        BinOp::BitAnd => "and",
                        BinOp::BitOr => "or",
                        _ => "xor",
                    };
                    let _ = writeln!(out, "  {r} = {opn} i64 {a}, {b}");
                    Ok(r)
                }
                BinOp::Shl | BinOp::Shr => {
                    let is_shr = matches!(op, BinOp::Shr);
                    let opn = if is_shr {
                        if unsigned { "lshr" } else { "ashr" }
                    } else {
                        "shl"
                    };
                    let in_range = ctx.reg();
                    let _ = writeln!(out, "  {in_range} = icmp ult i64 {b}, 64");
                    let safe_b = ctx.reg();
                    let _ = writeln!(out, "  {safe_b} = select i1 {in_range}, i64 {b}, i64 0");
                    let shifted = ctx.reg();
                    let _ = writeln!(out, "  {shifted} = {opn} i64 {a}, {safe_b}");
                    let fallback = if is_shr && !unsigned {
                        let sgn = ctx.reg();
                        let _ = writeln!(out, "  {sgn} = ashr i64 {a}, 63");
                        sgn
                    } else {
                        "0".to_string()
                    };
                    let _ = writeln!(out, "  {r} = select i1 {in_range}, i64 {shifted}, i64 {fallback}");
                    Ok(r)
                }
                BinOp::Div | BinOp::Mod => {
                    if ctx.target != TARGET {
                        let opn = if matches!(op, BinOp::Div) {
                            if unsigned { "udiv" } else { "sdiv" }
                        } else if unsigned {
                            "urem"
                        } else {
                            "srem"
                        };
                        let _ = writeln!(out, "  {r} = {opn} i64 {a}, {b}");
                        Ok(r)
                    } else {
                        Err(
                            "freestanding i686 subset: i64 division/modulo needs compiler-rt helpers that are not linked; use +, -, *, or a subtraction loop"
                                .into(),
                        )
                    }
                }
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    let cc = match (op, unsigned) {
                        (BinOp::Eq, _) => "eq",
                        (BinOp::Ne, _) => "ne",
                        (BinOp::Lt, true) => "ult",
                        (BinOp::Le, true) => "ule",
                        (BinOp::Gt, true) => "ugt",
                        (BinOp::Ge, true) => "uge",
                        (BinOp::Lt, false) => "slt",
                        (BinOp::Le, false) => "sle",
                        (BinOp::Gt, false) => "sgt",
                        (BinOp::Ge, false) => "sge",
                        _ => unreachable!(),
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
                if matches!(m.as_str(), "mem" | "io" | "cpu" | "atomic") {
                    return gen_intrinsic(m, name, args, ctx, out);
                }
            }
            if let Expr::Ident(vn) = &**obj {
                let sname_opt = match ctx.var_types.get(vn) {
                    Some(Type::Named(s)) if ctx.cabi.get(s).is_some() => Some(s.clone()),
                    Some(Type::Ptr(inner)) => match &**inner {
                        Type::Named(s) if ctx.cabi.get(s).is_some() => Some(s.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(sname) = sname_opt {
                    if let Some(m) = ctx.methods.get(&(sname.clone(), name.clone())).copied() {
                        if args.len() + 1 != m.params.len() {
                            return Err(format!(
                                "freestanding: {sname}.{name} expects {} arg(s), got {}",
                                m.params.len().saturating_sub(1),
                                args.len()
                            ));
                        }
                        let mut call_args = vec![format!("i64 {}", gen_expr(obj, ctx, out)?)];
                        for a in args {
                            call_args.push(format!("i64 {}", gen_expr(a, ctx, out)?));
                        }
                        let r = ctx.reg();
                        let _ = writeln!(
                            out,
                            "  {r} = call i64 @{}({})",
                            msym(&sname, name),
                            call_args.join(", ")
                        );
                        return Ok(r);
                    }
                }
            }
            Err("freestanding subset: only `mem.*`, `io.*`, `cpu.*`, `atomic.*`, and `repr(C)` struct methods are supported".into())
        }
        Expr::InlineAsm {
            template,
            constraints,
            inputs,
            has_output,
        } => {
            let mut arg_strs = Vec::with_capacity(inputs.len());
            for inp in inputs {
                let iv = gen_expr(inp, ctx, out)?;
                arg_strs.push(format!("i64 {iv}"));
            }
            if *has_output {
                let r = ctx.reg();
                let _ = writeln!(
                    out,
                    "  {r} = call i64 asm sideeffect \"{template}\", \"{constraints}\"({})",
                    arg_strs.join(", ")
                );
                Ok(r)
            } else {
                let _ = writeln!(
                    out,
                    "  call void asm sideeffect \"{template}\", \"{constraints}\"({})",
                    arg_strs.join(", ")
                );
                Ok("0".into())
            }
        }
        Expr::Call { callee, args } => {
            let Expr::Ident(name) = &**callee else {
                return Err("freestanding subset: calls require a named function or function-pointer variable".into());
            };
            if let Some(f) = ctx.fns.get(name).copied() {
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
                return Ok(r);
            }
            if let Some((ef, dllimport, abi)) = ctx.externs.get(name).cloned() {
                if ef.params.len() != args.len() {
                    return Err(format!(
                        "freestanding subset: extern '{name}' expects {} argument(s), got {}",
                        ef.params.len(),
                        args.len()
                    ));
                }
                let (rty, ptys) = declare_fs_extern(ef, dllimport, abi.as_deref(), ctx)?;
                let mut call_args = Vec::with_capacity(args.len());
                for (a, &llty) in args.iter().zip(ptys.iter()) {
                    let av = gen_expr(a, ctx, out)?;
                    let cv = match llty {
                        "ptr" => int_to_ptr(&av, ctx, out),
                        "i8" | "i16" | "i32" => {
                            let t = ctx.reg();
                            let _ = writeln!(out, "  {t} = trunc i64 {av} to {llty}");
                            t
                        }
                        _ => av,
                    };
                    call_args.push(format!("{llty} {cv}"));
                }
                let cc = fs_abi_cc(abi.as_deref(), ctx.target);
                if rty == "void" {
                    let _ = writeln!(
                        out,
                        "  call {cc}void @{}({})",
                        ef.name,
                        call_args.join(", ")
                    );
                    return Ok("0".into());
                }
                let raw = ctx.reg();
                let _ = writeln!(
                    out,
                    "  {raw} = call {cc}{rty} @{}({})",
                    ef.name,
                    call_args.join(", ")
                );
                return match rty.as_str() {
                    "ptr" => Ok(ptr_to_int(&raw, ctx, out)),
                    "i8" | "i16" | "i32" => {
                        let is_u = matches!(&ef.ret, Type::Named(s) if s.starts_with('u') || s == "bool");
                        let op = if is_u { "zext" } else { "sext" };
                        let r = ctx.reg();
                        let _ = writeln!(out, "  {r} = {op} {rty} {raw} to i64");
                        Ok(r)
                    }
                    _ => Ok(raw),
                };
            }
            if let Some(Type::FnPtr { params, ret, abi }) = ctx.var_types.get(name).cloned() {
                if params.len() != args.len() {
                    return Err(format!(
                        "freestanding: fn pointer '{name}' expects {} arg(s), got {}",
                        params.len(),
                        args.len()
                    ));
                }
                let fn_i = gen_expr(callee, ctx, out)?;
                let fn_p = int_to_ptr(&fn_i, ctx, out);
                let mut call_args = Vec::with_capacity(args.len());
                for (a, pty) in args.iter().zip(params.iter()) {
                    let av = gen_expr(a, ctx, out)?;
                    let llty = c_abi_llty(pty);
                    let cv = match llty {
                        "ptr" => int_to_ptr(&av, ctx, out),
                        "i8" | "i16" | "i32" => {
                            let t = ctx.reg();
                            let _ = writeln!(out, "  {t} = trunc i64 {av} to {llty}");
                            t
                        }
                        _ => av,
                    };
                    call_args.push(format!("{llty} {cv}"));
                }
                let rty = c_abi_llty(&ret);
                let cc = fs_abi_cc(abi.as_deref(), ctx.target);
                if rty == "void" {
                    let _ = writeln!(out, "  call {cc}void {fn_p}({})", call_args.join(", "));
                    return Ok("0".into());
                }
                let raw = ctx.reg();
                let _ = writeln!(out, "  {raw} = call {cc}{rty} {fn_p}({})", call_args.join(", "));
                return match rty {
                    "ptr" => Ok(ptr_to_int(&raw, ctx, out)),
                    "i8" | "i16" | "i32" => {
                        let is_u = matches!(&*ret, Type::Named(s) if s.starts_with('u') || s == "bool");
                        let op = if is_u { "zext" } else { "sext" };
                        let r = ctx.reg();
                        let _ = writeln!(out, "  {r} = {op} {rty} {raw} to i64");
                        Ok(r)
                    }
                    _ => Ok(raw),
                };
            }
            Err(format!(
                "freestanding subset: call to unknown function '{name}' (runtime builtins are unavailable)"
            ))
        }
        Expr::IfElse { .. } => Err("freestanding subset: expression-form `if` is not supported".into()),
        _ => Err(
            "freestanding subset: only integer/bool/pointer expressions, repr(C) accesses, intrinsics, calls, and `if`/`while`/`for` are supported"
                .into(),
        ),
    }
}

/// 32-bit Multiboot `_start` shim (i686-unknown-none).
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

/// 64-bit Multiboot1 long-mode bootstrap `_start` shim (`x86_64-unknown-none`).
/// Transitions 32-bit protected mode -> 4-level 2MiB identity paging (0..1GiB) -> 64-bit long mode -> `kmain`.
pub fn start_asm_x86_64() -> &'static str {
    r#".file "lumen-os64-start"
.section .multiboot,"a"
.align 4
.long 0x1BADB002
.long 0
.long -(0x1BADB002)

.section .bss
.align 4096
p4_table:
    .skip 4096
p3_table:
    .skip 4096
p2_table:
    .skip 4096
.align 16
stack_bottom:
    .skip 65536
stack_top:

.section .rodata
.align 8
gdt64:
    .quad 0
    .quad (1 << 43) | (1 << 44) | (1 << 47) | (1 << 53)
gdt64_ptr:
    .word gdt64_ptr - gdt64 - 1
    .quad gdt64

.section .text
.code32
.globl _start
_start:
    cli
    movl $stack_top, %esp

    /* Zero 3 page-table pages (3 * 1024 dwords) */
    movl $p4_table, %edi
    xorl %eax, %eax
    movl $3072, %ecx
    rep stosl

    /* PML4[0] -> PDPT, PDPT[0] -> PD */
    movl $p3_table, %eax
    orl $0x03, %eax
    movl %eax, p4_table

    movl $p2_table, %eax
    orl $0x03, %eax
    movl %eax, p3_table

    /* Identity-map first 1 GiB using 512 x 2 MiB huge pages */
    xorl %ecx, %ecx
1:
    movl $0x200000, %eax
    mull %ecx
    orl $0x83, %eax
    movl %eax, p2_table(,%ecx,8)
    movl %edx, p2_table+4(,%ecx,8)
    incl %ecx
    cmpl $512, %ecx
    jne 1b

    /* Load CR3 with PML4 */
    movl $p4_table, %eax
    movl %eax, %cr3

    /* Enable PAE (CR4 bit 5) */
    movl %cr4, %eax
    orl $(1 << 5), %eax
    movl %eax, %cr4

    /* Enable Long Mode in IA32_EFER (MSR 0xC0000080, bit 8) */
    movl $0xC0000080, %ecx
    rdmsr
    orl $(1 << 8), %eax
    wrmsr

    /* Enable paging + PE */
    movl %cr0, %eax
    orl $0x80000001, %eax
    movl %eax, %cr0

    lgdt gdt64_ptr
    ljmp $0x08, $long_mode_start

.code64
long_mode_start:
    xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw %ax, %fs
    movw %ax, %gs
    movq $stack_top, %rsp
    andq $-16, %rsp
    call kmain
    /* Exit QEMU via isa-debug-exit (exit code = (eax << 1) | 1) */
    outl %eax, $0xf4
2:  hlt
    jmp 2b
"#
}

pub fn linker_script_x86_64() -> &'static str {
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

/// 64-bit AArch64 OS kernel `_start` shim (`aarch64-unknown-none`).
pub fn start_asm_aarch64() -> &'static str {
    r#".file "lumen-arm64-start"
.section .bss
.align 16
stack_bottom:
    .skip 65536
stack_top:

.section .text.boot
.globl _start
_start:
    ldr x0, =stack_top
    mov sp, x0
    bl kmain
1:  wfi
    b 1b
"#
}

pub fn linker_script_aarch64() -> &'static str {
    r#"ENTRY(_start)
SECTIONS {
  . = 0x40080000;
  .text : { KEEP(*(.text.boot)) *(.text .text.*) }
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
    fn emits_entry_and_full64_arithmetic() {
        let s = ir("fn entry() -> i64:\n    let x = 2\n    return x * 3\n").unwrap();
        assert!(s.contains("define i64 @fs_entry()"));
        assert!(s.contains("target triple = \"i686-unknown-none\""));
        assert!(s.contains("mul i64"));
        assert!(!s.contains("and i64 %t2, 281474976710655"));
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
                "extern \"win64\" from \"ntoskrnl\":\n",
                "    fn DbgPrint(fmt: ptr) -> u32\n",
                "repr(C) struct DriverObject:\n",
                "    typ: i16\n",
                "    size: i16\n",
                "    volatile flags: u32\n",
                "export fn DriverEntry(drv: *DriverObject, reg: ptr) -> i32:\n",
                "    unsafe:\n",
                "        drv.flags = 1\n",
                "        DbgPrint(b\"hi\")\n",
                "        mem.fence()\n",
                "    return 0\n",
            ),
            TARGET_WIN_DRIVER,
        )
        .unwrap();
        assert!(drv.contains("target triple = \"x86_64-pc-windows-msvc\""));
        assert!(drv.contains("declare dllimport win64cc i32 @DbgPrint(ptr)"));
        assert!(drv.contains("define i32 @DriverEntry(ptr %a0, ptr %a1)"));
        assert!(drv.contains("store volatile i32"));
        assert!(drv.contains("fence seq_cst"));

        let os64 = ir_target(
            concat!(
                "static mut TICKS: u64 = 0\n",
                "fn kmain() -> i64:\n",
                "    let v: u64 = 0xDEAD_BEEF_CAFE_BABEu64\n",
                "    let old: u64 = atomic.add_u64(&TICKS, 1u64)\n",
                "    let ts = cpu.rdtsc()\n",
                "    return ((v >> 48) + old + (ts & 1u64)) as i64\n",
            ),
            TARGET_X86_64,
        )
        .unwrap();
        assert!(os64.contains("target triple = \"x86_64-unknown-none\""));
        assert!(os64.contains("atomicrmw add ptr"));
        assert!(os64.contains("rdtsc"));

        assert!(ir_target("fn kmain() -> i64:\n    return 0\n", "unknown-arch")
            .unwrap_err()
            .contains("unsupported freestanding target"));
    }
}
