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
use crate::debug_info::{DebugInfo, DebugType, DebugVar};
use crate::cabi::{self, CLayout, CType, ResolvedCAccess};

mod boot;
mod types;
mod struct_abi;
mod memory;
mod memory_routines;
mod intrinsics;
mod statements;
mod values;
mod expressions;
pub use boot::*;
use types::*;
use struct_abi::*;
use memory::*;
use memory_routines::*;
use intrinsics::*;
use statements::*;
use values::*;
use expressions::*;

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
    generate_ir_with_entry(prog, target, debug_file, None)
}

/// `entry` is the function that the linker starts the image at, for an image
/// without the target's own start code.
pub fn generate_ir_with_entry(
    prog: &Program,
    target: &str,
    debug_file: Option<&str>,
    entry: Option<&str>,
) -> Result<String, String> {
    let ptr_size = ptr_size_for_target(target)?;

    let mut expanded = prog.to_vec();
    crate::consts::expand_program_with_ptr_size(&mut expanded, ptr_size)?;
    cabi::expand_layout_intrinsics_with_ptr_size(&mut expanded, ptr_size)?;
    let cabi = CLayout::from_program_with_ptr_size(&expanded, ptr_size)?;
    let collected = collect(&expanded, target)?;
    let mut dbg = debug_file.map(|f| {
        DebugInfo::new(f, target.contains("windows"), ptr_size as u32 * 8)
    });

    if let Some(name) = entry {
        if !collected.fns.get(name).is_some_and(|f| f.exported) {
            return Err(format!("--entry {name}: the program has no `export fn {name}`"));
        }
    }
    if target == TARGET && entry.is_none() && !collected.fns.contains_key("entry") {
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
        && entry.is_none()
        && !collected.fns.contains_key("entry")
        && !collected.fns.contains_key("kmain")
    {
        return Err(
            "freestanding build requires `fn entry() -> i64` (its result becomes the exit code)"
                .into(),
        );
    }
    if is_os_elf && entry.is_none() && !collected.fns.contains_key("kmain") && !collected.fns.contains_key("entry") {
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
            returns: Type::Unknown,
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
            bodies.push_str(&gen_naked_fn(f, &mut ctx).map_err(|e| at_statement(e, ctx.dbg_line))?);
            bodies.push('\n');
            c_wrappers_needed.remove(&f.name);
            continue;
        }
        bodies.push_str(&gen_fn(f, None, &mut ctx).map_err(|e| at_statement(e, ctx.dbg_line))?);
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
            bodies.push_str(&with_lines(gen_c_export_wrapper(f, target, &cabi)?, f, &f.name, ctx.dbg.as_deref_mut()));
            bodies.push('\n');
            c_wrappers_needed.remove(&f.name);
        }
    }

    if (target == TARGET || target == TARGET_THUMBV7EM) && !collected.fns.contains_key("entry")
        && collected.fns.contains_key("kmain")
    {
        let ir = "define i64 @fs_entry() {\nentry:\n  %r = call i64 @fs_kmain()\n  ret i64 %r\n}\n\n";
        bodies.push_str(&with_lines(ir.into(), collected.fns["kmain"], "fs_entry", dbg.as_mut()));
    }
    // If x86_64 / aarch64 / riscv64 OS wrote `fn entry()` instead of `fn kmain()`, expose `@kmain` forwarding to `@fs_entry`.
    if is_os_elf && entry.is_none() && !collected.fns.contains_key("kmain")
        && collected.fns.contains_key("entry")
    {
        let ir = "define i64 @kmain() {\nentry:\n  %r = call i64 @fs_entry()\n  ret i64 %r\n}\n\n";
        bodies.push_str(&with_lines(ir.into(), collected.fns["entry"], "kmain", dbg.as_mut()));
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
            returns: Type::Unknown,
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
        bodies.push_str(&gen_fn(m, Some(sname.as_str()), &mut ctx).map_err(|e| at_statement(e, ctx.dbg_line))?);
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
                    bodies.push_str(&with_lines(gen_c_export_wrapper(f, target, &cabi)?, f, &f.name, dbg.as_mut()));
                    bodies.push('\n');
                }
            }
        }
    }

    if decls.contains("@llvm.memset") || decls.contains("@llvm.memcpy.p0") {
        let int = if ptr_size == 4 { "i32" } else { "i64" };
        let defined = |name: &str| collected.fns.contains_key(name) || collected.externs.contains_key(name);
        bodies.push_str(&memory_routines(int, &defined));
    }
    if target == TARGET && [" sdiv i64", " udiv i64", " srem i64", " urem i64"].iter().any(|op| bodies.contains(op)) {
        let defined = |name: &str| collected.fns.contains_key(name) || collected.externs.contains_key(name);
        bodies.push_str(&division_routines(&defined));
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
        d.footer(&mut out);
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
                    res.externs.insert(ef.local.clone(), (ef, dllimport, Some(eb.abi.clone())));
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

/// `msg` with the line of the statement being generated, unless it has one.
fn at_statement(msg: String, line: usize) -> String {
    if line <= 1 || msg.starts_with("line ") || msg.contains("(line ") {
        return msg;
    }
    format!("{msg} (line {line})")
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
    /// What the function being generated returns.
    returns: Type,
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
    dbg: Option<&'a mut DebugInfo>,
    dbg_sp: Option<usize>,
    dbg_line: usize,
    dbg_vars: Vec<DebugVar>,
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

    /// The bytes of a `b"..."` literal, followed by a zero byte.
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
        let n = bytes.len() + 1;
        let _ = writeln!(
            self.globals,
            "{g} = private unnamed_addr constant [{n} x i8] c\"{enc}\\00\", align 1"
        );
        g
    }

    /// The units of a `u"..."` literal, followed by a zero unit.
    fn add_utf16_global(&mut self, units: &[u16]) -> String {
        let g = format!("@.fs_ustr{}", *self.str_count);
        *self.str_count += 1;
        let elems: Vec<String> = units.iter().chain(&[0]).map(|u| format!("i16 {u}")).collect();
        let n = elems.len();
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
        self.dbg_vars.push(DebugVar {
            name: name.to_string(),
            slot: s.clone(),
            line: self.dbg_line,
            ty: DebugType::Signed(64),
        });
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
            Expr::Unary { op: UnOp::Neg | UnOp::BitNot, expr } => self.is_unsigned_expr(expr),
            Expr::Binary { op: BinOp::Shl | BinOp::Shr, lhs, .. } => self.is_unsigned_expr(lhs),
            Expr::Binary {
                op:
                    BinOp::Add | BinOp::AddAssign
                    | BinOp::Sub
                    | BinOp::Mul
                    | BinOp::Div
                    | BinOp::Mod
                    | BinOp::BitAnd
                    | BinOp::BitOr
                    | BinOp::BitXor,
                lhs,
                rhs,
            } => self.is_unsigned_expr(lhs) || self.is_unsigned_expr(rhs),
            Expr::Call { callee, .. } => {
                let Expr::Ident(name) = &**callee else { return false };
                let ret = self
                    .fns
                    .get(name)
                    .map(|f| &f.ret)
                    .or_else(|| self.externs.get(name).map(|(ef, _, _)| &ef.ret));
                matches!(
                    ret,
                    Some(Type::Named(t)) if matches!(t.as_str(), "u8" | "u16" | "u32" | "u64" | "usize" | "ptr")
                ) || matches!(ret, Some(Type::Ptr(_) | Type::FnPtr { .. }))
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

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

fn msym(s: &str, m: &str) -> String {
    format!("fs_{}__{}", sanitize(s), sanitize(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ir(src: &str) -> Result<String, String> {
        let prog = crate::parse_program(src).expect("parse");
        generate_ir(&prog)
    }

    #[test]
    fn an_own_entry_replaces_kmain_and_must_be_exported() {
        let build = |src: &str| {
            let prog = crate::parse_program(src).expect("parse");
            generate_ir_with_entry(&prog, TARGET_X86_64, None, Some("start"))
        };
        assert!(build("export fn start() -> void:\n    cpu.hlt()\n").is_ok());
        let e = build("fn start() -> void:\n    cpu.hlt()\n").unwrap_err();
        assert!(e.contains("no `export fn start`"), "{e}");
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
