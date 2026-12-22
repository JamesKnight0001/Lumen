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

/// RISC-V 64-bit bare-metal ELF target (`riscv64-unknown-none-elf`).
pub const TARGET_RISCV64: &str = "riscv64-unknown-none-elf";

/// ARM Cortex-M4/M7 hard-float bare-metal ELF target (`thumbv7em-none-eabihf`).
pub const TARGET_THUMBV7EM: &str = "thumbv7em-none-eabihf";

/// Native 64-bit Windows kernel driver PE target (`.sys`, `DriverEntry`).
pub const TARGET_WIN_DRIVER: &str = "x86_64-pc-windows-msvc";

/// Native AArch64 Windows kernel driver PE target (`.sys`, `DriverEntry`).
pub const TARGET_AARCH64_WIN_DRIVER: &str = "aarch64-pc-windows-msvc";

/// Native 64-bit UEFI application PE target (`.efi`, `efi_main`).
pub const TARGET_UEFI: &str = "x86_64-unknown-uefi";

/// Native AArch64 UEFI application PE target (`.efi`, `efi_main`).
pub const TARGET_AARCH64_UEFI: &str = "aarch64-unknown-uefi";

pub fn is_supported_target(target: &str) -> bool {
    matches!(
        target,
        t if t == TARGET
            || t == TARGET_X86_64
            || t == TARGET_AARCH64
            || t == TARGET_RISCV64
            || t == TARGET_THUMBV7EM
            || t == TARGET_WIN_DRIVER
            || t == TARGET_AARCH64_WIN_DRIVER
            || t == TARGET_UEFI
            || t == TARGET_AARCH64_UEFI
    )
}

pub fn ptr_size_for_target(target: &str) -> Result<usize, String> {
    if target == TARGET || target == TARGET_THUMBV7EM {
        Ok(4)
    } else if is_supported_target(target) {
        Ok(8)
    } else {
        Err(format!(
            "unsupported freestanding target '{target}' (supported: {TARGET}, {TARGET_X86_64}, {TARGET_AARCH64}, {TARGET_RISCV64}, {TARGET_THUMBV7EM}, {TARGET_WIN_DRIVER}, {TARGET_AARCH64_WIN_DRIVER}, {TARGET_UEFI}, {TARGET_AARCH64_UEFI})"
        ))
    }
}

pub fn generate_ir(prog: &Program) -> Result<String, String> {
    generate_ir_for_target(prog, TARGET)
}

struct FsStatic<'a> {
    name: &'a str,
    ty: &'a Type,
    init: Option<&'a Expr>,
    mutable: bool,
    attrs: Vec<crate::ast::Attr>,
    is_pub: bool,
}

struct FsCollect<'a> {
    fns: BTreeMap<String, &'a FnDef>,
    methods: BTreeMap<(String, String), &'a FnDef>,
    externs: BTreeMap<String, (&'a ExternFn, bool, Option<String>)>, // (ef, dllimport, abi)
    statics: Vec<FsStatic<'a>>,
    panic_handler: Option<String>,
    alloc_fn: Option<String>,
    free_fn: Option<String>,
}

pub fn generate_ir_for_target(prog: &Program, target: &str) -> Result<String, String> {
    generate_ir_for_target_with_debug(prog, target, None)
}

pub fn generate_ir_for_target_with_debug(
    prog: &Program,
    target: &str,
    debug_file: Option<&str>,
) -> Result<String, String> {
    let ptr_size = ptr_size_for_target(target)?;

    let mut expanded = prog.to_vec();
    crate::consts::expand_program_with_ptr_size(&mut expanded, ptr_size)?;
    cabi::expand_layout_intrinsics_with_ptr_size(&mut expanded, ptr_size)?;
    let cabi = CLayout::from_program_with_ptr_size(&expanded, ptr_size)?;
    let collected = collect(&expanded, target)?;
    let mut dbg = debug_file.map(|f| {
        crate::llvmgen::LlvmDbgBuilder::new(f, target.contains("windows"))
    });

    if target == TARGET && !collected.fns.contains_key("entry") {
        return Err(
            "freestanding build requires `fn entry() -> i64` (its result becomes the exit code)"
                .into(),
        );
    }
    let is_os_elf = target == TARGET_X86_64
        || target == TARGET_AARCH64
        || target == TARGET_RISCV64;
    let is_win_drv = target == TARGET_WIN_DRIVER || target == TARGET_AARCH64_WIN_DRIVER;
    let is_uefi = target == TARGET_UEFI || target == TARGET_AARCH64_UEFI;
    if (target == TARGET || target == TARGET_THUMBV7EM)
        && !collected.fns.contains_key("entry")
        && !collected.fns.contains_key("kmain")
    {
        return Err(
            "freestanding build requires `fn entry() -> i64` (its result becomes the exit code)"
                .into(),
        );
    }
    if is_os_elf && !collected.fns.contains_key("kmain") && !collected.fns.contains_key("entry") {
        return Err(
            "freestanding 64-bit OS build requires `fn kmain(...)` or `fn entry() -> i64`".into(),
        );
    }
    if is_win_drv && !collected.fns.contains_key("DriverEntry") {
        return Err(
            "Windows driver build requires `export fn DriverEntry(...)` (or `fn DriverEntry(...)`)"
                .into(),
        );
    }
    if is_uefi && !collected.fns.contains_key("efi_main") {
        return Err("UEFI build requires `export fn efi_main(...)` (or `fn efi_main(...)`)".into());
    }

    let mut globals = String::new();
    let mut statics_map: HashMap<String, (String, Type)> = HashMap::new();
    for st in &collected.statics {
        let (name, ty, init_expr, mutable, attrs, is_pub) =
            (st.name, st.ty, st.init, st.mutable, &st.attrs, st.is_pub);
        require_fs_type(ty, &cabi, &format!("static '{name}'"))?;
        let is_ext = attrs.iter().any(|a| a.name == "extern");
        let is_nomangle = is_pub || is_ext || attrs.iter().any(|a| a.name == "no_mangle");
        let sym = if is_nomangle {
            name.to_string()
        } else {
            format!("fs_stat_{}", sanitize(name))
        };
        let sec = attrs
            .iter()
            .find(|a| a.name == "section")
            .and_then(|a| a.arg.as_deref())
            .map(|s| format!(", section \"{s}\""))
            .unwrap_or_default();
        let zero_init = Expr::Zeroed;
        let (llty, align, init) = fs_static_init(&cabi, ty, init_expr.unwrap_or(&zero_init), name)?;
        if is_ext {
            let kind = if mutable { "global" } else { "constant" };
            let _ = writeln!(globals, "@{sym} = external {kind} {llty}, align {align}{sec}");
        } else {
            let linkage = match (is_pub || attrs.iter().any(|a| a.name == "no_mangle"), mutable) {
                (true, true) => "global",
                (true, false) => "constant",
                (false, true) => "internal global",
                (false, false) => "internal constant",
            };
            let _ = writeln!(globals, "@{sym} = {linkage} {llty} {init}, align {align}{sec}");
        }
        statics_map.insert(name.to_string(), (sym, ty.clone()));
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
            panic_handler: collected.panic_handler.as_deref(),
            alloc_fn: collected.alloc_fn.as_deref(),
            free_fn: collected.free_fn.as_deref(),
            locals: HashMap::new(),
            var_types: HashMap::new(),
            decls: &mut decls,
            declared: &mut declared,
            globals: &mut globals,
            str_count: &mut str_count,
            c_wrappers_needed: &mut c_wrappers_needed,
            tmp: 0,
            label: 0,
            returned_struct: None,
            break_lbl: Vec::new(),
            cont_lbl: Vec::new(),
            dbg: dbg.as_mut(),
            dbg_sp: None,
            dbg_line: 1,
            dbg_vars: Vec::new(),
        };
        if f.has_attr("naked") {
            bodies.push_str(&gen_naked_fn(f, &mut ctx)?);
            bodies.push('\n');
            c_wrappers_needed.remove(&f.name);
            continue;
        }
        bodies.push_str(&gen_fn(f, None, &mut ctx)?);
        bodies.push('\n');
        let export_this = f.exported
            || f.has_attr("no_mangle")
            || f.has_attr("panic_handler")
            || (is_win_drv && f.name == "DriverEntry")
            || (is_uefi && f.name == "efi_main")
            || (is_os_elf && f.name == "kmain")
            || (target == TARGET_THUMBV7EM && (f.name == "kmain" || f.name == "entry"))
            || f.has_attr("interrupt");
        if export_this {
            bodies.push_str(&gen_c_export_wrapper(f, target, &cabi)?);
            bodies.push('\n');
            c_wrappers_needed.remove(&f.name);
        }
    }

    if (target == TARGET || target == TARGET_THUMBV7EM) && !collected.fns.contains_key("entry")
        && collected.fns.contains_key("kmain")
    {
        bodies.push_str("define i64 @fs_entry() {\nentry:\n  %r = call i64 @fs_kmain()\n  ret i64 %r\n}\n\n");
    }
    // If x86_64 / aarch64 / riscv64 OS wrote `fn entry()` instead of `fn kmain()`, expose `@kmain` forwarding to `@fs_entry`.
    if is_os_elf && !collected.fns.contains_key("kmain")
        && collected.fns.contains_key("entry")
    {
        bodies.push_str("define i64 @kmain() {\nentry:\n  %r = call i64 @fs_entry()\n  ret i64 %r\n}\n\n");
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
            panic_handler: collected.panic_handler.as_deref(),
            alloc_fn: collected.alloc_fn.as_deref(),
            free_fn: collected.free_fn.as_deref(),
            locals: HashMap::new(),
            var_types: HashMap::new(),
            decls: &mut decls,
            declared: &mut declared,
            globals: &mut globals,
            str_count: &mut str_count,
            c_wrappers_needed: &mut c_wrappers_needed,
            tmp: 0,
            label: 0,
            returned_struct: None,
            break_lbl: Vec::new(),
            cont_lbl: Vec::new(),
            dbg: dbg.as_mut(),
            dbg_sp: None,
            dbg_line: 1,
            dbg_vars: Vec::new(),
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
                    || f.has_attr("naked")
                    || f.has_attr("no_mangle")
                    || f.has_attr("panic_handler")
                    || (is_win_drv && f.name == "DriverEntry")
                    || (is_uefi && f.name == "efi_main")
                    || (is_os_elf && f.name == "kmain")
                    || f.has_attr("interrupt");
                if !already_exported {
                    bodies.push_str(&gen_c_export_wrapper(f, target, &cabi)?);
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
    if let Some(d) = &dbg {
        d.emit_footer(&mut out);
    }
    Ok(out)
}

fn collect<'a>(prog: &'a Program, target: &str) -> Result<FsCollect<'a>, String> {
    let is_win_drv = target == TARGET_WIN_DRIVER || target == TARGET_AARCH64_WIN_DRIVER;
    let mut res = FsCollect {
        fns: BTreeMap::new(),
        methods: BTreeMap::new(),
        externs: BTreeMap::new(),
        statics: Vec::new(),
        panic_handler: None,
        alloc_fn: None,
        free_fn: None,
    };
    for item in prog {
        match item {
            Item::Fn(f) => {
                if f.has_attr("gpu") || f.has_attr("gpu_device") || !f.type_params.is_empty() {
                    continue;
                }
                if f.has_attr("panic_handler") {
                    res.panic_handler = Some(f.name.clone());
                }
                if f.has_attr("global_allocator") {
                    res.alloc_fn = Some(format!("fs_{}", f.name));
                }
                if f.has_attr("global_free") {
                    res.free_fn = Some(format!("fs_{}", f.name));
                }
                res.fns.insert(f.name.clone(), f);
            }
            Item::Struct(s) => {
                if !s.type_params.is_empty() {
                    continue;
                }
                // Bare `impl Foo:` parses as `Item::Struct { fields: [], methods: [...], repr_c: false }`.
                if !s.fields.is_empty() && !s.repr_c {
                    return Err(format!(
                        "freestanding build does not support non-repr(C) managed struct '{}'",
                        s.name
                    ));
                }
                let is_alloc_struct = s.attrs.iter().any(|a| a.name == "global_allocator");
                for m in &s.methods {
                    if !m.type_params.is_empty() {
                        continue;
                    }
                    if is_alloc_struct && m.name == "alloc" {
                        res.alloc_fn = Some(msym(&s.name, &m.name));
                    } else if is_alloc_struct && m.name == "free" {
                        res.free_fn = Some(msym(&s.name, &m.name));
                    }
                    res.methods.insert((s.name.clone(), m.name.clone()), m);
                }
            }
            Item::ExternBlock(eb) => {
                let dllimport = is_win_drv && !eb.lib.is_empty();
                for ef in &eb.fns {
                    res.externs.insert(ef.name.clone(), (ef, dllimport, Some(eb.abi.clone())));
                }
                for es in &eb.statics {
                    let ext_attr = vec![crate::ast::Attr {
                        name: "extern".into(),
                        arg: None,
                    }];
                    res.statics.push(FsStatic {
                        name: es.name.as_str(),
                        ty: &es.ty,
                        init: None,
                        mutable: es.mutable,
                        attrs: ext_attr,
                        is_pub: true,
                    });
                }
            }
            Item::Static {
                name,
                ty,
                value,
                mutable,
                attrs,
                is_pub,
            } => {
                res.statics.push(FsStatic {
                    name: name.as_str(),
                    ty,
                    init: Some(value),
                    mutable: *mutable,
                    attrs: attrs.clone(),
                    is_pub: *is_pub,
                });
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
            "f32" => Ok(("float", 4)),
            "f64" | "float" => Ok(("double", 8)),
            "i64" | "u64" | "int" | "usize" | "isize" => Ok(("i64", 8)),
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
        if let Ok((llty, align)) = fs_scalar_llty(ty) {
            let init = if llty == "ptr" {
                "null"
            } else if llty == "float" || llty == "double" {
                "0.0"
            } else {
                "0"
            };
            return Ok((llty.to_string(), align, init.to_string()));
        }
        if let Ok(ct) = cabi.resolve_type(ty) {
            let sz = ct.size(cabi);
            let align = ct.align(cabi).max(1);
            return Ok((format!("[{sz} x i8]"), align, "zeroinitializer".into()));
        }
        return Err(format!("freestanding static '{name}': unsupported zeroed() type {ty:?}"));
    }
    if let (Type::Array(elem, ArrayLen::Lit(n)), Expr::List(items)) = (ty, val) {
        if items.len() != *n {
            return Err(format!("freestanding static '{name}': array length mismatch"));
        }
        let elem_align = fs_scalar_llty(elem).map(|(_, a)| a).unwrap_or(8);
        let mut el_llty = String::new();
        let mut vals = Vec::with_capacity(*n);
        for item in items {
            let (lt, _, iv) = fs_static_init(cabi, elem, item, name)?;
            el_llty = lt.clone();
            vals.push(format!("{lt} {iv}"));
        }
        if el_llty.is_empty() {
            el_llty = fs_scalar_llty(elem)?.0.to_string();
        }
        return Ok((format!("[{n} x {el_llty}]"), elem_align, format!("[{}]", vals.join(", "))));
    }
    if let Type::Named(sname) = ty {
        if let Some(cst) = cabi.get(sname) {
            if cst.is_union {
                return Err(format!("freestanding static '{name}': non-zero union init not supported"));
            }
            let args: Vec<Expr> = match val {
                Expr::Call { callee, args } if matches!(&**callee, Expr::Ident(id) if id == sname) => args.clone(),
                Expr::NamedCall { callee, args } if matches!(&**callee, Expr::Ident(id) if id == sname) => {
                    cst.fields.iter().map(|cf| args.iter().find(|(k, _)| k == &cf.name).map(|(_, v)| v.clone()).unwrap_or(Expr::Zeroed)).collect()
                }
                _ => return Err(format!("freestanding static '{name}': expected zeroed() or {sname}(...)")),
            };
            if args.len() != cst.fields.len() {
                return Err(format!("freestanding static '{name}': struct field count mismatch"));
            }
            let mut ftys = Vec::new();
            let mut fvals = Vec::new();
            let mut off = 0usize;
            for (cf, fval) in cst.fields.iter().zip(args.iter()) {
                if cf.offset > off {
                    let pad = cf.offset - off;
                    ftys.push(format!("[{pad} x i8]"));
                    fvals.push(format!("[{pad} x i8] zeroinitializer"));
                }
                let f_ast = match &cf.ty {
                    CType::I8 => Type::Named("i8".into()),
                    CType::U8 => Type::Named("u8".into()),
                    CType::I16 => Type::Named("i16".into()),
                    CType::U16 => Type::Named("u16".into()),
                    CType::I32 => Type::Named("i32".into()),
                    CType::U32 => Type::Named("u32".into()),
                    CType::I64 => Type::Named("i64".into()),
                    CType::U64 => Type::Named("u64".into()),
                    CType::F32 => Type::Named("f32".into()),
                    CType::F64 => Type::Named("f64".into()),
                    CType::Bool => Type::Named("bool".into()),
                    _ => Type::Named("ptr".into()),
                };
                let (lt, _, iv) = fs_static_init(cabi, &f_ast, fval, name)?;
                ftys.push(lt.clone());
                fvals.push(format!("{lt} {iv}"));
                off = cf.offset + cf.ty.size(cabi);
            }
            if cst.size > off {
                let pad = cst.size - off;
                ftys.push(format!("[{pad} x i8]"));
                fvals.push(format!("[{pad} x i8] zeroinitializer"));
            }
            return Ok((
                format!("<{{ {} }}>", ftys.join(", ")),
                cst.align.max(1),
                format!("<{{ {} }}>", fvals.join(", ")),
            ));
        }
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
        Expr::Unary { op: UnOp::Neg, expr } => match &**expr {
            Expr::Int(n) => (-n).to_string(),
            Expr::Float(f) => format!("{:?}", -f),
            _ => return Err(format!("freestanding static '{name}': non-constant unary initializer")),
        },
        Expr::Float(f) => format!("{f:?}"),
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
                "i64"
                    | "u64"
                    | "i32"
                    | "u32"
                    | "i16"
                    | "u16"
                    | "i8"
                    | "u8"
                    | "int"
                    | "bool"
                    | "ptr"
                    | "f32"
                    | "f64"
                    | "float"
                    | "usize"
                    | "isize"
                    | "void"
            ) || cabi.get(n).is_some()
        }
        Type::Ptr(inner) => cabi.resolve_type(inner).is_ok() || is_allowed_ptr_target(inner),
        Type::Array(elem, ArrayLen::Lit(_)) => cabi.resolve_type(elem).is_ok() || is_allowed_fs_type(elem, cabi),
        Type::Slice(elem) => is_allowed_fs_type(elem, cabi),
        Type::FnPtr { .. } => true,
        Type::Array(_, _)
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
            "i64"
                | "u64"
                | "i32"
                | "u32"
                | "i16"
                | "u16"
                | "i8"
                | "u8"
                | "int"
                | "bool"
                | "ptr"
                | "f32"
                | "f64"
                | "float"
                | "usize"
                | "isize"
        ),
        Type::Ptr(inner) => is_allowed_ptr_target(inner),
        _ => false,
    }
}

fn c_abi_llty(ty: &Type) -> &'static str {
    match ty {
        Type::Nil => "void",
        Type::Named(n) if n == "void" => "void",
        Type::Named(n) if matches!(n.as_str(), "i8" | "u8" | "bool") => "i8",
        Type::Named(n) if matches!(n.as_str(), "i16" | "u16") => "i16",
        Type::Named(n) if matches!(n.as_str(), "i32" | "u32") => "i32",
        Type::Named(n) if n == "f32" => "float",
        Type::Named(n) if matches!(n.as_str(), "f64" | "float") => "double",
        Type::Ptr(_) | Type::FnPtr { .. } => "ptr",
        Type::Named(n) if n == "ptr" => "ptr",
        _ => "i64",
    }
}

fn fs_abi_cc(abi: Option<&str>, target: &str) -> &'static str {
    let is_x86_64 = target == TARGET_X86_64
        || target == TARGET_WIN_DRIVER
        || target == TARGET_UEFI;
    match abi {
        Some("win64") | Some("system") if is_x86_64 => "win64cc ",
        Some("sysv64") if is_x86_64 => "x86_64_sysvcc ",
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
    panic_handler: Option<&'a str>,
    alloc_fn: Option<&'a str>,
    free_fn: Option<&'a str>,
    locals: HashMap<String, String>,
    var_types: HashMap<String, Type>,
    decls: &'a mut String,
    declared: &'a mut HashSet<String>,
    globals: &'a mut String,
    str_count: &'a mut usize,
    c_wrappers_needed: &'a mut HashSet<String>,
    tmp: usize,
    label: usize,
    /// Size and alignment of the struct that the current function returns. Its
    /// first parameter, `%ret_to`, is the address to put it at.
    returned_struct: Option<(usize, usize)>,
    break_lbl: Vec<String>,
    cont_lbl: Vec<String>,
    dbg: Option<&'a mut crate::llvmgen::LlvmDbgBuilder>,
    dbg_sp: Option<usize>,
    dbg_line: usize,
    dbg_vars: Vec<(String, String, usize)>,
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
        self.dbg_vars.push((name.to_string(), s.clone(), self.dbg_line));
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
                Some(Type::Named(t)) if matches!(t.as_str(), "u8" | "u16" | "u32" | "u64" | "usize" | "ptr")
            ) || matches!(
                self.var_types.get(n),
                Some(Type::Ptr(_) | Type::FnPtr { .. })
            ),
            Expr::Cast { ty, .. } => matches!(
                ty,
                Type::Named(t) if matches!(t.as_str(), "u8" | "u16" | "u32" | "u64" | "usize" | "ptr")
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

    /// Returns `Some(true)` for f64/float, `Some(false)` for f32, or `None` for integer/ptr.
    fn float_kind(&self, e: &Expr) -> Option<bool> {
        match e {
            Expr::Float(_) => Some(true),
            Expr::Ident(n) => match self.var_types.get(n) {
                Some(Type::Named(t)) if t == "f32" => Some(false),
                Some(Type::Named(t)) if matches!(t.as_str(), "f64" | "float") => Some(true),
                _ => None,
            },
            Expr::Cast { ty, .. } => match ty {
                Type::Named(t) if t == "f32" => Some(false),
                Type::Named(t) if matches!(t.as_str(), "f64" | "float") => Some(true),
                _ => None,
            },
            Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_) => {
                cabi::resolve_access(e, self.cabi, &self.var_types)
                    .ok()
                    .flatten()
                    .and_then(|a| match a.ty {
                        CType::F32 => Some(false),
                        CType::F64 => Some(true),
                        _ => None,
                    })
            }
            Expr::Unary { expr, .. } => self.float_kind(expr),
            Expr::Binary { lhs, rhs, .. } => self.float_kind(lhs).or_else(|| self.float_kind(rhs)),
            Expr::Call { callee, .. } => {
                let Expr::Ident(name) = &**callee else { return None; };
                let ret = self
                    .fns
                    .get(name)
                    .map(|f| &f.ret)
                    .or_else(|| self.externs.get(name).map(|(ef, _, _)| &ef.ret));
                match ret {
                    Some(Type::Named(t)) if t == "f32" => Some(false),
                    Some(Type::Named(t)) if matches!(t.as_str(), "f64" | "float") => Some(true),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

fn ctype_to_ast(ct: &CType) -> Type {
    match ct {
        CType::I8 => Type::Named("i8".into()),
        CType::U8 => Type::Named("u8".into()),
        CType::I16 => Type::Named("i16".into()),
        CType::U16 => Type::Named("u16".into()),
        CType::I32 => Type::Named("i32".into()),
        CType::U32 => Type::Named("u32".into()),
        CType::I64 => Type::Named("i64".into()),
        CType::U64 => Type::Named("u64".into()),
        CType::F32 => Type::Named("f32".into()),
        CType::F64 => Type::Named("f64".into()),
        CType::Bool => Type::Named("bool".into()),
        CType::Struct(s) => Type::Named(s.clone()),
        CType::Array(inner, n) => Type::Array(Box::new(ctype_to_ast(inner)), ArrayLen::Lit(*n)),
        CType::Slice(inner) => Type::Slice(Box::new(ctype_to_ast(inner))),
        CType::Ptr(Some(inner)) => Type::Ptr(Box::new(ctype_to_ast(inner))),
        CType::Ptr(None) => Type::Named("ptr".into()),
        _ => Type::Named("ptr".into()),
    }
}

fn infer_fs_array_type(e: &Expr, ctx: &Ctx) -> Option<(Type, usize)> {
    match e {
        Expr::Ident(n) => match ctx.var_types.get(n) {
            Some(Type::Array(el, ArrayLen::Lit(k))) => Some((*el.clone(), *k)),
            _ => None,
        },
        Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_) => {
            cabi::resolve_access(e, ctx.cabi, &ctx.var_types)
                .ok()
                .flatten()
                .and_then(|acc| match acc.ty {
                    CType::Array(el, k) => Some((ctype_to_ast(&el), k)),
                    _ => None,
                })
        }
        _ => None,
    }
}

fn infer_fs_slice_elem(e: &Expr, ctx: &Ctx) -> Option<Type> {
    match e {
        Expr::Ident(n) => match ctx.var_types.get(n) {
            Some(Type::Slice(el)) => Some(*el.clone()),
            _ => None,
        },
        Expr::Cast { ty: Type::Slice(el), .. } => Some(*el.clone()),
        Expr::Slice { obj, .. } => infer_fs_array_type(obj, ctx)
            .map(|(el, _)| el)
            .or_else(|| infer_fs_slice_elem(obj, ctx)),
        Expr::Call { callee, args } if matches!(&**callee, Expr::Ident(id) if id == "slice") && args.len() == 2 => {
            match &args[0] {
                Expr::Ident(p) => match ctx.var_types.get(p) {
                    Some(Type::Ptr(el)) => Some(*el.clone()),
                    _ => Some(Type::Named("u8".into())),
                },
                Expr::Cast { ty: Type::Ptr(el), .. } => Some(*el.clone()),
                _ => Some(Type::Named("u8".into())),
            }
        }
        Expr::Call { callee, .. } => {
            if let Expr::Ident(name) = &**callee {
                if let Some(f) = ctx.fns.get(name) {
                    if let Type::Slice(el) = &f.ret {
                        return Some(*el.clone());
                    }
                }
            }
            None
        }
        Expr::Field { .. } | Expr::Index { .. } | Expr::Deref(_) => {
            cabi::resolve_access(e, ctx.cabi, &ctx.var_types)
                .ok()
                .flatten()
                .and_then(|acc| match acc.ty {
                    CType::Slice(el) => Some(ctype_to_ast(&el)),
                    _ => None,
                })
        }
        _ => None,
    }
}

fn fs_elem_llty_size_align(elem: &Type, cabi: &CLayout) -> Result<(&'static str, usize, usize), String> {
    if let Ok((llty, al)) = fs_scalar_llty(elem) {
        let sz = match llty {
            "i8" => 1,
            "i16" => 2,
            "i32" | "float" => 4,
            _ => 8,
        };
        return Ok((llty, sz, al));
    }
    let ct = cabi.resolve_type(elem)?;
    Ok(("i8", ct.size(cabi).max(1), ct.align(cabi).max(1)))
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

fn msym(s: &str, m: &str) -> String {
    format!("fs_{}__{}", sanitize(s), sanitize(m))
}

fn gen_naked_fn(f: &FnDef, ctx: &mut Ctx) -> Result<String, String> {
    let cc = fs_abi_cc(f.abi.as_deref(), ctx.target);
    let ret_ty = c_abi_llty(&f.ret);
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
        "define {cc}{ret_ty} @{}({}) naked{sec} {{",
        f.name,
        params.join(", ")
    );
    out.push_str("entry:\n");
    let mut returned = false;
    fn emit_naked_stmt(st: &Stmt, out: &mut String, returned: &mut bool) -> Result<(), String> {
        match st {
            Stmt::SrcLine(_) => Ok(()),
            Stmt::Unsafe(b) => {
                for s in b {
                    emit_naked_stmt(s, out, returned)?;
                }
                Ok(())
            }
            Stmt::ExprStmt(Expr::InlineAsm {
                template,
                constraints,
                inputs,
                ..
            }) => {
                if !inputs.is_empty() {
                    return Err("freestanding: @naked function asm() cannot take runtime inputs; embed operands in the asm template".into());
                }
                let _ = writeln!(
                    out,
                    "  call void asm sideeffect \"{template}\", \"{constraints}\"()"
                );
                Ok(())
            }
            Stmt::Return(None) => {
                out.push_str("  ret void\n");
                *returned = true;
                Ok(())
            }
            Stmt::Return(Some(Expr::Int(n))) => {
                let _ = writeln!(out, "  ret i64 {n}");
                *returned = true;
                Ok(())
            }
            _ => Err("freestanding: @naked functions only allow inline `asm(...)` and constant `return`".into()),
        }
    }
    for st in &f.body {
        emit_naked_stmt(st, &mut out, &mut returned)?;
    }
    if !returned {
        if ret_ty == "void" {
            out.push_str("  ret void\n");
        } else {
            let _ = writeln!(out, "  ret {ret_ty} 0");
        }
    }
    out.push_str("}\n");
    Ok(out)
}

fn gen_c_export_wrapper(f: &FnDef, target: &str, cabi: &CLayout) -> Result<String, String> {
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
        "define {cc}{}{ret_ty} @{}({}){sec} {{",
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

fn gen_fn(f: &FnDef, struct_hint: Option<&str>, ctx: &mut Ctx) -> Result<String, String> {
    if f.is_method && struct_hint.is_none() {
        return Err("freestanding subset: methods only supported inside `impl Struct:` blocks".into());
    }
    require_fs_type(&f.ret, ctx.cabi, &format!("fn '{}' return type", f.name))?;
    let mut head = String::new();
    let mut params: Vec<String> = f
        .params
        .iter()
        .enumerate()
        .map(|(i, _p)| format!("i64 %a{i}"))
        .collect();
    ctx.returned_struct = fs_c_struct(&f.ret, ctx.cabi).map(|st| (st.size, st.align.max(1)));
    if ctx.returned_struct.is_some() {
        params.insert(0, "i64 %ret_to".to_string());
    }
    let fn_sym = match struct_hint {
        Some(sh) => msym(sh, &f.name),
        None => format!("fs_{}", f.name),
    };
    let inline_attr = if f.has_attr("inline") {
        " alwaysinline"
    } else {
        ""
    };
    let fn_line = crate::llvmgen::first_src_line(&f.body);
    ctx.dbg_line = fn_line;
    ctx.dbg_vars.clear();
    ctx.dbg_sp = ctx.dbg.as_mut().map(|d| d.alloc_subprogram(&fn_sym, fn_line));
    let dbg_attr = match ctx.dbg_sp {
        Some(sp) => format!(" !dbg !{sp}"),
        None => String::new(),
    };
    let _ = writeln!(
        head,
        "define i64 @{fn_sym}({}){inline_attr}{dbg_attr} {{",
        params.join(", ")
    );
    head.push_str("entry:\n");

    let mut body = String::new();
    for (sname, (_, sty)) in ctx.statics.iter() {
        if !matches!(sty, Type::Unknown) {
            ctx.var_types.insert(sname.clone(), sty.clone());
        }
    }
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
        fs_return_zero(ctx, &mut body);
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
    if let Some(sp) = ctx.dbg_sp {
        if !ctx.dbg_vars.is_empty() {
            ctx.need("llvm.dbg.declare", "void @llvm.dbg.declare(metadata, metadata, metadata)");
            let vars = std::mem::take(&mut ctx.dbg_vars);
            if let Some(dbg) = ctx.dbg.as_mut() {
                for (vname, slot, vline) in vars {
                    let var_id = dbg.local_var(&vname, vline, sp);
                    let loc_id = dbg.loc(vline, sp);
                    let _ = writeln!(
                        head,
                        "  call void @llvm.dbg.declare(metadata ptr {slot}, metadata !{var_id}, metadata !DIExpression()), !dbg !{loc_id}"
                    );
                }
            }
        }
        if let Some(dbg) = ctx.dbg.as_mut() {
            rest = dbg.annotate_calls(&rest, fn_line, sp);
        }
    }
    head.push_str(&rest);
    head.push_str("}\n");
    Ok(head)
}

/// Return 0, or a struct of zeros.
fn fs_return_zero(ctx: &mut Ctx, out: &mut String) {
    let Some((size, align)) = ctx.returned_struct else {
        out.push_str("  ret i64 0\n");
        return;
    };
    let to = int_to_ptr("%ret_to", ctx, out);
    let _ = writeln!(out, "  store [{size} x i8] zeroinitializer, ptr {to}, align {align}");
    out.push_str("  ret i64 %ret_to\n");
}

/// The argument that tells a Lumen function where to put its struct result.
fn fs_result_arg(ret: &Type, ctx: &mut Ctx, out: &mut String) -> Option<String> {
    let st = fs_c_struct(ret, ctx.cabi)?;
    let buf = fs_struct_buffer(st.size, st.align, ctx, out);
    Some(format!("i64 {}", ptr_to_int(&buf, ctx, out)))
}

/// The struct or function pointer type that a call returns, if it does.
fn fs_returned_type(value: &Expr, ctx: &Ctx) -> Option<Type> {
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
        Stmt::SrcLine(n) => {
            ctx.dbg_line = (*n).max(1) as usize;
            if ctx.dbg.is_some() {
                let _ = writeln!(out, "  ; dbg_line: {}", ctx.dbg_line);
            }
            Ok(false)
        }
        Stmt::Let { name, ty, value, .. } => {
            // `let s = call()` takes a struct or function pointer type from the
            // declaration.
            let returned = fs_returned_type(value, ctx);
            let ty = match (ty, &returned) {
                (Type::Unknown, Some(ret)) => ret,
                _ => ty,
            };
            require_fs_type(ty, ctx.cabi, &format!("local '{name}'"))?;
            if let Some((sz, align)) = is_aggregate_type(ty, ctx.cabi) {
                let buf = ctx.reg();
                let _ = writeln!(out, "  {buf} = alloca [{sz} x i8], align {align}");
                match (ty, value) {
                    (_, Expr::Zeroed) => {
                        let pty = ctx.ptr_int_ty();
                        let sym = format!("llvm.memset.p0.{pty}");
                        ctx.need(&sym, &format!("void @{sym}(ptr, i8, {pty}, i1)"));
                        let _ = writeln!(
                            out,
                            "  call void @{sym}(ptr {buf}, i8 0, {pty} {sz}, i1 false)"
                        );
                    }
                    (Type::Array(elem, ArrayLen::Lit(n)), Expr::List(items)) => {
                        if items.len() != *n {
                            return Err("freestanding: array literal length mismatch".into());
                        }
                        let (el_llty, el_al) = fs_scalar_llty(elem)?;
                        for (idx, item) in items.iter().enumerate() {
                            let v = gen_expr(item, ctx, out)?;
                            let gp = ctx.reg();
                            let _ = writeln!(out, "  {gp} = getelementptr {el_llty}, ptr {buf}, i64 {idx}");
                            if el_llty == "ptr" {
                                let pv = int_to_ptr(&v, ctx, out);
                                let _ = writeln!(out, "  store ptr {pv}, ptr {gp}, align {el_al}");
                            } else if el_llty == "i64" {
                                let _ = writeln!(out, "  store i64 {v}, ptr {gp}, align {el_al}");
                            } else {
                                let t = ctx.reg();
                                let _ = writeln!(out, "  {t} = trunc i64 {v} to {el_llty}");
                                let _ = writeln!(out, "  store {el_llty} {t}, ptr {gp}, align {el_al}");
                            }
                        }
                    }
                    _ if returned.as_ref() == Some(ty) => {
                        let from = gen_expr(value, ctx, out)?;
                        let from = int_to_ptr(&from, ctx, out);
                        fs_copy_struct(&buf, &from, sz, align, ctx, out);
                    }
                    _ => {
                        return Err(format!(
                            "freestanding: local aggregate '{name}' must be initialized with zeroed(), [...] or a call \
                             that returns it"
                        ));
                    }
                }
                let addr_i = ptr_to_int(&buf, ctx, out);
                let slot = ctx.slot(name, out);
                let _ = writeln!(out, "  store i64 {addr_i}, ptr {slot}");
                ctx.var_types.insert(name.clone(), ty.clone());
                return Ok(false);
            }
            let inferred_slice = infer_fs_slice_elem(value, ctx);
            let v = if matches!(ty, Type::Named(tn) if tn == "f32") {
                match value {
                    Expr::Float(f) => ((*f as f32).to_bits() as u64 as i64).to_string(),
                    _ => gen_expr(value, ctx, out)?,
                }
            } else {
                gen_expr(value, ctx, out)?
            };
            if !matches!(ty, Type::Unknown) {
                ctx.var_types.insert(name.clone(), ty.clone());
            } else if let Some(el) = inferred_slice {
                ctx.var_types.insert(name.clone(), Type::Slice(Box::new(el)));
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
            Expr::Index { obj, index } => {
                if let Some(elem_ty) = infer_fs_slice_elem(obj, ctx) {
                    let sl_i = gen_expr(obj, ctx, out)?;
                    let sp = int_to_ptr(&sl_i, ctx, out);
                    let bp = ctx.reg();
                    let _ = writeln!(out, "  {bp} = load ptr, ptr {sp}, align 8");
                    let iv = gen_expr(index, ctx, out)?;
                    let (el_llty, _, el_al) = fs_elem_llty_size_align(&elem_ty, ctx.cabi)?;
                    let gp = ctx.reg();
                    let _ = writeln!(out, "  {gp} = getelementptr {el_llty}, ptr {bp}, i64 {iv}");
                    let v = gen_expr(value, ctx, out)?;
                    if el_llty == "ptr" {
                        let pv = int_to_ptr(&v, ctx, out);
                        let _ = writeln!(out, "  store ptr {pv}, ptr {gp}, align {el_al}");
                    } else if el_llty == "float" {
                        let t32 = ctx.reg();
                        let fv = ctx.reg();
                        let _ = writeln!(out, "  {t32} = trunc i64 {v} to i32");
                        let _ = writeln!(out, "  {fv} = bitcast i32 {t32} to float");
                        let _ = writeln!(out, "  store float {fv}, ptr {gp}, align {el_al}");
                    } else if el_llty == "double" {
                        let fv = ctx.reg();
                        let _ = writeln!(out, "  {fv} = bitcast i64 {v} to double");
                        let _ = writeln!(out, "  store double {fv}, ptr {gp}, align {el_al}");
                    } else if el_llty == "i64" {
                        let _ = writeln!(out, "  store i64 {v}, ptr {gp}, align {el_al}");
                    } else {
                        let t = ctx.reg();
                        let _ = writeln!(out, "  {t} = trunc i64 {v} to {el_llty}");
                        let _ = writeln!(out, "  store {el_llty} {t}, ptr {gp}, align {el_al}");
                    }
                    return Ok(false);
                }
                let v = gen_expr(value, ctx, out)?;
                match cabi::resolve_access(target, ctx.cabi, &ctx.var_types)? {
                    Some(acc) => {
                        gen_caccess_store(&acc, &v, ctx, out)?;
                        Ok(false)
                    }
                    None => Err("freestanding: field/index assignment requires a typed C pointer (*T) or slice".into()),
                }
            }
            Expr::Field { .. } => {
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
            let v = match ctx.returned_struct {
                Some(_) if matches!(e, Expr::Zeroed) => {
                    fs_return_zero(ctx, out);
                    return Ok(true);
                }
                Some(_) if matches!(e, Expr::Int(_) | Expr::Nil | Expr::Bool(_) | Expr::Float(_)) => {
                    return Err("freestanding: this function returns a struct, so `return` needs one".into());
                }
                // The value may be a local, which ends with this call.
                Some((size, align)) => {
                    let from = gen_expr(e, ctx, out)?;
                    let from = int_to_ptr(&from, ctx, out);
                    let to = int_to_ptr("%ret_to", ctx, out);
                    fs_copy_struct(&to, &from, size, align, ctx, out);
                    "%ret_to".to_string()
                }
                None => gen_expr(e, ctx, out)?,
            };
            let _ = writeln!(out, "  ret i64 {v}");
            Ok(true)
        }
        Stmt::Return(None) => {
            fs_return_zero(ctx, out);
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
            let before_types = ctx.var_types.clone();
            let (base_reg, lim_reg, iter_elem): (Option<String>, String, Option<Type>) =
                if let Expr::Range { lo, hi } = iter {
                    let lov = gen_expr(lo, ctx, out)?;
                    let hiv = gen_expr(hi, ctx, out)?;
                    let cslot = ctx.reg();
                    let _ = writeln!(out, "  {cslot} = alloca i64");
                    let _ = writeln!(out, "  store i64 {lov}, ptr {cslot}");
                    let lslot = ctx.reg();
                    let _ = writeln!(out, "  {lslot} = alloca i64");
                    let _ = writeln!(out, "  store i64 {hiv}, ptr {lslot}");
                    (None, format!("{cslot}|{lslot}"), None)
                } else if let Some((arr_elem, n)) = infer_fs_array_type(iter, ctx) {
                    let addr = gen_expr(iter, ctx, out)?;
                    let bp = int_to_ptr(&addr, ctx, out);
                    (Some(bp), n.to_string(), Some(arr_elem))
                } else if let Some(sl_elem) = infer_fs_slice_elem(iter, ctx) {
                    let sl_i = gen_expr(iter, ctx, out)?;
                    let sp = int_to_ptr(&sl_i, ctx, out);
                    let bp = ctx.reg();
                    let lp = ctx.reg();
                    let len = ctx.reg();
                    let _ = writeln!(out, "  {bp} = load ptr, ptr {sp}, align 8");
                    let _ = writeln!(out, "  {lp} = getelementptr {{ ptr, i64 }}, ptr {sp}, i32 0, i32 1");
                    let _ = writeln!(out, "  {len} = load i64, ptr {lp}, align 8");
                    (Some(bp), len, Some(sl_elem))
                } else {
                    return Err("freestanding: `for` requires a `lo..hi` range, `[T; N]` array, or `[]T` slice".into());
                };
            if let Some(base_ptr) = base_reg {
                let elem_ty = iter_elem.unwrap();
                let cslot = ctx.reg();
                let _ = writeln!(out, "  {cslot} = alloca i64");
                let _ = writeln!(out, "  store i64 0, ptr {cslot}");
                let vslot = ctx.slot(var, out);
                let top = ctx.lbl("for.top");
                let body_l = ctx.lbl("for.body");
                let cont = ctx.lbl("for.cont");
                let end = ctx.lbl("for.end");
                let _ = writeln!(out, "  br label %{top}");
                let _ = writeln!(out, "{top}:");
                let idx = ctx.reg();
                let cmp = ctx.reg();
                let _ = writeln!(out, "  {idx} = load i64, ptr {cslot}");
                let _ = writeln!(out, "  {cmp} = icmp slt i64 {idx}, {lim_reg}");
                let _ = writeln!(out, "  br i1 {cmp}, label %{body_l}, label %{end}");
                let _ = writeln!(out, "{body_l}:");
                let (el_llty, el_al) = fs_scalar_llty(&elem_ty)?;
                let gp = ctx.reg();
                let _ = writeln!(out, "  {gp} = getelementptr {el_llty}, ptr {base_ptr}, i64 {idx}");
                let val_i64 = if el_llty == "ptr" {
                    let pv = ctx.reg();
                    let _ = writeln!(out, "  {pv} = load ptr, ptr {gp}, align {el_al}");
                    ptr_to_int(&pv, ctx, out)
                } else if el_llty == "i64" {
                    let lv = ctx.reg();
                    let _ = writeln!(out, "  {lv} = load i64, ptr {gp}, align {el_al}");
                    lv
                } else {
                    let lv = ctx.reg();
                    let z = ctx.reg();
                    let is_u = matches!(&elem_ty, Type::Named(n) if n.starts_with('u') || n == "bool");
                    let op = if is_u { "zext" } else { "sext" };
                    let _ = writeln!(out, "  {lv} = load {el_llty}, ptr {gp}, align {el_al}");
                    let _ = writeln!(out, "  {z} = {op} {el_llty} {lv} to i64");
                    z
                };
                let _ = writeln!(out, "  store i64 {val_i64}, ptr {vslot}");
                ctx.var_types.insert(var.clone(), elem_ty);
                ctx.break_lbl.push(end.clone());
                ctx.cont_lbl.push(cont.clone());
                let term = gen_block(body, ctx, out)?;
                ctx.break_lbl.pop();
                ctx.cont_lbl.pop();
                if !term {
                    let _ = writeln!(out, "  br label %{cont}");
                }
                let _ = writeln!(out, "{cont}:");
                let cur2 = ctx.reg();
                let nxt = ctx.reg();
                let _ = writeln!(out, "  {cur2} = load i64, ptr {cslot}");
                let _ = writeln!(out, "  {nxt} = add i64 {cur2}, 1");
                let _ = writeln!(out, "  store i64 {nxt}, ptr {cslot}");
                let _ = writeln!(out, "  br label %{top}");
                let _ = writeln!(out, "{end}:");
                ctx.keep_only_stable_var_types(&before_types);
                return Ok(false);
            }
            let (cslot, lslot) = lim_reg.split_once('|').unwrap();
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
        Stmt::Raise(msg) => {
            if let Some(ph) = ctx.panic_handler {
                let mv = gen_expr(msg, ctx, out)?;
                let _ = writeln!(out, "  call i64 @fs_{ph}(i64 {mv})");
                out.push_str("  unreachable\n");
                Ok(true)
            } else {
                Err("freestanding subset: `raise` requires a `@panic_handler` function".into())
            }
        }
        Stmt::Try { .. } | Stmt::Yield(_) => {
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
            if ctx.target == TARGET_AARCH64 || ctx.target == TARGET_THUMBV7EM || ctx.target == TARGET_RISCV64 {
                out.push_str("  call void asm sideeffect \"wfi\", \"\"()\n");
            } else {
                out.push_str("  call void asm sideeffect \"hlt\", \"~{dirflag},~{fpsr},~{flags}\"()\n");
            }
            Ok("0".into())
        }
        ("cpu", "cli") => {
            check_arity("cpu.cli", args.len(), 0)?;
            if ctx.target == TARGET_AARCH64 || ctx.target == TARGET_AARCH64_UEFI || ctx.target == TARGET_AARCH64_WIN_DRIVER {
                out.push_str("  call void asm sideeffect \"msr daifset, #2\", \"~{memory}\"()\n");
            } else if ctx.target == TARGET_RISCV64 {
                out.push_str("  call void asm sideeffect \"csrci mstatus, 8\", \"~{memory}\"()\n");
            } else {
                out.push_str("  call void asm sideeffect \"cli\", \"~{dirflag},~{fpsr},~{flags}\"()\n");
            }
            Ok("0".into())
        }
        ("cpu", "sti") => {
            check_arity("cpu.sti", args.len(), 0)?;
            if ctx.target == TARGET_AARCH64 || ctx.target == TARGET_AARCH64_UEFI || ctx.target == TARGET_AARCH64_WIN_DRIVER {
                out.push_str("  call void asm sideeffect \"msr daifclr, #2\", \"~{memory}\"()\n");
            } else if ctx.target == TARGET_RISCV64 {
                out.push_str("  call void asm sideeffect \"csrsi mstatus, 8\", \"~{memory}\"()\n");
            } else {
                out.push_str("  call void asm sideeffect \"sti\", \"~{dirflag},~{fpsr},~{flags}\"()\n");
            }
            Ok("0".into())
        }
        ("cpu", "pause") => {
            check_arity("cpu.pause", args.len(), 0)?;
            if ctx.target == TARGET_AARCH64 || ctx.target == TARGET_THUMBV7EM {
                out.push_str("  call void asm sideeffect \"yield\", \"\"()\n");
            } else if ctx.target == TARGET_RISCV64 {
                out.push_str("  call void asm sideeffect \"nop\", \"\"()\n");
            } else {
                out.push_str("  call void asm sideeffect \"pause\", \"~{dirflag},~{fpsr},~{flags}\"()\n");
            }
            Ok("0".into())
        }
        ("cpu", "dsb" | "isb" | "dmb" | "eret" | "wfe" | "sev") => {
            check_arity(&format!("cpu.{name}"), args.len(), 0)?;
            let instr = match name {
                "dsb" => "dsb sy",
                "dmb" => "dmb sy",
                _ => name,
            };
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"{instr}\", \"~{{memory}}\"()"
            );
            Ok("0".into())
        }
        ("cpu", "mrs") => {
            check_arity("cpu.mrs", args.len(), 1)?;
            let reg_name = match &args[0] {
                Expr::Str(s) => s.as_ref().clone(),
                Expr::ByteStr(bs) => String::from_utf8_lossy(bs).trim_end_matches('\0').to_string(),
                _ => return Err("freestanding: cpu.mrs(sysreg) expects a constant register name like b\"CurrentEL\" or \"CurrentEL\"".into()),
            };
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {r} = call i64 asm sideeffect \"mrs $0, {reg_name}\", \"=r\"()"
            );
            Ok(r)
        }
        ("cpu", "msr") => {
            check_arity("cpu.msr", args.len(), 2)?;
            let reg_name = match &args[0] {
                Expr::Str(s) => s.as_ref().clone(),
                Expr::ByteStr(bs) => String::from_utf8_lossy(bs).trim_end_matches('\0').to_string(),
                _ => return Err("freestanding: cpu.msr(sysreg, val) expects a constant register name".into()),
            };
            let val = gen_expr(&args[1], ctx, out)?;
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"msr {reg_name}, $0\", \"r,~{{memory}}\"(i64 {val})"
            );
            Ok("0".into())
        }
        ("cpu", "csrr") => {
            check_arity("cpu.csrr", args.len(), 1)?;
            let csr = match &args[0] {
                Expr::Str(s) => s.as_ref().clone(),
                Expr::ByteStr(bs) => String::from_utf8_lossy(bs).trim_end_matches('\0').to_string(),
                Expr::Int(n) => format!("{n}"),
                _ => return Err("freestanding: cpu.csrr expects a CSR name or number".into()),
            };
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {r} = call i64 asm sideeffect \"csrr $0, {csr}\", \"=r\"()"
            );
            Ok(r)
        }
        ("cpu", "csrw") => {
            check_arity("cpu.csrw", args.len(), 2)?;
            let csr = match &args[0] {
                Expr::Str(s) => s.as_ref().clone(),
                Expr::ByteStr(bs) => String::from_utf8_lossy(bs).trim_end_matches('\0').to_string(),
                Expr::Int(n) => format!("{n}"),
                _ => return Err("freestanding: cpu.csrw expects a CSR name or number".into()),
            };
            let val = gen_expr(&args[1], ctx, out)?;
            let _ = writeln!(
                out,
                "  call void asm sideeffect \"csrw {csr}, $0\", \"r,~{{memory}}\"(i64 {val})"
            );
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
        ("bits", "get") => {
            check_arity("bits.get", args.len(), 2)?;
            let v = gen_expr(&args[0], ctx, out)?;
            let b = gen_expr(&args[1], ctx, out)?;
            let sh = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(out, "  {sh} = lshr i64 {v}, {b}");
            let _ = writeln!(out, "  {r} = and i64 {sh}, 1");
            Ok(r)
        }
        ("bits", "set") => {
            check_arity("bits.set", args.len(), 2)?;
            let v = gen_expr(&args[0], ctx, out)?;
            let b = gen_expr(&args[1], ctx, out)?;
            let mask = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(out, "  {mask} = shl i64 1, {b}");
            let _ = writeln!(out, "  {r} = or i64 {v}, {mask}");
            Ok(r)
        }
        ("bits", "clear") => {
            check_arity("bits.clear", args.len(), 2)?;
            let v = gen_expr(&args[0], ctx, out)?;
            let b = gen_expr(&args[1], ctx, out)?;
            let mask = ctx.reg();
            let inv = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(out, "  {mask} = shl i64 1, {b}");
            let _ = writeln!(out, "  {inv} = xor i64 {mask}, -1");
            let _ = writeln!(out, "  {r} = and i64 {v}, {inv}");
            Ok(r)
        }
        ("bits", "toggle") => {
            check_arity("bits.toggle", args.len(), 2)?;
            let v = gen_expr(&args[0], ctx, out)?;
            let b = gen_expr(&args[1], ctx, out)?;
            let mask = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(out, "  {mask} = shl i64 1, {b}");
            let _ = writeln!(out, "  {r} = xor i64 {v}, {mask}");
            Ok(r)
        }
        ("bits", "extract") => {
            check_arity("bits.extract", args.len(), 3)?;
            let v = gen_expr(&args[0], ctx, out)?;
            let bit = gen_expr(&args[1], ctx, out)?;
            let width = gen_expr(&args[2], ctx, out)?;
            let sh = ctx.reg();
            let wm = ctx.reg();
            let mask = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(out, "  {sh} = lshr i64 {v}, {bit}");
            let _ = writeln!(out, "  {wm} = shl i64 1, {width}");
            let _ = writeln!(out, "  {mask} = sub i64 {wm}, 1");
            let _ = writeln!(out, "  {r} = and i64 {sh}, {mask}");
            Ok(r)
        }
        ("bits", "insert") => {
            check_arity("bits.insert", args.len(), 4)?;
            let v = gen_expr(&args[0], ctx, out)?;
            let bit = gen_expr(&args[1], ctx, out)?;
            let width = gen_expr(&args[2], ctx, out)?;
            let field = gen_expr(&args[3], ctx, out)?;
            let wm = ctx.reg();
            let mask = ctx.reg();
            let smask = ctx.reg();
            let nmask = ctx.reg();
            let cleared = ctx.reg();
            let masked_f = ctx.reg();
            let shifted_f = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(out, "  {wm} = shl i64 1, {width}");
            let _ = writeln!(out, "  {mask} = sub i64 {wm}, 1");
            let _ = writeln!(out, "  {smask} = shl i64 {mask}, {bit}");
            let _ = writeln!(out, "  {nmask} = xor i64 {smask}, -1");
            let _ = writeln!(out, "  {cleared} = and i64 {v}, {nmask}");
            let _ = writeln!(out, "  {masked_f} = and i64 {field}, {mask}");
            let _ = writeln!(out, "  {shifted_f} = shl i64 {masked_f}, {bit}");
            let _ = writeln!(out, "  {r} = or i64 {cleared}, {shifted_f}");
            Ok(r)
        }
        ("bits", "popcount") => {
            check_arity("bits.popcount", args.len(), 1)?;
            ctx.need("llvm.ctpop.i64", "i64 @llvm.ctpop.i64(i64)");
            let v = gen_expr(&args[0], ctx, out)?;
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = call i64 @llvm.ctpop.i64(i64 {v})");
            Ok(r)
        }
        ("mem", "alloc") if ctx.alloc_fn.is_some() => {
            check_arity("mem.alloc", args.len(), 1)?;
            let sz = gen_expr(&args[0], ctx, out)?;
            let afn = ctx.alloc_fn.unwrap();
            let r = ctx.reg();
            if afn.contains("__") {
                let _ = writeln!(out, "  {r} = call i64 @{afn}(i64 0, i64 {sz})");
            } else {
                let _ = writeln!(out, "  {r} = call i64 @{afn}(i64 {sz})");
            }
            Ok(r)
        }
        ("mem", "free") if ctx.free_fn.is_some() => {
            check_arity("mem.free", args.len(), 1)?;
            let p = gen_expr(&args[0], ctx, out)?;
            let ffn = ctx.free_fn.unwrap();
            let r = ctx.reg();
            if ffn.contains("__") {
                let _ = writeln!(out, "  {r} = call i64 @{ffn}(i64 0, i64 {p})");
            } else {
                let _ = writeln!(out, "  {r} = call i64 @{ffn}(i64 {p})");
            }
            Ok(r)
        }
        ("mem", "alloc" | "realloc" | "free" | "alloc_aligned" | "free_aligned" | "virtual_alloc" | "virtual_free") => {
            Err(format!("freestanding build: mem.{name} requires a heap allocator (define `@global_allocator`) and is unavailable without a runtime"))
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
    match name {
        "fence" | "fence_seq_cst" => {
            check_arity("atomic.fence", args.len(), 0)?;
            out.push_str("  fence seq_cst\n");
            return Ok("0".into());
        }
        "fence_acquire" | "fence_relaxed" => {
            check_arity(&format!("atomic.{name}"), args.len(), 0)?;
            out.push_str("  fence acquire\n");
            return Ok("0".into());
        }
        "fence_release" => {
            check_arity(&format!("atomic.{name}"), args.len(), 0)?;
            out.push_str("  fence release\n");
            return Ok("0".into());
        }
        "fence_acq_rel" => {
            check_arity(&format!("atomic.{name}"), args.len(), 0)?;
            out.push_str("  fence acq_rel\n");
            return Ok("0".into());
        }
        _ => {}
    }
    let (no_ord, explicit_ord) = if let Some(b) = name.strip_suffix("_relaxed") {
        (b, Some("monotonic"))
    } else if let Some(b) = name.strip_suffix("_acquire") {
        (b, Some("acquire"))
    } else if let Some(b) = name.strip_suffix("_release") {
        (b, Some("release"))
    } else if let Some(b) = name.strip_suffix("_acq_rel") {
        (b, Some("acq_rel"))
    } else if let Some(b) = name.strip_suffix("_seq_cst") {
        (b, Some("seq_cst"))
    } else {
        (name, None)
    };
    let (base, ty, align, is_unsigned, bits): (&str, &str, usize, bool, u32) =
        if let Some(b) = no_ord.strip_suffix("_u8") {
            (b, "i8", 1, true, 8)
        } else if let Some(b) = no_ord.strip_suffix("_i8") {
            (b, "i8", 1, false, 8)
        } else if let Some(b) = no_ord.strip_suffix("_u16") {
            (b, "i16", 2, true, 16)
        } else if let Some(b) = no_ord.strip_suffix("_i16") {
            (b, "i16", 2, false, 16)
        } else if let Some(b) = no_ord.strip_suffix("_u32") {
            (b, "i32", 4, true, 32)
        } else if let Some(b) = no_ord.strip_suffix("_i32") {
            (b, "i32", 4, false, 32)
        } else if let Some(b) = no_ord.strip_suffix("_u64") {
            (b, "i64", 8, true, 64)
        } else if let Some(b) = no_ord.strip_suffix("_i64") {
            (b, "i64", 8, false, 64)
        } else {
            (no_ord, "i64", 8, false, 64)
        };

    match base {
        "load" => {
            check_arity(&format!("atomic.{name}"), args.len(), 1)?;
            let ord = explicit_ord.unwrap_or("seq_cst");
            let a = gen_expr(&args[0], ctx, out)?;
            let p = int_to_ptr(&a, ctx, out);
            let r = ctx.reg();
            let _ = writeln!(out, "  {r} = load atomic {ty}, ptr {p} {ord}, align {align}");
            if bits < 64 {
                let z = ctx.reg();
                let op = if is_unsigned { "zext" } else { "sext" };
                let _ = writeln!(out, "  {z} = {op} {ty} {r} to i64");
                Ok(z)
            } else {
                Ok(r)
            }
        }
        "store" => {
            check_arity(&format!("atomic.{name}"), args.len(), 2)?;
            let ord = explicit_ord.unwrap_or("seq_cst");
            let a = gen_expr(&args[0], ctx, out)?;
            let v = gen_expr(&args[1], ctx, out)?;
            let p = int_to_ptr(&a, ctx, out);
            let sv = if bits < 64 {
                let t = ctx.reg();
                let _ = writeln!(out, "  {t} = trunc i64 {v} to {ty}");
                t
            } else {
                v
            };
            let _ = writeln!(out, "  store atomic {ty} {sv}, ptr {p} {ord}, align {align}");
            Ok("0".into())
        }
        "add" | "fetch_add" | "sub" | "fetch_sub" | "fetch_and" | "fetch_or" | "fetch_xor" | "xchg" => {
            check_arity(&format!("atomic.{name}"), args.len(), 2)?;
            let ord = explicit_ord.unwrap_or("seq_cst");
            let rmw_op = match base {
                "add" | "fetch_add" => "add",
                "sub" | "fetch_sub" => "sub",
                "fetch_and" => "and",
                "fetch_or" => "or",
                "fetch_xor" => "xor",
                _ => "xchg",
            };
            let a = gen_expr(&args[0], ctx, out)?;
            let v = gen_expr(&args[1], ctx, out)?;
            let p = int_to_ptr(&a, ctx, out);
            let av = if bits < 64 {
                let t = ctx.reg();
                let _ = writeln!(out, "  {t} = trunc i64 {v} to {ty}");
                t
            } else {
                v
            };
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {r} = atomicrmw {rmw_op} ptr {p}, {ty} {av} {ord}, align {align}"
            );
            if bits < 64 {
                let z = ctx.reg();
                let op = if is_unsigned { "zext" } else { "sext" };
                let _ = writeln!(out, "  {z} = {op} {ty} {r} to i64");
                Ok(z)
            } else {
                Ok(r)
            }
        }
        "cas" => {
            check_arity(&format!("atomic.{name}"), args.len(), 3)?;
            let succ_ord = explicit_ord.unwrap_or("seq_cst");
            let fail_ord = match succ_ord {
                "monotonic" | "release" => "monotonic",
                "acq_rel" | "acquire" => "acquire",
                _ => "seq_cst",
            };
            let a = gen_expr(&args[0], ctx, out)?;
            let exp = gen_expr(&args[1], ctx, out)?;
            let newv = gen_expr(&args[2], ctx, out)?;
            let p = int_to_ptr(&a, ctx, out);
            let (ev, nv) = if bits < 64 {
                let t1 = ctx.reg();
                let t2 = ctx.reg();
                let _ = writeln!(out, "  {t1} = trunc i64 {exp} to {ty}");
                let _ = writeln!(out, "  {t2} = trunc i64 {newv} to {ty}");
                (t1, t2)
            } else {
                (exp, newv)
            };
            let pair = ctx.reg();
            let ok = ctx.reg();
            let r = ctx.reg();
            let _ = writeln!(
                out,
                "  {pair} = cmpxchg ptr {p}, {ty} {ev}, {ty} {nv} {succ_ord} {fail_ord}, align {align}"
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
struct FsSignature {
    /// The hidden result pointer, with its attributes.
    sret: Option<String>,
    ret: String,
    params: Vec<String>,
}

fn fs_c_struct<'a>(ty: &Type, cabi: &'a CLayout) -> Option<&'a crate::cabi::CStruct> {
    match ty {
        Type::Named(n) => cabi.get(n),
        _ => None,
    }
}

/// `what` names the function in errors, for example "extern 'read'".
fn fs_signature(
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
fn fs_c_call(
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
fn fs_struct_buffer(size: usize, align: usize, ctx: &mut Ctx, out: &mut String) -> String {
    let buf = ctx.reg();
    let words = size.div_ceil(8).max(1);
    let _ = writeln!(out, "  {buf} = alloca [{words} x i64], align {}", align.max(8));
    buf
}

/// Copy a struct without calling `memcpy`, which a kernel may not have.
fn fs_copy_struct(to: &str, from: &str, size: usize, align: usize, ctx: &mut Ctx, out: &mut String) {
    let int = ctx.ptr_int_ty();
    let sym = format!("llvm.memcpy.inline.p0.p0.{int}");
    ctx.need(&sym, &format!("void @{sym}(ptr, ptr, {int} immarg, i1 immarg)"));
    let _ = writeln!(
        out,
        "  call void @{sym}(ptr align {align} {to}, ptr align {align} {from}, {int} {size}, i1 false)"
    );
}

/// The argument text for struct `st` at address `addr`.
fn fs_struct_arg(st: &crate::cabi::CStruct, addr: &str, llty: &str, ctx: &mut Ctx, out: &mut String) -> String {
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

fn i64_to_fp(v: &str, is_f64: bool, ctx: &mut Ctx, out: &mut String) -> String {
    if is_f64 {
        let r = ctx.reg();
        let _ = writeln!(out, "  {r} = bitcast i64 {v} to double");
        r
    } else {
        let t = ctx.reg();
        let r = ctx.reg();
        let _ = writeln!(out, "  {t} = trunc i64 {v} to i32");
        let _ = writeln!(out, "  {r} = bitcast i32 {t} to float");
        r
    }
}

fn fp_to_i64(v: &str, is_f64: bool, ctx: &mut Ctx, out: &mut String) -> String {
    if is_f64 {
        let r = ctx.reg();
        let _ = writeln!(out, "  {r} = bitcast double {v} to i64");
        r
    } else {
        let b = ctx.reg();
        let r = ctx.reg();
        let _ = writeln!(out, "  {b} = bitcast float {v} to i32");
        let _ = writeln!(out, "  {r} = zext i32 {b} to i64");
        r
    }
}

fn gen_expr(e: &Expr, ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
    match e {
        Expr::Int(n) => Ok(n.to_string()),
        Expr::Float(f) => Ok((f.to_bits() as i64).to_string()),
        Expr::Bool(b) => Ok(if *b { "1" } else { "0" }.into()),
        Expr::Nil | Expr::Zeroed => Ok("0".into()),
        Expr::TypeApp { callee, .. } => gen_expr(callee, ctx, out),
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
            let src_fp = ctx.float_kind(expr);
            let src_uns = ctx.is_unsigned_expr(expr);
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
                    "f32" => match src_fp {
                        Some(false) => v,
                        Some(true) => {
                            let d = i64_to_fp(&v, true, ctx, out);
                            let f = ctx.reg();
                            let _ = writeln!(out, "  {f} = fptrunc double {d} to float");
                            fp_to_i64(&f, false, ctx, out)
                        }
                        None => {
                            let f = ctx.reg();
                            let op = if src_uns { "uitofp" } else { "sitofp" };
                            let _ = writeln!(out, "  {f} = {op} i64 {v} to float");
                            fp_to_i64(&f, false, ctx, out)
                        }
                    },
                    "f64" | "float" => match src_fp {
                        Some(true) => v,
                        Some(false) => {
                            let f = i64_to_fp(&v, false, ctx, out);
                            let d = ctx.reg();
                            let _ = writeln!(out, "  {d} = fpext float {f} to double");
                            fp_to_i64(&d, true, ctx, out)
                        }
                        None => {
                            let d = ctx.reg();
                            let op = if src_uns { "uitofp" } else { "sitofp" };
                            let _ = writeln!(out, "  {d} = {op} i64 {v} to double");
                            fp_to_i64(&d, true, ctx, out)
                        }
                    },
                    "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "int"
                    | "usize" | "isize" => {
                        let iv = if let Some(is_f64) = src_fp {
                            let fp = i64_to_fp(&v, is_f64, ctx, out);
                            let ft = if is_f64 { "double" } else { "float" };
                            let op = if tn.starts_with('u') { "fptoui" } else { "fptosi" };
                            let i = ctx.reg();
                            let _ = writeln!(out, "  {i} = {op} {ft} {fp} to i64");
                            i
                        } else {
                            v
                        };
                        match tn.as_str() {
                            "i8" => {
                                let t = ctx.reg();
                                let x = ctx.reg();
                                let _ = writeln!(out, "  {t} = trunc i64 {iv} to i8");
                                let _ = writeln!(out, "  {x} = sext i8 {t} to i64");
                                x
                            }
                            "u8" => {
                                let t = ctx.reg();
                                let x = ctx.reg();
                                let _ = writeln!(out, "  {t} = trunc i64 {iv} to i8");
                                let _ = writeln!(out, "  {x} = zext i8 {t} to i64");
                                x
                            }
                            "i16" => {
                                let t = ctx.reg();
                                let x = ctx.reg();
                                let _ = writeln!(out, "  {t} = trunc i64 {iv} to i16");
                                let _ = writeln!(out, "  {x} = sext i16 {t} to i64");
                                x
                            }
                            "u16" => {
                                let t = ctx.reg();
                                let x = ctx.reg();
                                let _ = writeln!(out, "  {t} = trunc i64 {iv} to i16");
                                let _ = writeln!(out, "  {x} = zext i16 {t} to i64");
                                x
                            }
                            "i32" => {
                                let t = ctx.reg();
                                let x = ctx.reg();
                                let _ = writeln!(out, "  {t} = trunc i64 {iv} to i32");
                                let _ = writeln!(out, "  {x} = sext i32 {t} to i64");
                                x
                            }
                            "u32" => {
                                let t = ctx.reg();
                                let x = ctx.reg();
                                let _ = writeln!(out, "  {t} = trunc i64 {iv} to i32");
                                let _ = writeln!(out, "  {x} = zext i32 {t} to i64");
                                x
                            }
                            _ => iv,
                        }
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
        Expr::Slice { obj, lo, hi } => {
            let (base_ptr, tot_len, elem_ty) = if let Some((el, n)) = infer_fs_array_type(obj, ctx) {
                let addr_i = gen_expr(obj, ctx, out)?;
                (int_to_ptr(&addr_i, ctx, out), n.to_string(), el)
            } else if let Some(el) = infer_fs_slice_elem(obj, ctx) {
                let sl_i = gen_expr(obj, ctx, out)?;
                let sp = int_to_ptr(&sl_i, ctx, out);
                let bp = ctx.reg();
                let lp = ctx.reg();
                let len = ctx.reg();
                let _ = writeln!(out, "  {bp} = load ptr, ptr {sp}, align 8");
                let _ = writeln!(out, "  {lp} = getelementptr {{ ptr, i64 }}, ptr {sp}, i32 0, i32 1");
                let _ = writeln!(out, "  {len} = load i64, ptr {lp}, align 8");
                (bp, len, el)
            } else {
                return Err("freestanding: slice requires `[T; N]` array or `[]T` slice".into());
            };
            let lo_v = match lo {
                Some(e) => gen_expr(e, ctx, out)?,
                None => "0".to_string(),
            };
            let hi_v = match hi {
                Some(e) => gen_expr(e, ctx, out)?,
                None => tot_len,
            };
            let (_, elem_sz, _) = fs_elem_llty_size_align(&elem_ty, ctx.cabi)?;
            let off = if elem_sz == 1 {
                lo_v.clone()
            } else {
                let m = ctx.reg();
                let _ = writeln!(out, "  {m} = mul i64 {lo_v}, {elem_sz}");
                m
            };
            let sub_ptr = ctx.reg();
            let _ = writeln!(out, "  {sub_ptr} = getelementptr i8, ptr {base_ptr}, i64 {off}");
            let raw_len = ctx.reg();
            let neg_cmp = ctx.reg();
            let sub_len = ctx.reg();
            let _ = writeln!(out, "  {raw_len} = sub i64 {hi_v}, {lo_v}");
            let _ = writeln!(out, "  {neg_cmp} = icmp slt i64 {raw_len}, 0");
            let _ = writeln!(out, "  {sub_len} = select i1 {neg_cmp}, i64 0, i64 {raw_len}");
            let sl_box = ctx.reg();
            let f1 = ctx.reg();
            let _ = writeln!(out, "  {sl_box} = alloca {{ ptr, i64 }}, align 8");
            let _ = writeln!(out, "  store ptr {sub_ptr}, ptr {sl_box}, align 8");
            let _ = writeln!(out, "  {f1} = getelementptr {{ ptr, i64 }}, ptr {sl_box}, i32 0, i32 1");
            let _ = writeln!(out, "  store i64 {sub_len}, ptr {f1}, align 8");
            Ok(ptr_to_int(&sl_box, ctx, out))
        }
        Expr::Deref(_) => match cabi::resolve_access(e, ctx.cabi, &ctx.var_types)? {
            Some(acc) => gen_caccess_load(&acc, ctx, out),
            None => Err("freestanding: dereference '*' requires a typed pointer (*T)".into()),
        },
        Expr::Field { obj, name } => {
            if infer_fs_slice_elem(obj, ctx).is_some() && (name == "ptr" || name == "len") {
                let sl_i = gen_expr(obj, ctx, out)?;
                let sp = int_to_ptr(&sl_i, ctx, out);
                if name == "ptr" {
                    let bp = ctx.reg();
                    let _ = writeln!(out, "  {bp} = load ptr, ptr {sp}, align 8");
                    return Ok(ptr_to_int(&bp, ctx, out));
                } else {
                    let lp = ctx.reg();
                    let len = ctx.reg();
                    let _ = writeln!(out, "  {lp} = getelementptr {{ ptr, i64 }}, ptr {sp}, i32 0, i32 1");
                    let _ = writeln!(out, "  {len} = load i64, ptr {lp}, align 8");
                    return Ok(len);
                }
            }
            match cabi::resolve_access(e, ctx.cabi, &ctx.var_types)? {
                Some(acc) => gen_caccess_load(&acc, ctx, out),
                None => Err("freestanding: field/index read requires a typed C pointer (*T)".into()),
            }
        }
        Expr::Index { obj, index } => {
            if let Some(elem_ty) = infer_fs_slice_elem(obj, ctx) {
                let sl_i = gen_expr(obj, ctx, out)?;
                let sp = int_to_ptr(&sl_i, ctx, out);
                let bp = ctx.reg();
                let _ = writeln!(out, "  {bp} = load ptr, ptr {sp}, align 8");
                let iv = gen_expr(index, ctx, out)?;
                let (el_llty, elem_sz, el_al) = fs_elem_llty_size_align(&elem_ty, ctx.cabi)?;
                if is_aggregate_type(&elem_ty, ctx.cabi).is_some() {
                    let off = ctx.reg();
                    let gp = ctx.reg();
                    let _ = writeln!(out, "  {off} = mul i64 {iv}, {elem_sz}");
                    let _ = writeln!(out, "  {gp} = getelementptr i8, ptr {bp}, i64 {off}");
                    return Ok(ptr_to_int(&gp, ctx, out));
                }
                let gp = ctx.reg();
                let _ = writeln!(out, "  {gp} = getelementptr {el_llty}, ptr {bp}, i64 {iv}");
                if el_llty == "ptr" {
                    let pv = ctx.reg();
                    let _ = writeln!(out, "  {pv} = load ptr, ptr {gp}, align {el_al}");
                    return Ok(ptr_to_int(&pv, ctx, out));
                } else if el_llty == "float" {
                    let fv = ctx.reg();
                    let _ = writeln!(out, "  {fv} = load float, ptr {gp}, align {el_al}");
                    return Ok(fp_to_i64(&fv, false, ctx, out));
                } else if el_llty == "double" {
                    let dv = ctx.reg();
                    let _ = writeln!(out, "  {dv} = load double, ptr {gp}, align {el_al}");
                    return Ok(fp_to_i64(&dv, true, ctx, out));
                } else if el_llty == "i64" {
                    let lv = ctx.reg();
                    let _ = writeln!(out, "  {lv} = load i64, ptr {gp}, align {el_al}");
                    return Ok(lv);
                } else {
                    let lv = ctx.reg();
                    let z = ctx.reg();
                    let is_u = matches!(&elem_ty, Type::Named(n) if n.starts_with('u') || n == "bool");
                    let op = if is_u { "zext" } else { "sext" };
                    let _ = writeln!(out, "  {lv} = load {el_llty}, ptr {gp}, align {el_al}");
                    let _ = writeln!(out, "  {z} = {op} {el_llty} {lv} to i64");
                    return Ok(z);
                }
            }
            match cabi::resolve_access(e, ctx.cabi, &ctx.var_types)? {
                Some(acc) => gen_caccess_load(&acc, ctx, out),
                None => Err("freestanding: field/index read requires a typed C pointer (*T)".into()),
            }
        }
        Expr::Unary {
            op: UnOp::Neg,
            expr,
        } => {
            let fk = ctx.float_kind(expr);
            let v = gen_expr(expr, ctx, out)?;
            if let Some(is_f64) = fk {
                let fp = i64_to_fp(&v, is_f64, ctx, out);
                let fty = if is_f64 { "double" } else { "float" };
                let r = ctx.reg();
                let _ = writeln!(out, "  {r} = fneg {fty} {fp}");
                return Ok(fp_to_i64(&r, is_f64, ctx, out));
            }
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
            let lf = ctx.float_kind(lhs);
            let rf = ctx.float_kind(rhs);
            if let Some(target_f64) = match (lf, rf) {
                (Some(false), Some(true)) if matches!(&**rhs, Expr::Float(_)) => Some(false),
                (Some(true), Some(false)) if matches!(&**lhs, Expr::Float(_)) => Some(false),
                (Some(a), Some(b)) => Some(a || b),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            } {
                if matches!(
                    op,
                    BinOp::Add
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::Div
                        | BinOp::Eq
                        | BinOp::Ne
                        | BinOp::Lt
                        | BinOp::Le
                        | BinOp::Gt
                        | BinOp::Ge
                ) {
                    let eval_fp = |e: &Expr, fk: Option<bool>, ctx: &mut Ctx, out: &mut String| -> Result<String, String> {
                        if let Expr::Float(f) = e {
                            let r = ctx.reg();
                            if target_f64 {
                                let bits = f.to_bits() as i64;
                                let _ = writeln!(out, "  {r} = bitcast i64 {bits} to double");
                            } else {
                                let bits = (*f as f32).to_bits() as i32;
                                let _ = writeln!(out, "  {r} = bitcast i32 {bits} to float");
                            }
                            return Ok(r);
                        }
                        let rv = gen_expr(e, ctx, out)?;
                        match fk {
                            Some(src_f64) => {
                                let fp = i64_to_fp(&rv, src_f64, ctx, out);
                                if src_f64 == target_f64 {
                                    Ok(fp)
                                } else if target_f64 {
                                    let d = ctx.reg();
                                    let _ = writeln!(out, "  {d} = fpext float {fp} to double");
                                    Ok(d)
                                } else {
                                    let f = ctx.reg();
                                    let _ = writeln!(out, "  {f} = fptrunc double {fp} to float");
                                    Ok(f)
                                }
                            }
                            None => {
                                let fty = if target_f64 { "double" } else { "float" };
                                let op_c = if ctx.is_unsigned_expr(e) { "uitofp" } else { "sitofp" };
                                let f = ctx.reg();
                                let _ = writeln!(out, "  {f} = {op_c} i64 {rv} to {fty}");
                                Ok(f)
                            }
                        }
                    };
                    let fa = eval_fp(lhs, lf, ctx, out)?;
                    let fb = eval_fp(rhs, rf, ctx, out)?;
                    let fty = if target_f64 { "double" } else { "float" };
                    let r = ctx.reg();
                    return match op {
                        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div => {
                            let opn = match op {
                                BinOp::Add => "fadd",
                                BinOp::Sub => "fsub",
                                BinOp::Mul => "fmul",
                                _ => "fdiv",
                            };
                            let _ = writeln!(out, "  {r} = {opn} {fty} {fa}, {fb}");
                            Ok(fp_to_i64(&r, target_f64, ctx, out))
                        }
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                            let cc = match op {
                                BinOp::Eq => "oeq",
                                BinOp::Ne => "one",
                                BinOp::Lt => "olt",
                                BinOp::Le => "ole",
                                BinOp::Gt => "ogt",
                                _ => "oge",
                            };
                            let _ = writeln!(out, "  {r} = fcmp {cc} {fty} {fa}, {fb}");
                            let z = ctx.reg();
                            let _ = writeln!(out, "  {z} = zext i1 {r} to i64");
                            Ok(z)
                        }
                        _ => unreachable!(),
                    };
                }
            }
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
                if matches!(m.as_str(), "mem" | "io" | "cpu" | "atomic" | "bits") {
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
                        let mut call_args: Vec<String> = fs_result_arg(&m.ret, ctx, out).into_iter().collect();
                        call_args.push(format!("i64 {}", gen_expr(obj, ctx, out)?));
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
            if name == "slice" && args.len() == 2 {
                let ptr_i = gen_expr(&args[0], ctx, out)?;
                let len_v = gen_expr(&args[1], ctx, out)?;
                let p = int_to_ptr(&ptr_i, ctx, out);
                let sl_box = ctx.reg();
                let f1 = ctx.reg();
                let _ = writeln!(out, "  {sl_box} = alloca {{ ptr, i64 }}, align 8");
                let _ = writeln!(out, "  store ptr {p}, ptr {sl_box}, align 8");
                let _ = writeln!(out, "  {f1} = getelementptr {{ ptr, i64 }}, ptr {sl_box}, i32 0, i32 1");
                let _ = writeln!(out, "  store i64 {len_v}, ptr {f1}, align 8");
                return Ok(ptr_to_int(&sl_box, ctx, out));
            }
            if name == "len" && args.len() == 1 {
                if let Some((_, n)) = infer_fs_array_type(&args[0], ctx) {
                    return Ok(n.to_string());
                }
                if infer_fs_slice_elem(&args[0], ctx).is_some() {
                    let sl_i = gen_expr(&args[0], ctx, out)?;
                    let sp = int_to_ptr(&sl_i, ctx, out);
                    let lp = ctx.reg();
                    let len = ctx.reg();
                    let _ = writeln!(out, "  {lp} = getelementptr {{ ptr, i64 }}, ptr {sp}, i32 0, i32 1");
                    let _ = writeln!(out, "  {len} = load i64, ptr {lp}, align 8");
                    return Ok(len);
                }
            }
            if let Some(f) = ctx.fns.get(name).copied() {
                if f.params.len() != args.len() {
                    return Err(format!(
                        "freestanding subset: '{name}' expects {} argument(s), got {}",
                        f.params.len(),
                        args.len()
                    ));
                }
                let mut vals: Vec<String> = fs_result_arg(&f.ret, ctx, out).into_iter().collect();
                for a in args {
                    vals.push(format!("i64 {}", gen_expr(a, ctx, out)?));
                }
                let r = ctx.reg();
                let _ = writeln!(
                    out,
                    "  {r} = call i64 @fs_{}({})",
                    name,
                    vals.join(", ")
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
                let params: Vec<&Type> = ef.params.iter().map(|p| &p.ty).collect();
                let abi = abi.as_deref();
                let sig = declare_fs_extern(ef, dllimport, abi, ctx)?;
                return fs_c_call(&format!("@{}", ef.name), (&params, &ef.ret, abi), &sig, args, ctx, out);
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
                let params: Vec<&Type> = params.iter().collect();
                let abi = abi.as_deref();
                let sig =
                    fs_signature(&format!("fn pointer '{name}'"), &params, &ret, abi, ctx.target, ctx.cabi)?;
                return fs_c_call(&fn_p, (&params, &ret, abi), &sig, args, ctx, out);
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
  .bss : {
    __bss_start = .;
    *(.bss .bss.*) *(COMMON)
    __bss_end = .;
  }
}
"#
}

/// 64-bit Multiboot1 long-mode bootstrap `_start` shim (`x86_64-unknown-none`).
/// Preserves Multiboot1 magic (`eax` -> `edi`) and boot info pointer (`ebx` -> `esi`),
/// zeroes `.bss`, configures 4-level 2MiB identity paging (0..1GiB), enters long mode,
/// and invokes `kmain(magic, mbi_ptr)`.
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
    /* Preserve Multiboot magic (eax) & info struct pointer (ebx) in callee-saved regs */
    movl %eax, %ebp
    movl %ebx, %edx
    movl $stack_top, %esp

    /* Zero .bss (__bss_start .. __bss_end) BEFORE populating page tables */
    movl $__bss_start, %edi
    movl $__bss_end, %ecx
    subl %edi, %ecx
    shrl $2, %ecx
    xorl %eax, %eax
    rep stosl
    movl %edx, %esi
    movl %ebp, %edx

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

    /* Restore saved Multiboot registers in EBP (magic) / ESI (mbi) */
    movl %ebp, %edi

    /* Load CR3 with PML4 */
    movl $p4_table, %eax
    movl %eax, %cr3

    /* Enable PAE (CR4 bit 5) and SSE: OSFXSR (bit 9) and OSXMMEXCPT
       (bit 10). Compiled x86_64 code uses SSE registers, so without
       them the first SSE instruction raises #UD. */
    movl %cr4, %eax
    orl $((1 << 5) | (1 << 9) | (1 << 10)), %eax
    movl %eax, %cr4

    /* Enable Long Mode in IA32_EFER (MSR 0xC0000080, bit 8) */
    movl $0xC0000080, %ecx
    rdmsr
    orl $(1 << 8), %eax
    wrmsr

    /* Enable paging + PE */
    movl %cr0, %eax
    andl $~(1 << 2), %eax      /* CR0.EM off: no x87/SSE emulation trap */
    orl $0x80000003, %eax      /* PG, PE and MP */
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
    /* Zero-extend saved magic (%ebp -> %rdi) and mbi ptr (%esi -> %rsi) */
    movl %ebp, %edi
    movl %esi, %esi
    call kmain
    /* Exit QEMU via isa-debug-exit (exit code = (eax << 1) | 1) */
    outl %eax, $0xf4
2:  hlt
    jmp 2b
"#
}

/// 64-bit Multiboot2 long-mode bootstrap `_start` shim (`x86_64-unknown-none`).
pub fn start_asm_x86_64_multiboot2() -> &'static str {
    r#".file "lumen-os64-mb2-start"
.section .multiboot2,"a"
.align 8
mb2_start:
    .long 0xE85250D6
    .long 0
    .long mb2_end - mb2_start
    .long -(0xE85250D6 + 0 + (mb2_end - mb2_start))
    .short 0
    .short 0
    .long 8
mb2_end:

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
    movl %eax, %ebp
    movl %ebx, %edx
    movl $stack_top, %esp
    movl $__bss_start, %edi
    movl $__bss_end, %ecx
    subl %edi, %ecx
    shrl $2, %ecx
    xorl %eax, %eax
    rep stosl
    movl %edx, %esi
    movl $p3_table, %eax
    orl $0x03, %eax
    movl %eax, p4_table
    movl $p2_table, %eax
    orl $0x03, %eax
    movl %eax, p3_table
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
    movl $p4_table, %eax
    movl %eax, %cr3
    /* PAE plus SSE (OSFXSR, OSXMMEXCPT); see the Multiboot1 stub. */
    movl %cr4, %eax
    orl $((1 << 5) | (1 << 9) | (1 << 10)), %eax
    movl %eax, %cr4
    movl $0xC0000080, %ecx
    rdmsr
    orl $(1 << 8), %eax
    wrmsr
    movl %cr0, %eax
    andl $~(1 << 2), %eax      /* CR0.EM off: no x87/SSE emulation trap */
    orl $0x80000003, %eax      /* PG, PE and MP */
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
    movl %ebp, %edi
    movl %esi, %esi
    call kmain
    outl %eax, $0xf4
2:  hlt
    jmp 2b
"#
}

pub fn linker_script_x86_64() -> &'static str {
    r#"ENTRY(_start)
SECTIONS {
  . = 1M;
  .text : { *(.multiboot) *(.multiboot2) *(.text .text.*) }
  .rodata : { *(.rodata .rodata.*) }
  .data : { *(.data .data.*) }
  .bss : {
    __bss_start = .;
    *(.bss .bss.*) *(COMMON)
    __bss_end = .;
  }
}
"#
}

pub fn linker_script_x86_64_higher_half() -> &'static str {
    r#"ENTRY(_start)
KERNEL_VMA = 0xFFFFFFFF80000000;
SECTIONS {
  . = 0x100000;
  .boot : { KEEP(*(.multiboot)) KEEP(*(.multiboot2)) }
  . += KERNEL_VMA;
  .text ALIGN(4096) : AT(ADDR(.text) - KERNEL_VMA) { *(.text .text.*) }
  .rodata ALIGN(4096) : AT(ADDR(.rodata) - KERNEL_VMA) { *(.rodata .rodata.*) }
  .data ALIGN(4096) : AT(ADDR(.data) - KERNEL_VMA) { *(.data .data.*) }
  .bss ALIGN(4096) : AT(ADDR(.bss) - KERNEL_VMA) {
    __bss_start = .;
    *(.bss .bss.*) *(COMMON)
    __bss_end = .;
  }
}
"#
}

/// 64-bit AArch64 OS kernel `_start` shim (`aarch64-unknown-none`).
/// Parks secondary SMP cores, drops EL2 -> EL1, zeroes `.bss`, and calls `kmain`.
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
    mrs x0, mpidr_el1
    and x0, x0, #0xFF
    cbnz x0, 2f

    mrs x0, CurrentEL
    lsr x0, x0, #2
    cmp x0, #2
    b.ne 1f
    mov x0, #(1 << 31)
    msr hcr_el2, x0
    mov x0, #0x3c5
    msr spsr_el2, x0
    adr x0, 1f
    msr elr_el2, x0
    eret
1:
    ldr x0, =stack_top
    mov sp, x0

    ldr x1, =__bss_start
    ldr x2, =__bss_end
3:
    cmp x1, x2
    b.hs 4f
    str xzr, [x1], #8
    b 3b
4:
    bl kmain
2:  wfi
    b 2b
"#
}

pub fn linker_script_aarch64() -> &'static str {
    r#"ENTRY(_start)
SECTIONS {
  . = 0x40080000;
  .text : { KEEP(*(.text.boot)) *(.text .text.*) }
  .rodata : { *(.rodata .rodata.*) }
  .data : { *(.data .data.*) }
  .bss : {
    __bss_start = .;
    *(.bss .bss.*) *(COMMON)
    __bss_end = .;
  }
}
"#
}

/// 64-bit RISC-V bare-metal `_start` shim (`riscv64-unknown-none-elf`).
pub fn start_asm_riscv64() -> &'static str {
    r#".file "lumen-riscv64-start"
.section .bss
.align 16
stack_bottom:
    .skip 65536
stack_top:

.section .text.init
.globl _start
_start:
    csrr t0, mhartid
    bnez t0, 2f
    la sp, stack_top
    la t1, __bss_start
    la t2, __bss_end
1:
    bgeu t1, t2, 3f
    sd zero, 0(t1)
    addi t1, t1, 8
    j 1b
3:
    call kmain
2:
    wfi
    j 2b
"#
}

pub fn linker_script_riscv64() -> &'static str {
    r#"ENTRY(_start)
SECTIONS {
  . = 0x80000000;
  .text : { KEEP(*(.text.init)) *(.text .text.*) }
  .rodata : { *(.rodata .rodata.*) }
  .data : { *(.data .data.*) }
  .bss : {
    __bss_start = .;
    *(.bss .bss.*) *(COMMON)
    __bss_end = .;
  }
}
"#
}

/// ARM Cortex-M4/M7 hard-float bare-metal `_start` shim (`thumbv7em-none-eabihf`).
pub fn start_asm_thumbv7em() -> &'static str {
    r#".syntax unified
.thumb
.section .isr_vector,"a",%progbits
.global _isr_vector
_isr_vector:
    .word __stack_top
    .word Reset_Handler

.section .text.Reset_Handler,"ax",%progbits
.global Reset_Handler
.thumb_func
Reset_Handler:
    ldr r0, =__bss_start
    ldr r1, =__bss_end
    movs r2, #0
1:
    cmp r0, r1
    itt lt
    strlt r2, [r0], #4
    blt 1b
    bl fs_entry
2:
    wfi
    b 2b
"#
}

pub fn linker_script_thumbv7em() -> &'static str {
    r#"ENTRY(Reset_Handler)
SECTIONS {
  . = 0x08000000;
  .isr_vector : { KEEP(*(.isr_vector)) }
  .text : { *(.text .text.*) }
  .rodata : { *(.rodata .rodata.*) }
  .data : { *(.data .data.*) }
  .bss : {
    __bss_start = .;
    *(.bss .bss.*) *(COMMON)
    __bss_end = .;
  }
  . = . + 16384;
  __stack_top = .;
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
        assert!(ir("fn f(x: Dynamic) -> i64:\n    return 1\nfn entry() -> i64:\n    return 0\n")
            .unwrap_err()
            .contains("must be `i64`"));
    }

    #[test]
    fn wave_k2_freestanding_complete() {
        // 1. @naked without wrapper or alloca
        let naked_ir = ir(concat!(
            "@naked\n",
            "fn stub() -> void:\n",
            "    unsafe:\n",
            "        asm(\"iretq\", \"\")\n",
            "fn entry() -> i64:\n",
            "    return 0\n",
        ))
        .unwrap();
        assert!(naked_ir.contains("define void @stub() naked"));
        assert!(!naked_ir.contains("@fs_stub"));
        assert!(!naked_ir.contains("alloca"));

        // 2. Target-aware @interrupt (x86_64 vs aarch64 vs thumbv7em)
        let irq_src = "@interrupt\nfn isr(frame: ptr) -> void:\n    return\nfn kmain() -> i64:\n    return 0\n";
        let irq_x64 = ir_target(irq_src, TARGET_X86_64).unwrap();
        assert!(irq_x64.contains("define x86_intrcc void @isr(ptr byval([5 x i64]) %a0)"));
        let irq_arm64 = ir_target(irq_src, TARGET_AARCH64).unwrap();
        assert!(irq_arm64.contains("define void @isr(ptr %a0)"));
        assert!(!irq_arm64.contains("x86_intrcc"));
        let irq_cm4 = ir_target(irq_src, TARGET_THUMBV7EM).unwrap();
        assert!(irq_cm4.contains("define arm_aapcscc void @isr(ptr %a0)"));

        // 3. extern static, pub/@no_mangle static, @section, non-zero [T; N] & struct statics, slices, @panic_handler, @global_allocator
        let feat_ir = ir_target(
            concat!(
                "extern \"C\":\n",
                "    static EXT_BASE: u64\n",
                "repr(C) struct PciId:\n",
                "    vendor: u16\n",
                "    device: u16\n",
                "pub static LUT: [u32; 3] = [10, 20, 30]\n",
                "@section(\".rodata.pci\")\n",
                "@no_mangle\n",
                "static PCI_DEV: PciId = PciId(0x8086, 0x1234)\n",
                "@panic_handler\n",
                "fn kpanic(msg: ptr) -> void:\n",
                "    cpu.hlt()\n",
                "@global_allocator\n",
                "fn kalloc(sz: i64) -> ptr:\n",
                "    return 0x100000 as ptr\n",
                "@global_free\n",
                "fn kfree(p: ptr) -> void:\n",
                "    return\n",
                "fn kmain() -> i64:\n",
                "    let p = mem.alloc(64)\n",
                "    mem.free(p)\n",
                "    let s = LUT[1:3]\n",
                "    let sum: i64 = 0\n",
                "    for x in s:\n",
                "        sum = sum + x\n",
                "    let b = bits.extract(0xABCD, 4, 8)\n",
                "    let ins = bits.insert(0, 4, 4, 0xA)\n",
                "    let pc = bits.popcount(0xF0)\n",
                "    let v: u64 = PCI_DEV.vendor\n",
                "    let ok = atomic.cas_u8_acq_rel(&EXT_BASE, 0, 1)\n",
                "    let f: f32 = 1.5\n",
                "    let g: f32 = f + 2.0\n",
                "    if ok == 0:\n",
                "        raise b\"bad\"\n",
                "    return sum + len(s) + s[0] + b + ins + pc + (v as i64) + (g as i64)\n",
            ),
            TARGET_X86_64,
        )
        .unwrap();
        assert!(feat_ir.contains("@EXT_BASE = external constant i64"));
        assert!(feat_ir.contains("@LUT = constant [3 x i32] [i32 10, i32 20, i32 30]"));
        assert!(feat_ir.contains("@PCI_DEV = constant <{ i16, i16 }> <{ i16 32902, i16 4660 }>, align 2, section \".rodata.pci\""));
        assert!(feat_ir.contains("call i64 @fs_kalloc(i64 64)"));
        assert!(feat_ir.contains("call i64 @fs_kfree("));
        assert!(feat_ir.contains("call i64 @fs_kpanic("));
        assert!(feat_ir.contains("call i64 @llvm.ctpop.i64"));
        assert!(feat_ir.contains("cmpxchg ptr"));
        assert!(feat_ir.contains("acq_rel acquire, align 1"));
        assert!(feat_ir.contains("fadd float"));

        // 4. AArch64, RISC-V 64, AArch64 UEFI, AArch64 Win Driver
        let arm_ir = ir_target(
            concat!(
                "fn kmain() -> i64:\n",
                "    let el = cpu.mrs(b\"CurrentEL\")\n",
                "    cpu.dsb()\n",
                "    cpu.isb()\n",
                "    cpu.cli()\n",
                "    return el\n",
            ),
            TARGET_AARCH64,
        )
        .unwrap();
        assert!(arm_ir.contains("mrs $0, CurrentEL"));
        assert!(arm_ir.contains("dsb sy"));
        assert!(arm_ir.contains("msr daifset, #2"));

        let rv_ir = ir_target(
            concat!(
                "fn kmain() -> i64:\n",
                "    let st = cpu.csrr(b\"mstatus\")\n",
                "    cpu.csrw(b\"mscratch\", st)\n",
                "    cpu.cli()\n",
                "    return st\n",
            ),
            TARGET_RISCV64,
        )
        .unwrap();
        assert!(rv_ir.contains("target triple = \"riscv64-unknown-none-elf\""));
        assert!(rv_ir.contains("csrr $0, mstatus"));
        assert!(rv_ir.contains("csrw mscratch, $0"));
        assert!(rv_ir.contains("csrci mstatus, 8"));

        let a64_uefi = ir_target("export fn efi_main(img: ptr, st: ptr) -> i64:\n    return 0\n", TARGET_AARCH64_UEFI).unwrap();
        assert!(a64_uefi.contains("target triple = \"aarch64-unknown-uefi\""));
        assert!(!a64_uefi.contains("win64cc"));
        assert!(ir_target("export fn DriverEntry(d: ptr, r: ptr) -> i32:\n    return 0\n", TARGET_AARCH64_WIN_DRIVER)
            .unwrap()
            .contains("target triple = \"aarch64-pc-windows-msvc\""));

        // 5. Boot shims & linker scripts checks
        assert!(start_asm_x86_64().contains("__bss_start") && start_asm_x86_64().contains("movl %ebp, %edi"));
        // Long-mode stubs must enable SSE: compiled code uses SSE registers.
        for stub in [start_asm_x86_64(), start_asm_x86_64_multiboot2()] {
            assert!(stub.contains("(1 << 9) | (1 << 10)"));
            assert!(stub.contains("andl $~(1 << 2), %eax"));
        }
        assert!(start_asm_x86_64_multiboot2().contains("0xE85250D6"));
        assert!(linker_script_x86_64_higher_half().contains("0xFFFFFFFF80000000"));
        assert!(start_asm_aarch64().contains("mpidr_el1") && start_asm_aarch64().contains("eret"));
        assert!(start_asm_riscv64().contains("csrr t0, mhartid") && linker_script_riscv64().contains("0x80000000"));
        assert!(start_asm_thumbv7em().contains("Reset_Handler") && linker_script_thumbv7em().contains("0x08000000"));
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
