//! Native x86-64 backend (Intel syntax, Win64 ABI), lowering the AST to assembly
//! that must match interp.rs byte-for-byte. Values are NaN-boxed 64-bit words;
//! proven-int and proven-float locals get raw fast paths that skip the box.
//! Backed by the C runtime in runtime/lumen_rt.c. The GC scans the native stack
//! conservatively, so anything kept alive across a call must live in a frame slot.

use crate::ast::*;
use crate::dispatch::{DynPlan, RecvKind};
use crate::exports::{struct_uses_sret, AbiParamKind, AbiRet, AbiScalar, ExportFn, ExportPlan};
use crate::types::IntInfo;
use std::collections::HashMap;
use std::fmt::Write;

pub struct Codegen {
    rodata: String,
    str_count: usize,
    label_count: usize,
    externs: HashMap<String, ExternFn>,
    /// Library named by each extern's block, for error messages.
    extern_libs: HashMap<String, String>,
    fns: HashMap<String, FnDef>,
    structs: HashMap<String, StructDef>,
    methods: HashMap<(String, String), FnDef>,
    field_tables: String,
    /// Label of each string constant, so equal strings share one address
    /// (struct field names are matched by pointer before by text).
    str_labels: HashMap<String, String>,
    /// Field descriptors for `lumen_ffi_struct_arg`, by struct name (None:
    /// the struct has fields a Lumen value cannot fill).
    struct_descs: HashMap<String, Option<String>>,
    // Literal text -> writable 8-byte slot caching the runtime string
    // (PERF-04), and the .data lines that define those slots.
    lit_slots: std::collections::HashMap<String, String>,
    lit_data: String,
    // Per-call-site dynamic dispatch tables (P3-02 Stage B).
    dyn_tables: String,
    dyn_count: usize,
    int_info: IntInfo,

    raw_fns: std::collections::HashSet<String>,

    mir_sigs: crate::mir::SigMap,

    cur_line: u32,

    cabi: crate::cabi::CLayout,
}

struct FnCtx {
    locals: HashMap<String, i32>,
    local_kinds: HashMap<String, RecvKind>,
    var_types: HashMap<String, Type>,
    stack_size: i32,
    loop_stack: Vec<(String, String, usize)>,
    try_depth: usize,
    struct_hint: Option<String>,
    func_name: String,

    raw_int: std::collections::HashSet<String>,

    raw_float: std::collections::HashSet<String>,

    raw_return: bool,

    tail_label: Option<String>,
    tail_params: Vec<(i32, bool)>,

    callee_saves: Vec<(&'static str, i32)>,
    next_callee: usize,

    float_loc: std::collections::HashMap<String, &'static str>,
    xmm_saves: Vec<(&'static str, i32)>,
    next_xmm: usize,
    // gen_impl reserved the XMM_POOL save slots at the top of the frame.
    xmm_region: bool,

    int_loc: std::collections::HashMap<String, String>,

    // Loop variables read outside their loop. The loop stores these in their
    // slot on every iteration; the others may live in a register only.
    escaping_loop_vars: std::collections::HashSet<String>,
}

// Callee-saved regs/xmm we borrow to keep hot-loop accumulators out of memory.
// Saved/restored in the prologue/epilogue (see gen_impl).
const XMM_POOL: [&str; 4] = ["xmm6", "xmm7", "xmm8", "xmm9"];

const CALLEE_POOL: [&str; 4] = ["r12", "r13", "r14", "r15"];

impl FnCtx {
    fn is_raw(&self, name: &str) -> bool {
        self.raw_int.contains(name)
    }

    fn raw_fval(&self, name: &str) -> bool {
        self.raw_float.contains(name)
    }
}

impl Default for Codegen {
    fn default() -> Self {
        Self::new()
    }
}

impl Codegen {
    pub fn new() -> Self {
        Codegen {
            rodata: String::new(),
            str_count: 0,
            label_count: 0,
            externs: HashMap::new(),
            extern_libs: HashMap::new(),
            fns: HashMap::new(),
            structs: HashMap::new(),
            methods: HashMap::new(),
            field_tables: String::new(),
            str_labels: HashMap::new(),
            struct_descs: HashMap::new(),
            lit_slots: std::collections::HashMap::new(),
            lit_data: String::new(),
            dyn_tables: String::new(),
            dyn_count: 0,
            int_info: IntInfo::default(),
            raw_fns: std::collections::HashSet::new(),
            mir_sigs: crate::mir::SigMap::default(),
            cur_line: 0,
            cabi: crate::cabi::CLayout::default(),
        }
    }

    fn err(&self, msg: impl std::fmt::Display) -> String {
        if self.cur_line > 0 {
            format!("{msg} (line {})", self.cur_line)
        } else {
            msg.to_string()
        }
    }

    fn check_arity(&self, name: &str, got: usize, want: usize) -> Result<(), String> {
        if got == want {
            Ok(())
        } else {
            Err(self.err(format!(
                "function '{name}' expects {want} argument(s), got {got}"
            )))
        }
    }

    // Cooperative GC safepoint: call the collector if enough was allocated since
    // the last collection. Only poll where the stack is scannable (live values
    // spilled to slots).
    fn emit_poll(&mut self, out: &mut String) {
        let skip = self.new_label("gcskip");
        out.push_str("    cmp qword ptr [rip + lumen_allocs_since_gc], 512\n");
        let _ = writeln!(out, "    jl {skip}");
        out.push_str("    call lumen_gc_collect\n");
        let _ = writeln!(out, "{skip}:");
    }

    fn poll_cond(&mut self, body: &[Stmt], out: &mut String) {
        if !Self::body_noalloc(body) {
            self.emit_poll(out);
        }
    }

    fn new_label(&mut self, base: &str) -> String {
        self.label_count += 1;
        format!(".L{}_{}", base, self.label_count)
    }

    fn new_unique(&mut self) -> usize {
        self.label_count += 1;
        self.label_count
    }

    // Unbox a LumenVal integer word in `rax` into raw signed `i64` in `rax`.
    // Fast path handles inline 48-bit TAG_INT (0x7FF9); slow path preserves
    // volatile regs + 16-byte stack alignment and calls `lumen_to_int` for OBJ_INT64.
    fn emit_unbox_val(&mut self, out: &mut String) {
        let fast = self.new_label("ub_fast");
        let done = self.new_label("ub_done");
        out.push_str("    mov rcx, rax\n    shr rcx, 48\n    cmp rcx, 0x7FF9\n");
        let _ = writeln!(out, "    je {fast}");
        out.push_str(
            "    push rdx\n    push r8\n    push r9\n    push r10\n    push r11\n\
             \x20   mov rcx, rsp\n    and rsp, -16\n    sub rsp, 48\n    mov [rsp+32], rcx\n\
             \x20   mov rcx, rax\n    call lumen_to_int\n\
             \x20   mov rsp, [rsp+32]\n\
             \x20   pop r11\n    pop r10\n    pop r9\n    pop r8\n    pop rdx\n",
        );
        let _ = writeln!(out, "    jmp {done}\n{fast}:");
        out.push_str("    shl rax, 16\n    sar rax, 16\n");
        let _ = writeln!(out, "{done}:");
    }

    /// `emit_unbox_val` for a typed C access base: the slow path calls
    /// `lumen_caddr`, so a cbuf (a repr(C) struct held by value) yields its
    /// storage address.
    fn emit_unbox_addr(&mut self, out: &mut String) {
        let fast = self.new_label("ua_fast");
        let done = self.new_label("ua_done");
        out.push_str("    mov rcx, rax\n    shr rcx, 48\n    cmp rcx, 0x7FF9\n");
        let _ = writeln!(out, "    je {fast}");
        out.push_str(
            "    push rdx\n    push r8\n    push r9\n    push r10\n    push r11\n\
             \x20   mov rcx, rsp\n    and rsp, -16\n    sub rsp, 48\n    mov [rsp+32], rcx\n\
             \x20   mov rcx, rax\n    call lumen_caddr\n\
             \x20   mov rsp, [rsp+32]\n\
             \x20   pop r11\n    pop r10\n    pop r9\n    pop r8\n    pop rdx\n",
        );
        let _ = writeln!(out, "    jmp {done}\n{fast}:");
        out.push_str("    shl rax, 16\n    sar rax, 16\n");
        let _ = writeln!(out, "{done}:");
    }

    // Box a raw signed `i64` in `rax` into a NaN-boxed `LumenVal` in `rax`.
    // Fast path handles values fitting signed 48 bits; slow path preserves volatile
    // regs + 16-byte stack alignment and calls `lumen_from_int` (OBJ_INT64).
    fn emit_box_val(&mut self, out: &mut String) {
        let fast = self.new_label("bx_fast");
        let done = self.new_label("bx_done");
        out.push_str("    mov rcx, rax\n    shl rcx, 16\n    sar rcx, 16\n    cmp rcx, rax\n");
        let _ = writeln!(out, "    je {fast}");
        out.push_str(
            "    push rdx\n    push r8\n    push r9\n    push r10\n    push r11\n\
             \x20   mov rcx, rsp\n    and rsp, -16\n    sub rsp, 48\n    mov [rsp+32], rcx\n\
             \x20   mov rcx, rax\n    call lumen_from_int\n\
             \x20   mov rsp, [rsp+32]\n\
             \x20   pop r11\n    pop r10\n    pop r9\n    pop r8\n    pop rdx\n",
        );
        let _ = writeln!(out, "    jmp {done}\n{fast}:");
        out.push_str("    mov rcx, 0xFFFFFFFFFFFF\n    and rax, rcx\n");
        out.push_str("    mov rcx, 0x7FF9000000000000\n    or rax, rcx\n");
        let _ = writeln!(out, "{done}:");
    }

    // Canonicalize on the way out of raw SSE arithmetic and locals.
    fn box_float(&mut self, out: &mut String) {
        let done = self.new_label("boxed_float");
        out.push_str("    ucomisd xmm0, xmm0\n    movq rax, xmm0\n");
        let _ = writeln!(
            out,
            "    jnp {done}\n    mov rax, {LUMEN_CANON_NAN_BITS}\n{done}:"
        );
    }

    fn add_string(&mut self, s: &str) -> String {
        if let Some(l) = self.str_labels.get(s) {
            return l.clone();
        }
        let label = format!(".str{}", self.str_count);
        self.str_count += 1;
        let _ = writeln!(self.rodata, "{}: .asciz \"{}\"", label, escape(s));
        self.str_labels.insert(s.to_string(), label.clone());
        label
    }

    /// Position of field `name` when every struct that declares it puts it
    /// at the same index; -1 when they disagree or none declares it.
    fn field_hint(&self, name: &str) -> i64 {
        let mut pos: Option<usize> = None;
        for sd in self.structs.values() {
            if let Some(i) = sd.fields.iter().position(|f| f.name == name) {
                match pos {
                    None => pos = Some(i),
                    Some(p) if p == i => {}
                    Some(_) => return -1,
                }
            }
        }
        pos.map_or(-1, |p| p as i64)
    }

    // Load a string literal into rax. The runtime builds the string on first
    // use and caches it in a per-literal slot (PERF-04).
    /// Label of the `lumen_ffi_struct_arg` descriptor for repr(C) struct
    /// `name`, emitted once; None when a field cannot be filled from a Lumen
    /// value.
    fn struct_desc(&mut self, name: &str) -> Option<String> {
        if let Some(l) = self.struct_descs.get(name) {
            return l.clone();
        }
        let fields: Option<Vec<(String, usize, u8)>> = self.cabi.structs.get(name).and_then(|cs| {
            cs.pack_fields()
                .map(|fs| fs.into_iter().map(|(n, o, k)| (n.to_string(), o, k)).collect())
        });
        let label = fields.map(|fields| {
            let label = format!(".sdesc{}", self.struct_descs.len());
            let name_lbl = self.add_string(name);
            let mut rows = vec![format!("    .quad {name_lbl}, {}, 0", fields.len())];
            for (f, off, kind) in &fields {
                let fl = self.add_string(f);
                rows.push(format!("    .quad {fl}, {off}, {kind}"));
            }
            let _ = writeln!(self.rodata, "    .p2align 3\n{label}:\n{}", rows.join("\n"));
            label
        });
        self.struct_descs.insert(name.to_string(), label.clone());
        label
    }

    fn emit_str_lit(&mut self, s: &str, out: &mut String) {
        let lbl = self.add_string(s);
        let slot = if let Some(slot) = self.lit_slots.get(s) {
            slot.clone()
        } else {
            let slot = format!(".strlit{}", self.lit_slots.len());
            let _ = writeln!(self.lit_data, "    .p2align 3\n{slot}: .quad 0");
            self.lit_slots.insert(s.to_string(), slot.clone());
            slot
        };
        let _ = writeln!(out, "    lea rcx, [rip + {lbl}]");
        let _ = writeln!(out, "    mov rdx, {}", s.len());
        let _ = writeln!(out, "    lea r8, [rip + {slot}]");
        out.push_str("    call lumen_str_lit\n");
    }

    fn add_double(&mut self, bits: u64) -> String {
        let label = format!(".fconst{}", self.str_count);
        self.str_count += 1;
        let _ = writeln!(self.rodata, "{label}: .quad {bits}");
        label
    }

    fn fnsym(name: &str) -> String {
        format!("lm_{name}")
    }

    fn fnsym_raw(name: &str) -> String {
        format!("lm_{name}.raw")
    }
    fn methodsym(struct_name: &str, method: &str) -> String {
        format!("lm_{struct_name}__{method}")
    }

    fn reject_unsupported_items(prog: &Program) -> Result<(), String> {
        for it in prog {
            match it {
                Item::Fn(f) if f.has_attr("nogc") || f.has_attr("gpu") || f.has_attr("gpu_device") => {
                    return Err("@nogc/@gpu requires the LLVM backend".into());
                }
                Item::Static { .. } => {
                    return Err("static declarations require the LLVM backend".into());
                }
                Item::Struct(s) if s.methods.iter().any(|m| m.has_attr("nogc")) => {
                    return Err("@nogc methods require the LLVM backend".into());
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn generate(&mut self, prog: &Program) -> Result<String, String> {
        Self::reject_unsupported_items(prog)?;
        self.generate_impl(prog, None)
    }

    /// Emit a DLL image: no `main`, a one-time library initializer built from
    /// top-level statements, and a C-ABI wrapper for every validated export.
    pub fn generate_cdylib(
        &mut self,
        prog: &Program,
        exports: &ExportPlan,
    ) -> Result<String, String> {
        if exports.is_empty() {
            return Err("cdylib requires at least one `export fn`".to_string());
        }
        Self::reject_unsupported_items(prog)?;
        self.generate_impl(prog, Some(exports))
    }

    fn generate_impl(
        &mut self,
        prog: &Program,
        exports: Option<&ExportPlan>,
    ) -> Result<String, String> {
        let is_lib = exports.is_some();
        self.cabi = crate::cabi::CLayout::from_program(prog)?;
        self.int_info = crate::types::analyze(prog);

        self.mir_sigs = crate::mir::SigMap::from_program_with_info(prog, &self.int_info);

        let mut top_stmts: Vec<Stmt> = Vec::new();
        for item in prog {
            match item {
                Item::Fn(f) => {
                    self.fns.insert(f.name.clone(), f.clone());
                }
                Item::ExternBlock(b) => {
                    for ef in &b.fns {
                        let canon = crate::cabi::canonical_extern(ef, crate::cabi::DataModel::Llp64);
                        self.externs.insert(ef.name.clone(), canon);
                        self.extern_libs.insert(ef.name.clone(), b.lib.clone());
                    }
                }
                Item::Struct(s) => {
                    let entry = self
                        .structs
                        .entry(s.name.clone())
                        .or_insert_with(|| StructDef {
                            name: s.name.clone(),
                            type_params: Vec::new(),
                            trait_name: None,
                            target_type_args: Vec::new(),
                            fields: Vec::new(),
                            methods: Vec::new(),
                            is_pub: s.is_pub,
                            repr_c: s.repr_c,
                            packed: s.packed,
                            align: s.align,
                            is_union: s.is_union,
                            attrs: s.attrs.clone(),
                        });
                    if !s.fields.is_empty() {
                        entry.fields = s.fields.clone();
                    }
                    for m in &s.methods {
                        self.methods
                            .insert((s.name.clone(), m.name.clone()), m.clone());
                    }
                }
                Item::Stmt(s) => top_stmts.push(s.clone()),
                _ => {}
            }
        }

        let main_called = crate::refs::program_references_main(prog);
        let mut entry_body = top_stmts;
        // A DLL has no program entry point. Top-level statements are an explicit
        // library initializer, run once by the first export call. `main` is not
        // auto-invoked even if it exists.
        if !is_lib && !main_called && self.fns.contains_key("main") {
            entry_body.push(Stmt::ExprStmt(Expr::Call {
                callee: Box::new(Expr::Ident("main".to_string())),
                args: Vec::new(),
            }));
        }
        let entry_fn = FnDef {
            name: "__lumen_entry__".to_string(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret: Type::Unknown,
            body: entry_body,
            exported: false,
            is_pub: false,
            is_method: false,
            is_unsafe: false,
            fallible: false,
            attrs: Vec::new(),
            abi: None,
            is_async: false,
        };

        let mut out = String::new();
        out.push_str("    .intel_syntax noprefix\n    .text\n");
        if !is_lib {
            out.push_str("    .globl main\n");
        }
        out.push('\n');

        // Emit in source order: iterating self.fns (a HashMap) would randomize
        // fn order per build and break reproducible output.
        let fns: Vec<FnDef> = prog
            .iter()
            .filter_map(|it| match it {
                Item::Fn(f) => Some(f.clone()),
                _ => None,
            })
            .collect();

        // A function gets a second ".raw" entry point (unboxed Win64 ABI: ints in
        // registers, no NaN-box) when both params and return are proven int. Raw
        // callers jump straight to it and skip the box/unbox churn.
        self.raw_fns = fns
            .iter()
            .filter(|f| {
                !f.is_method
                    && !f.params.is_empty()
                    && self.int_info.int_ret.contains(&f.name)
                    && f.params
                        .iter()
                        .all(|p| self.int_info.is_ivar(&f.name, &p.name))
            })
            .map(|f| f.name.clone())
            .collect();
        for f in &fns {
            let body = self.gen_fn(&Self::fnsym(&f.name), f, None)?;
            out.push_str(&body);
            out.push('\n');

            if self.raw_fns.contains(&f.name) {
                let raw = self.gen_raw(&Self::fnsym_raw(&f.name), f)?;
                out.push_str(&raw);
                out.push('\n');
            }
        }

        let entry_sym = if is_lib {
            "lumen_library_init"
        } else {
            "lumen_user_main"
        };
        let entry_asm = self.gen_fn(entry_sym, &entry_fn, None)?;
        out.push_str(&entry_asm);
        out.push('\n');
        let methods: Vec<((String, String), FnDef)> = self
            .methods
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for ((sname, _mname), f) in &methods {
            let sym = Self::methodsym(sname, &f.name);
            let body = self.gen_fn(&sym, f, Some(sname.clone()))?;
            out.push_str(&body);
            out.push('\n');
        }

        // Register struct dunder operator methods for runtime dispatch.
        let mut op_regs: Vec<(String, String, i32, usize)> = Vec::new();
        for ((sname, mname), f) in &methods {
            if let Some((op_id, expected_arity)) = crate::ast::dunder_op_id(mname) {
                if let Some(exp) = expected_arity {
                    if f.params.len() != exp {
                        return Err(format!(
                            "{sname}.{mname} expects {exp} parameter(s) (including self), got {}",
                            f.params.len()
                        ));
                    }
                } else if f.params.is_empty() {
                    return Err(format!("{sname}.{mname} expects at least `self` parameter"));
                }
                op_regs.push((
                    sname.clone(),
                    Self::methodsym(sname, mname),
                    op_id,
                    f.params.len(),
                ));
            }
        }
        op_regs.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.cmp(&b.2)));
        let has_op_regs = !op_regs.is_empty();
        if has_op_regs {
            out.push_str(&seh_prologue("lumen_register_all_ops", "", 32, &[], &[]));
            for (sname, msym, op_id, arity) in &op_regs {
                let lbl = self.add_string(sname);
                let _ = writeln!(out, "    lea rcx, [rip + {lbl}]");
                let _ = writeln!(out, "    mov edx, {op_id}");
                let _ = writeln!(out, "    lea r8, [rip + {msym}]");
                let _ = writeln!(out, "    mov r9d, {arity}");
                out.push_str("    call lumen_register_op\n");
            }
            out.push_str("    add rsp, 32\n    pop rbp\n    ret\n    .seh_endproc\n\n");
        }

        if let Some(plan) = exports {
            for f in &plan.fns {
                out.push_str(&self.gen_export_wrapper(f)?);
                out.push('\n');
            }
        } else {
            out.push_str(&seh_prologue("main", "", 32, &[], &[]));

            out.push_str("    call lumen_set_args\n");

            // Hand the GC the base of the native stack (rbp here) so its conservative
            // scan knows where to start walking for live, possibly-pointer words.
            out.push_str("    mov rcx, rbp\n    call lumen_gc_init\n");
            if has_op_regs {
                out.push_str("    call lumen_register_all_ops\n");
            }
            // Source paths and statement columns, for runtime errors. Each
            // entry is the runtime's LumenSrcFile.
            let files = crate::srcmap::native_table();
            let mut table = String::from("    .p2align 3\n.lumen_srcfiles:\n");
            for (i, f) in files.iter().enumerate() {
                let path = self.add_string(&f.path);
                let _ = writeln!(self.rodata, ".lumen_srccols{i}:");
                for chunk in f.columns.chunks(64) {
                    let bytes: Vec<String> = chunk.iter().map(u8::to_string).collect();
                    let _ = writeln!(self.rodata, "    .byte {}", bytes.join(","));
                }
                let _ = writeln!(table, "    .quad {path}, .lumen_srccols{i}\n    .long {}, {}", f.columns.len(), f.hash);
            }
            self.rodata.push_str(&table);
            let _ = writeln!(out, "    lea rcx, [rip + .lumen_srcfiles]\n    mov edx, {}\n    call lumen_set_src_files", files.len());
            out.push_str("    call lumen_user_main\n    xor eax, eax\n");
            out.push_str("    add rsp, 32\n    pop rbp\n    ret\n    .seh_endproc\n\n");
        }

        out.push_str("\n    .section .rodata\n");
        out.push_str(&self.field_tables);
        out.push_str(&self.rodata);
        out.push_str(&self.dyn_tables);
        if !self.lit_data.is_empty() {
            out.push_str("\n    .data\n");
            out.push_str(&self.lit_data);
        }
        Ok(peephole(&out))
    }

    fn gen_fn(
        &mut self,
        sym: &str,
        f: &FnDef,
        struct_hint: Option<String>,
    ) -> Result<String, String> {
        self.gen_impl(sym, f, struct_hint, false)
    }

    fn used_body(name: &str, body: &[Stmt]) -> bool {
        body.iter().any(|s| Self::used_stmt(name, s))
    }

    fn body_assigns(name: &str, body: &[Stmt]) -> bool {
        body.iter().any(|s| Self::is_assigned(name, s))
    }

    /// Adds the variable of every `for` loop in `body` to `vars`.
    fn loop_vars<'a>(body: &'a [Stmt], vars: &mut std::collections::BTreeSet<&'a str>) {
        for s in body {
            match s {
                Stmt::For { var, body, .. } => {
                    vars.insert(var);
                    Self::loop_vars(body, vars);
                }
                Stmt::While { body, .. }
                | Stmt::Unsafe(body)
                | Stmt::Defer(body)
                | Stmt::ErrDefer(body) => Self::loop_vars(body, vars),
                Stmt::If {
                    then, elifs, els, ..
                } => {
                    Self::loop_vars(then, vars);
                    for (_, b) in elifs {
                        Self::loop_vars(b, vars);
                    }
                    if let Some(b) = els {
                        Self::loop_vars(b, vars);
                    }
                }
                Stmt::Try {
                    body, catch_body, ..
                } => {
                    Self::loop_vars(body, vars);
                    Self::loop_vars(catch_body, vars);
                }
                _ => {}
            }
        }
    }

    /// Whether a loop in `body` binds `name` as its variable.
    fn loop_binds(name: &str, body: &[Stmt]) -> bool {
        let mut vars = std::collections::BTreeSet::new();
        Self::loop_vars(body, &mut vars);
        vars.contains(name)
    }

    fn is_assigned(name: &str, s: &Stmt) -> bool {
        match s {
            Stmt::Assign { target, .. } => matches!(target, Expr::Ident(n) if n == name),
            Stmt::Let { name: n, .. } => n == name,
            Stmt::If {
                then, elifs, els, ..
            } => {
                then.iter().any(|s| Self::is_assigned(name, s))
                    || elifs
                        .iter()
                        .any(|(_, b)| b.iter().any(|s| Self::is_assigned(name, s)))
                    || els
                        .as_ref()
                        .is_some_and(|b| b.iter().any(|s| Self::is_assigned(name, s)))
            }
            Stmt::While { body, .. } => body.iter().any(|s| Self::is_assigned(name, s)),

            Stmt::For { var, body, .. } => {
                var == name || body.iter().any(|s| Self::is_assigned(name, s))
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                body.iter().any(|s| Self::is_assigned(name, s))
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                catch_var == name
                    || Self::body_assigns(name, body)
                    || Self::body_assigns(name, catch_body)
            }
            _ => false,
        }
    }

    fn used_stmt(name: &str, s: &Stmt) -> bool {
        Self::reads(name, s, true)
    }

    /// Whether `body` reads `name` outside the loops that bind it again. Such a
    /// read sees what an inner loop over `name` left behind.
    fn reads_here(name: &str, body: &[Stmt]) -> bool {
        body.iter().any(|s| Self::reads(name, s, false))
    }

    /// `rebound` also counts reads inside loops whose variable is `name`.
    fn reads(name: &str, s: &Stmt, rebound: bool) -> bool {
        match s {
            Stmt::Let { value, .. } => Self::used_expr(name, value),
            Stmt::Assign { target, value } => {
                Self::used_expr(name, target) || Self::used_expr(name, value)
            }
            Stmt::DerefAssign { ptr, value } => {
                Self::used_expr(name, ptr) || Self::used_expr(name, value)
            }
            Stmt::ExprStmt(e) => Self::used_expr(name, e),
            Stmt::Return(opt) => opt.as_ref().is_some_and(|e| Self::used_expr(name, e)),
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                Self::used_expr(name, cond)
                    || then.iter().any(|s| Self::reads(name, s, rebound))
                    || elifs.iter().any(|(c, b)| {
                        Self::used_expr(name, c) || b.iter().any(|s| Self::reads(name, s, rebound))
                    })
                    || els
                        .as_ref()
                        .is_some_and(|b| b.iter().any(|s| Self::reads(name, s, rebound)))
            }
            Stmt::While { cond, body } => {
                Self::used_expr(name, cond) || body.iter().any(|s| Self::reads(name, s, rebound))
            }
            Stmt::For { var, iter, body } => {
                Self::used_expr(name, iter)
                    || ((rebound || var != name)
                        && body.iter().any(|s| Self::reads(name, s, rebound)))
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                body.iter().any(|s| Self::reads(name, s, rebound))
                    || catch_body.iter().any(|s| Self::reads(name, s, rebound))
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                body.iter().any(|s| Self::reads(name, s, rebound))
            }
            Stmt::Raise(e) => Self::used_expr(name, e),
            Stmt::Yield(opt) => opt.as_ref().is_some_and(|e| Self::used_expr(name, e)),
            Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => false,
        }
    }

    fn used_expr(name: &str, e: &Expr) -> bool {
        match e {
            Expr::Ident(n) => n == name,
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Str(_)
            | Expr::ByteStr(_)
            | Expr::Utf16Str(_)
            | Expr::Bool(_)
            | Expr::Nil
            | Expr::Zeroed
            | Expr::SelfExpr => false,
            Expr::Unary { expr, .. }
            | Expr::Deref(expr)
            | Expr::AddrOf(expr)
            | Expr::Await(expr)
            | Expr::Cast { expr, .. } => Self::used_expr(name, expr),
            Expr::InlineAsm { inputs, .. } => inputs.iter().any(|a| Self::used_expr(name, a)),
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => false,
            Expr::Binary { lhs, rhs, .. } => {
                Self::used_expr(name, lhs) || Self::used_expr(name, rhs)
            }
            Expr::Call { callee, args } => {
                Self::used_expr(name, callee) || args.iter().any(|a| Self::used_expr(name, a))
            }
            Expr::NamedCall { callee, args } => {
                Self::used_expr(name, callee) || args.iter().any(|(_, a)| Self::used_expr(name, a))
            }
            Expr::Field { obj, .. } => Self::used_expr(name, obj),
            Expr::Method { obj, args, .. } => {
                Self::used_expr(name, obj) || args.iter().any(|a| Self::used_expr(name, a))
            }
            Expr::List(xs) => xs.iter().any(|x| Self::used_expr(name, x)),
            Expr::Map(kvs) => kvs
                .iter()
                .any(|(k, v)| Self::used_expr(name, k) || Self::used_expr(name, v)),
            Expr::Range { lo, hi } => Self::used_expr(name, lo) || Self::used_expr(name, hi),
            Expr::IfElse { cond, then, els } => {
                Self::used_expr(name, cond)
                    || Self::used_expr(name, then)
                    || Self::used_expr(name, els)
            }
            Expr::ListComp {
                elem, iter, cond, ..
            } => {
                Self::used_expr(name, elem)
                    || Self::used_expr(name, iter)
                    || cond.as_ref().is_some_and(|c| Self::used_expr(name, c))
            }
            Expr::Index { obj, index } => {
                Self::used_expr(name, obj) || Self::used_expr(name, index)
            }
            Expr::Slice { obj, lo, hi } => {
                Self::used_expr(name, obj)
                    || lo.as_ref().is_some_and(|e| Self::used_expr(name, e))
                    || hi.as_ref().is_some_and(|e| Self::used_expr(name, e))
            }
            Expr::FStr(parts) => parts.iter().any(|p| match p {
                FStrPart::Expr(pe) => Self::used_expr(name, pe),
                _ => false,
            }),

            Expr::Lambda { body, .. } => body.iter().any(|s| Self::used_stmt(name, s)),
            Expr::Closure { captures, .. } => captures.iter().any(|c| Self::used_expr(name, c)),
            Expr::TypeApp { callee, .. } => Self::used_expr(name, callee),
        }
    }

    fn faccum_safe(var: &str, body: &[Stmt]) -> bool {
        body.iter().all(|s| match s {
            Stmt::Assign {
                target: Expr::Ident(t),
                value,
            } if t == var => Self::frhs_safe(var, value),

            _ => !Self::used_stmt(var, s),
        })
    }

    // An int var is a safe register accumulator across a loop body when every use
    // either assigns it from an rhs that reads it only as a plain value (no escape)
    // or reads it without aliasing. Mirrors faccum_safe; var must be raw-int so its
    // slot holds an unboxed i64.
    /// Whether a loop may keep accumulators in registers. A raised error jumps
    /// to its handler and restores the registers saved at the `try`, so inside
    /// or around a `try` an update held only in a register would be lost.
    fn may_promote(body: &[Stmt], ctx: &FnCtx) -> bool {
        ctx.try_depth == 0 && !crate::llvmgen::has_trybody(body)
    }

    fn iaccum_safe(var: &str, body: &[Stmt]) -> bool {
        body.iter().all(|s| match s {
            Stmt::Assign {
                target: Expr::Ident(t),
                value,
            } if t == var => Self::irhs_safe(var, value),
            _ => !Self::used_stmt(var, s),
        })
    }

    fn irhs_safe(var: &str, e: &Expr) -> bool {
        match e {
            Expr::Ident(_) => true,
            Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Nil => true,
            Expr::Unary { expr, .. } => Self::irhs_safe(var, expr),
            Expr::Binary { lhs, rhs, .. } => Self::irhs_safe(var, lhs) && Self::irhs_safe(var, rhs),
            Expr::Index { obj, index } => {
                // Reading an element is fine; the var must not appear inside the
                // receiver/index in a way that aliases it (it can be the index value).
                Self::irhs_safe(var, obj) && Self::irhs_safe(var, index)
            }
            other => !Self::used_expr(var, other),
        }
    }

    fn frhs_safe(var: &str, e: &Expr) -> bool {
        match e {
            Expr::Ident(n) => {
                let _ = n;
                true
            }
            Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Nil => true,

            Expr::Unary { expr, .. } => Self::frhs_safe(var, expr),
            Expr::Binary { lhs, rhs, .. } => Self::frhs_safe(var, lhs) && Self::frhs_safe(var, rhs),

            other => !Self::used_expr(var, other),
        }
    }

    fn take_xmm(&self, ctx: &mut FnCtx) -> Option<&'static str> {
        if !ctx.xmm_region || ctx.next_xmm >= XMM_POOL.len() {
            return None;
        }
        let reg = XMM_POOL[ctx.next_xmm];
        // The slots gen_impl reserved: rbp-16, rbp-32, ...
        let slot = -16 * (ctx.next_xmm as i32 + 1);
        ctx.next_xmm += 1;
        ctx.xmm_saves.push((reg, slot));
        Some(reg)
    }

    /// Whether `body` contains a `while` or `for` loop at any depth.
    fn stmts_have_loop(body: &[Stmt]) -> bool {
        body.iter().any(|s| match s {
            Stmt::While { .. } | Stmt::For { .. } => true,
            Stmt::If {
                then, elifs, els, ..
            } => {
                Self::stmts_have_loop(then)
                    || elifs.iter().any(|(_, b)| Self::stmts_have_loop(b))
                    || els.as_deref().is_some_and(Self::stmts_have_loop)
            }
            Stmt::Try {
                body, catch_body, ..
            } => Self::stmts_have_loop(body) || Self::stmts_have_loop(catch_body),
            Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => Self::stmts_have_loop(b),
            Stmt::Let { .. }
            | Stmt::Assign { .. }
            | Stmt::DerefAssign { .. }
            | Stmt::ExprStmt(_)
            | Stmt::Return(_)
            | Stmt::Break
            | Stmt::Continue
            | Stmt::Raise(_)
            | Stmt::Yield(_)
            | Stmt::SrcLine(_) => false,
        })
    }

    fn has_tailcall(body: &[Stmt], fname: &str) -> bool {
        body.iter().any(|s| Self::stmt_tailcall(s, fname))
    }

    // Peels a leading `if cond { return x }` guard off a raw function, emitting it
    // as a pre-prologue branch into registers (no frame/spill): the recursion
    // base-case fast path (e.g. fib(n) for n < 2). Returns asm plus statements consumed.
    fn raw_base(&mut self, f: &FnDef, raw_abi: bool) -> Option<(String, usize)> {
        if !raw_abi {
            return None;
        }

        let mut idx = 0;
        if matches!(f.body.first(), Some(Stmt::SrcLine(_))) {
            idx = 1;
        }
        let if_stmt = f.body.get(idx)?;
        let (cond, then) = match if_stmt {
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } if elifs.is_empty() && els.is_none() => (cond, then),
            _ => return None,
        };

        let ret_expr = match then.as_slice() {
            [Stmt::Return(Some(e))] => e,
            [Stmt::SrcLine(_), Stmt::Return(Some(e))] => e,
            _ => return None,
        };

        let arg_regs = ["rcx", "rdx", "r8", "r9"];
        let param_reg = |name: &str| -> Option<&'static str> {
            f.params
                .iter()
                .position(|p| p.name == name)
                .filter(|&i| i < 4)
                .map(|i| arg_regs[i])
        };

        let ret_rax = |out: &mut String| -> bool {
            match ret_expr {
                Expr::Ident(n) => match param_reg(n) {
                    Some(r) => {
                        let _ = writeln!(out, "    mov rax, {r}");
                        true
                    }
                    None => false,
                },
                Expr::Int(v) => {
                    let _ = writeln!(out, "    mov rax, {v}");
                    true
                }
                _ => false,
            }
        };

        let (op, lhs, rhs) = match cond {
            Expr::Binary { op, lhs, rhs } if Self::is_cmpop(*op) => (*op, &**lhs, &**rhs),
            _ => return None,
        };

        let lhs_reg = match lhs {
            Expr::Ident(n) => param_reg(n)?,
            _ => return None,
        };

        let rhs_str = match rhs {
            Expr::Int(v) => {
                if *v >= i32::MIN as i64 && *v <= i32::MAX as i64 {
                    format!("{v}")
                } else {
                    return None;
                }
            }
            Expr::Ident(n) => param_reg(n)?.to_string(),
            _ => return None,
        };

        let skip = self.new_label("noskip");
        let jcc_false = Self::jcc_cfalse(op);
        let mut fast = String::new();
        let _ = writeln!(fast, "    cmp {lhs_reg}, {rhs_str}");
        let _ = writeln!(fast, "    {jcc_false} {skip}");
        if !ret_rax(&mut fast) {
            return None;
        }
        fast.push_str("    ret\n");
        let _ = writeln!(fast, "{skip}:");
        Some((fast, idx + 1))
    }

    fn is_cmpop(op: BinOp) -> bool {
        matches!(
            op,
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne
        )
    }

    fn jcc_cfalse(op: BinOp) -> &'static str {
        match op {
            BinOp::Lt => "jge",
            BinOp::Le => "jg",
            BinOp::Gt => "jle",
            BinOp::Ge => "jl",
            BinOp::Eq => "jne",
            BinOp::Ne => "je",
            _ => unreachable!("jcc_cfalse on non-comparison"),
        }
    }

    fn body_noalloc(body: &[Stmt]) -> bool {
        body.iter().all(Self::stmt_noalloc)
    }

    fn stmt_noalloc(s: &Stmt) -> bool {
        match s {
            Stmt::Let { value, .. } => Self::expr_noalloc(value),
            Stmt::Assign { target, value } => {
                Self::expr_noalloc(target) && Self::expr_noalloc(value)
            }
            Stmt::DerefAssign { ptr, value } => {
                Self::expr_noalloc(ptr) && Self::expr_noalloc(value)
            }
            Stmt::ExprStmt(e) => Self::expr_noalloc(e),
            Stmt::Return(opt) => opt.as_ref().map(Self::expr_noalloc).unwrap_or(true),
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                Self::expr_noalloc(cond)
                    && then.iter().all(Self::stmt_noalloc)
                    && elifs
                        .iter()
                        .all(|(c, b)| Self::expr_noalloc(c) && b.iter().all(Self::stmt_noalloc))
                    && els
                        .as_ref()
                        .map(|b| b.iter().all(Self::stmt_noalloc))
                        .unwrap_or(true)
            }
            Stmt::While { cond, body } => {
                Self::expr_noalloc(cond) && body.iter().all(Self::stmt_noalloc)
            }
            Stmt::For { iter, body, .. } => {
                Self::expr_noalloc(iter) && body.iter().all(Self::stmt_noalloc)
            }
            Stmt::Try {
                body, catch_body, ..
            } => body.iter().all(Self::stmt_noalloc) && catch_body.iter().all(Self::stmt_noalloc),
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                body.iter().all(Self::stmt_noalloc)
            }

            Stmt::Raise(_) | Stmt::Yield(_) => false,
            Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => true,
        }
    }

    fn expr_noalloc(e: &Expr) -> bool {
        match e {
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Bool(_)
            | Expr::Nil
            | Expr::Ident(_)
            | Expr::SizeOf(_)
            | Expr::AlignOf(_)
            | Expr::OffsetOf { .. } => true,
            Expr::Unary { expr, .. } | Expr::Deref(expr) => Self::expr_noalloc(expr),
            Expr::Binary { lhs, rhs, .. } => Self::expr_noalloc(lhs) && Self::expr_noalloc(rhs),
            Expr::Range { lo, hi } => Self::expr_noalloc(lo) && Self::expr_noalloc(hi),
            Expr::IfElse { cond, then, els } => {
                Self::expr_noalloc(cond) && Self::expr_noalloc(then) && Self::expr_noalloc(els)
            }

            _ => false,
        }
    }

    fn stmt_tailcall(s: &Stmt, fname: &str) -> bool {
        match s {
            Stmt::Return(Some(Expr::Call { callee, .. })) => {
                matches!(&**callee, Expr::Ident(n) if n == fname)
            }
            Stmt::If {
                then, elifs, els, ..
            } => {
                then.iter().any(|s| Self::stmt_tailcall(s, fname))
                    || elifs
                        .iter()
                        .any(|(_, b)| b.iter().any(|s| Self::stmt_tailcall(s, fname)))
                    || els
                        .as_ref()
                        .is_some_and(|b| b.iter().any(|s| Self::stmt_tailcall(s, fname)))
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                body.iter().any(|s| Self::stmt_tailcall(s, fname))
            }
            _ => false,
        }
    }

    fn gen_raw(&mut self, sym: &str, f: &FnDef) -> Result<String, String> {
        self.gen_impl(sym, f, None, true)
    }

    fn gen_caccess_addr(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<i32, String> {
        self.gen_expr(&acc.base, ctx, out)?;
        self.emit_unbox_addr(out);
        let addr_slot = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{addr_slot}], rax");
        for (idx_expr, stride) in &acc.dyn_terms {
            if self.is_kint(idx_expr, ctx) {
                self.eval_raw(idx_expr, ctx, out)?;
            } else {
                self.gen_expr(idx_expr, ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_to_int\n");
            }
            if *stride != 1 {
                let _ = writeln!(out, "    mov rcx, {}", *stride as i64);
                out.push_str("    imul rax, rcx\n");
            }
            let _ = writeln!(out, "    add [rbp{addr_slot}], rax");
        }
        if acc.const_offset != 0 {
            let _ = writeln!(out, "    mov rax, {}", acc.const_offset);
            let _ = writeln!(out, "    add [rbp{addr_slot}], rax");
        }
        Ok(addr_slot)
    }

    /// Run `c` when a by-value C variable holds C memory, and otherwise
    /// `ordinary` with the variable treated as unannotated.
    fn gen_by_what_it_holds(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        root: &str,
        ctx: &mut FnCtx,
        out: &mut String,
        c: impl FnOnce(&mut Self, &mut FnCtx, &mut String) -> Result<(), String>,
        ordinary: impl FnOnce(&mut Self, &mut FnCtx, &mut String) -> Result<(), String>,
    ) -> Result<(), String> {
        let (value, done) = (self.new_label("c_val"), self.new_label("c_done"));
        self.gen_expr(&acc.base, ctx, out)?;
        out.push_str("    mov rcx, rax\n    call lumen_is_c_memory\n    test eax, eax\n");
        let _ = writeln!(out, "    je {value}");
        c(self, ctx, out)?;
        let _ = writeln!(out, "    jmp {done}\n{value}:");
        let ty = ctx.var_types.remove(root);
        let res = ordinary(self, ctx, out);
        if let Some(ty) = ty {
            ctx.var_types.insert(root.to_string(), ty);
        }
        res?;
        let _ = writeln!(out, "{done}:");
        Ok(())
    }

    /// Read the expression `e`, which resolved to the C access `acc`.
    fn gen_caccess_read(
        &mut self,
        e: &Expr,
        acc: &crate::cabi::ResolvedCAccess,
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let Some(root) = acc.by_value_root() else {
            return self.gen_caccess_load(acc, ctx, out);
        };
        self.gen_by_what_it_holds(
            acc,
            root,
            ctx,
            out,
            |g, ctx, out| g.gen_caccess_load(acc, ctx, out),
            |g, ctx, out| g.gen_expr(e, ctx, out),
        )
    }

    /// `target = value` where `target` resolved to the C access `acc`.
    fn gen_caccess_assign(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        target: &Expr,
        value: &Expr,
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let Some(root) = acc.by_value_root() else {
            return self.gen_caccess_store(acc, value, ctx, out);
        };
        let assign = Stmt::Assign { target: target.clone(), value: value.clone() };
        self.gen_by_what_it_holds(
            acc,
            root,
            ctx,
            out,
            |g, ctx, out| g.gen_caccess_store(acc, value, ctx, out),
            |g, ctx, out| g.gen_stmt(&assign, ctx, out),
        )
    }

    fn gen_caccess_load(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        use crate::cabi::CType;
        if matches!(acc.ty, CType::Struct(_) | CType::Array(_, _)) {
            return Err(self.err("cannot read C aggregate as scalar"));
        }
        if matches!(acc.ty, CType::Slice(_)) {
            return Err(self.err("slices require the LLVM backend (`--backend llvm`)"));
        }
        let addr_slot = self.gen_caccess_addr(acc, ctx, out)?;
        let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
        if acc.is_volatile {
            out.push_str("    # volatile MMIO load (this backend emits no reordering passes)\n");
        }
        if let Some((bit_pos, width)) = acc.bit_offset {
            let ubytes = if matches!(acc.ty, CType::Bool) {
                1
            } else {
                acc.ty.int_bytes().max(1)
            };
            match ubytes {
                1 => out.push_str("    movzx eax, byte ptr [rdx]\n"),
                2 => out.push_str("    movzx eax, word ptr [rdx]\n"),
                4 => out.push_str("    mov eax, dword ptr [rdx]\n"),
                _ => out.push_str("    mov rax, qword ptr [rdx]\n"),
            }
            if bit_pos != 0 {
                let _ = writeln!(out, "    shr rax, {bit_pos}");
            }
            let mask: u64 = if width >= 64 {
                u64::MAX
            } else {
                (1u64 << width) - 1
            };
            if width < 64 {
                let _ = writeln!(out, "    mov rcx, {mask}");
                out.push_str("    and rax, rcx\n");
            }
            if matches!(acc.ty, CType::Bool) {
                out.push_str("    test rax, rax\n    setne cl\n    movzx rcx, cl\n    call lumen_bool\n");
                return Ok(());
            }
            if acc.ty.is_signed() && width > 0 && width < 64 {
                let shift = 64 - width;
                let _ = writeln!(out, "    shl rax, {shift}\n    sar rax, {shift}");
            }
            out.push_str("    mov rcx, rax\n    call lumen_from_int\n");
            return Ok(());
        }
        match &acc.ty {
            CType::I8 => {
                out.push_str(
                    "    movsx rax, byte ptr [rdx]\n    mov rcx, rax\n    call lumen_from_int\n",
                );
            }
            CType::I16 => {
                out.push_str(
                    "    movsx rax, word ptr [rdx]\n    mov rcx, rax\n    call lumen_from_int\n",
                );
            }
            CType::I32 => {
                out.push_str(
                    "    movsxd rax, dword ptr [rdx]\n    mov rcx, rax\n    call lumen_from_int\n",
                );
            }
            CType::U8 => {
                out.push_str(
                    "    movzx eax, byte ptr [rdx]\n    mov rcx, rax\n    call lumen_from_int\n",
                );
            }
            CType::U16 => {
                out.push_str(
                    "    movzx eax, word ptr [rdx]\n    mov rcx, rax\n    call lumen_from_int\n",
                );
            }
            CType::U32 => {
                out.push_str(
                    "    mov eax, dword ptr [rdx]\n    mov rcx, rax\n    call lumen_from_int\n",
                );
            }
            CType::I64 | CType::U64 => {
                out.push_str("    mov rax, [rdx]\n    mov rcx, rax\n    call lumen_from_int\n");
            }
            CType::Ptr(_) => {
                out.push_str("    mov rax, [rdx]\n    mov rcx, rax\n    call lumen_from_int\n");
            }
            CType::F16 => {
                out.push_str(
                    "    movzx ecx, word ptr [rdx]\n    call lumen_raw_f16_to_f32\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                );
            }
            CType::Bf16 => {
                out.push_str(
                    "    movzx ecx, word ptr [rdx]\n    call lumen_raw_bf16_to_f32\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                );
            }
            CType::F32 => {
                out.push_str(
                    "    movss xmm0, dword ptr [rdx]\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                );
            }
            CType::F64 => {
                out.push_str("    movsd xmm0, qword ptr [rdx]\n    call lumen_from_double\n");
            }
            CType::Bool => {
                out.push_str(
                    "    movzx eax, byte ptr [rdx]\n    test eax, eax\n    setne cl\n    movzx rcx, cl\n    call lumen_bool\n",
                );
            }
            CType::FnPtr => {
                out.push_str("    mov rax, [rdx]\n    mov rcx, rax\n    call lumen_from_int\n");
            }
            CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => unreachable!(),
        }
        Ok(())
    }

    fn gen_caccess_store(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        value: &Expr,
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        use crate::cabi::CType;
        if matches!(acc.ty, CType::Struct(_) | CType::Array(_, _)) {
            return Err(self.err("cannot write C aggregate as scalar"));
        }
        if matches!(acc.ty, CType::Slice(_)) {
            return Err(self.err("slices require the LLVM backend (`--backend llvm`)"));
        }
        self.gen_expr(value, ctx, out)?;
        let v_slot = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{v_slot}], rax");
        let addr_slot = self.gen_caccess_addr(acc, ctx, out)?;
        if acc.is_volatile {
            out.push_str("    # volatile MMIO store (this backend emits no reordering passes)\n");
        }
        if let Some((bit_pos, width)) = acc.bit_offset {
            let ubytes = if matches!(acc.ty, CType::Bool) {
                1
            } else {
                acc.ty.int_bytes().max(1)
            };
            let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
            if matches!(acc.ty, CType::Bool) {
                out.push_str("    call lumen_truthy\n    test eax, eax\n    setne cl\n    movzx rax, cl\n");
            } else {
                out.push_str("    call lumen_to_int\n");
            }
            let mask: u64 = if width >= 64 {
                u64::MAX
            } else {
                (1u64 << width) - 1
            };
            let clear_mask = !(mask.wrapping_shl(bit_pos as u32));
            if width < 64 {
                let _ = writeln!(out, "    mov rcx, {mask}");
                out.push_str("    and rax, rcx\n");
            }
            if bit_pos != 0 {
                let _ = writeln!(out, "    shl rax, {bit_pos}");
            }
            let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
            let _ = writeln!(out, "    mov rcx, rax");
            match ubytes {
                1 => out.push_str("    movzx eax, byte ptr [rdx]\n"),
                2 => out.push_str("    movzx eax, word ptr [rdx]\n"),
                4 => out.push_str("    mov eax, dword ptr [rdx]\n"),
                _ => out.push_str("    mov rax, qword ptr [rdx]\n"),
            }
            let _ = writeln!(out, "    mov r8, {}", clear_mask as i64);
            out.push_str("    and rax, r8\n    or rax, rcx\n");
            match ubytes {
                1 => out.push_str("    mov [rdx], al\n"),
                2 => out.push_str("    mov [rdx], ax\n"),
                4 => out.push_str("    mov [rdx], eax\n"),
                _ => out.push_str("    mov [rdx], rax\n"),
            }
            return Ok(());
        }
        // Reload rdx after every conversion helper call (rdx is caller-saved).
        match &acc.ty {
            CType::F16 => {
                let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
                out.push_str("    call lumen_export_f64\n");
                out.push_str("    cvtsd2ss xmm0, xmm0\n");
                out.push_str("    call lumen_raw_f32_to_f16\n");
                let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
                out.push_str("    mov word ptr [rdx], ax\n");
            }
            CType::Bf16 => {
                let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
                out.push_str("    call lumen_export_f64\n");
                out.push_str("    cvtsd2ss xmm0, xmm0\n");
                out.push_str("    call lumen_raw_f32_to_bf16\n");
                let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
                out.push_str("    mov word ptr [rdx], ax\n");
            }
            CType::F32 => {
                let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
                out.push_str("    call lumen_export_f64\n");
                out.push_str("    cvtsd2ss xmm0, xmm0\n");
                let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
                out.push_str("    movss dword ptr [rdx], xmm0\n");
            }
            CType::F64 => {
                let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
                out.push_str("    call lumen_export_f64\n");
                let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
                out.push_str("    movsd qword ptr [rdx], xmm0\n");
            }
            CType::Bool => {
                let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
                out.push_str("    call lumen_truthy\n");
                out.push_str("    test eax, eax\n    setne al\n");
                let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
                out.push_str("    mov byte ptr [rdx], al\n");
            }
            CType::I8 | CType::I16 | CType::I32 | CType::I64 | CType::U8 | CType::U16 | CType::U32
            | CType::U64 => {
                let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
                out.push_str("    call lumen_to_int\n");
                let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
                match acc.ty.int_bytes() {
                    1 => out.push_str("    mov [rdx], al\n"),
                    2 => out.push_str("    mov [rdx], ax\n"),
                    4 => out.push_str("    mov [rdx], eax\n"),
                    _ => out.push_str("    mov [rdx], rax\n"),
                }
            }
            CType::Ptr(_) | CType::FnPtr => {
                let _ = writeln!(out, "    mov rcx, [rbp{v_slot}]");
                out.push_str("    call lumen_to_int\n");
                let _ = writeln!(out, "    mov rdx, [rbp{addr_slot}]");
                out.push_str("    mov [rdx], rax\n");
            }
            CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => unreachable!(),
        }
        Ok(())
    }

    /// Emit a C-ABI wrapper over the boxed internal function. The flattened C
    /// signature comes from `ExportPlan` (strings occupy two slots; fallible
    /// exports append an out pointer). Fallible calls install a per-call guard,
    /// so no Lumen error longjmps into C.
    fn gen_export_wrapper(&mut self, f: &ExportFn) -> Result<String, String> {
        const IREGS: [&str; 4] = ["rcx", "rdx", "r8", "r9"];
        const XREGS: [&str; 4] = ["xmm0", "xmm1", "xmm2", "xmm3"];

        let ncomp = f.c_params.len();
        let n = f.params.len();
        let has_sret = f.sret_size.is_some();
        let sret_shift = usize::from(has_sret);
        let sret_slot = -8 * (ncomp as i32 + 1);
        let out_stack = n.saturating_sub(4);
        // Two more slots below the parameters hold the C result (rax, xmm0)
        // across the lumen_export_leave call on the way out.
        let save_rax = -8 * (ncomp as i32 + 2);
        let save_xmm = -8 * (ncomp as i32 + 3);
        let frame = (32 + 8 * (ncomp + 3) + 8 * out_stack).div_ceil(16) * 16;

        let mut out = String::new();
        let _ = writeln!(out, "    .globl {}", f.symbol);
        out.push_str(&seh_prologue(&f.symbol, "", frame as i32, &[], &[]));

        if has_sret {
            let _ = writeln!(out, "    mov [rbp{sret_slot}], rcx");
        }

        // Save every incoming C component before any call clobbers a register.
        // Win64 assigns GP and XMM registers by argument position, so each
        // component's index selects both its register class and its stack slot.
        for (i, p) in f.params.iter().enumerate() {
            let start = f.slots[i].0;
            let is_float = matches!(p.kind, AbiParamKind::Scalar(s) if s.is_float());
            let is_f32 = matches!(p.kind, AbiParamKind::Scalar(AbiScalar::F32));
            for k in 0..f.slots[i].1 {
                let comp = start + k;
                let eff_comp = comp + sret_shift;
                let slot = -8 * (comp as i32 + 1);
                if eff_comp < 4 {
                    if is_float && k == 0 {
                        if is_f32 {
                            let _ = writeln!(out, "    movss [rbp{slot}], {}", XREGS[eff_comp]);
                        } else {
                            let _ = writeln!(out, "    movsd [rbp{slot}], {}", XREGS[eff_comp]);
                        }
                    } else {
                        let _ = writeln!(out, "    mov [rbp{slot}], {}", IREGS[eff_comp]);
                    }
                } else {
                    let off = 48 + (eff_comp as i32 - 4) * 8;
                    let _ = writeln!(out, "    mov rax, [rbp+{off}]");
                    let _ = writeln!(out, "    mov [rbp{slot}], rax");
                }
            }
        }
        // The fallible out-parameter is appended after the logical parameters;
        // save it too, or the success path writes through a stale slot.
        if let Some(oi) = f.out_index {
            let slot = -8 * (oi as i32 + 1);
            let eff_oi = oi + sret_shift;
            if eff_oi < 4 {
                let _ = writeln!(out, "    mov [rbp{slot}], {}", IREGS[eff_oi]);
            } else {
                let off = 48 + (eff_oi as i32 - 4) * 8;
                let _ = writeln!(out, "    mov rax, [rbp+{off}]");
                let _ = writeln!(out, "    mov [rbp{slot}], rax");
            }
        }

        // Fallible: install the guard before initialization so a top-level
        // initializer error is also reported as a status.
        if f.fallible {
            out.push_str("    call lumen_try_push\n    mov rcx, rax\n    call lumen_setjmp\n");
            out.push_str("    test eax, eax\n");
            let _ = writeln!(out, "    jne {}", Self::exp_err(f));
        }

        // Lazy initialization: first call initializes the collector and runs
        // top-level library statements exactly once. Never DllMain.
        out.push_str("    mov rcx, rbp\n    call lumen_export_enter\n    test eax, eax\n");
        let ready = format!(".Lexp_{}_ready", f.name);
        let _ = writeln!(out, "    je {ready}");
        if self
            .methods
            .keys()
            .any(|(_, mname)| crate::ast::dunder_op_id(mname).is_some())
        {
            out.push_str("    call lumen_register_all_ops\n");
        }
        out.push_str("    call lumen_library_init\n");
        let _ = writeln!(out, "{ready}:");

        // Box each logical parameter for the internal ABI.
        for (i, p) in f.params.iter().enumerate() {
            let start = f.slots[i].0;
            let slot = -8 * (start as i32 + 1);
            match &p.kind {
                AbiParamKind::Scalar(s) => match s {
                    AbiScalar::F16 => {
                        let _ = writeln!(out, "    movzx ecx, word ptr [rbp{slot}]");
                        out.push_str(
                            "    call lumen_raw_f16_to_f32\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                        );
                    }
                    AbiScalar::Bf16 => {
                        let _ = writeln!(out, "    movzx ecx, word ptr [rbp{slot}]");
                        out.push_str(
                            "    call lumen_raw_bf16_to_f32\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                        );
                    }
                    AbiScalar::F32 => {
                        let _ = writeln!(out, "    movss xmm0, dword ptr [rbp{slot}]");
                        out.push_str("    cvtss2sd xmm0, xmm0\n");
                        out.push_str("    call lumen_from_double\n");
                    }
                    AbiScalar::F64 => {
                        let _ = writeln!(out, "    movsd xmm0, [rbp{slot}]");
                        out.push_str("    call lumen_from_double\n");
                    }
                    AbiScalar::Bool => {
                        let _ = writeln!(out, "    movzx ecx, byte ptr [rbp{slot}]");
                        out.push_str("    call lumen_bool\n");
                    }
                    AbiScalar::I8 => {
                        let _ = writeln!(out, "    movsx rax, byte ptr [rbp{slot}]");
                        out.push_str("    mov rcx, rax\n    call lumen_from_int\n");
                    }
                    AbiScalar::I16 => {
                        let _ = writeln!(out, "    movsx rax, word ptr [rbp{slot}]");
                        out.push_str("    mov rcx, rax\n    call lumen_from_int\n");
                    }
                    AbiScalar::I32 => {
                        let _ = writeln!(out, "    movsxd rax, dword ptr [rbp{slot}]");
                        out.push_str("    mov rcx, rax\n    call lumen_from_int\n");
                    }
                    AbiScalar::I64 | AbiScalar::Isize | AbiScalar::U64 | AbiScalar::Usize => {
                        let _ = writeln!(out, "    mov rcx, [rbp{slot}]");
                        out.push_str("    call lumen_from_int\n");
                    }
                    AbiScalar::U8 => {
                        let _ = writeln!(out, "    movzx eax, byte ptr [rbp{slot}]");
                        out.push_str("    mov rcx, rax\n    call lumen_from_int\n");
                    }
                    AbiScalar::U16 => {
                        let _ = writeln!(out, "    movzx eax, word ptr [rbp{slot}]");
                        out.push_str("    mov rcx, rax\n    call lumen_from_int\n");
                    }
                    AbiScalar::U32 => {
                        let _ = writeln!(out, "    mov eax, dword ptr [rbp{slot}]");
                        out.push_str("    mov rcx, rax\n    call lumen_from_int\n");
                    }
                },
                AbiParamKind::Str => {
                    let len_slot = -8 * (start as i32 + 2);
                    let _ = writeln!(out, "    mov rcx, [rbp{slot}]");
                    let _ = writeln!(out, "    mov rdx, [rbp{len_slot}]");
                    out.push_str("    call lumen_str_new_len\n");
                }
                AbiParamKind::Ptr(_) | AbiParamKind::Handle => {
                    let _ = writeln!(out, "    mov rcx, [rbp{slot}]");
                    out.push_str("    call lumen_from_int\n");
                }
                AbiParamKind::Struct(_, sz) => {
                    if struct_uses_sret(*sz) {
                        let _ = writeln!(out, "    mov rcx, [rbp{slot}]");
                    } else {
                        let _ = writeln!(out, "    lea rcx, [rbp{slot}]");
                    }
                    let _ = writeln!(out, "    mov rdx, {sz}");
                    out.push_str("    call lumen_cbuf_new_copy\n");
                }
                AbiParamKind::Slice { elem_size, elem_kind, .. } => {
                    let len_slot = -8 * (start as i32 + 2);
                    let _ = writeln!(out, "    mov rcx, [rbp{slot}]");
                    let _ = writeln!(out, "    mov rdx, [rbp{len_slot}]");
                    let _ = writeln!(out, "    mov r8, {elem_size}");
                    let _ = writeln!(out, "    mov r9, {elem_kind}");
                    out.push_str("    call lumen_list_from_cbytes\n");
                }
                AbiParamKind::Callback { arity, float_mask, ret_kind, .. } => {
                    let _ = writeln!(out, "    mov rcx, [rbp{slot}]");
                    let _ = writeln!(out, "    mov rdx, {arity}");
                    let _ = writeln!(out, "    mov r8, {}", *float_mask as i64);
                    let _ = writeln!(out, "    mov r9, {ret_kind}");
                    out.push_str("    call lumen_export_cb_wrap\n");
                }
            }
            let _ = writeln!(out, "    mov [rbp{slot}], rax");
        }

        // Internal call: boxed values in normal Win64 argument positions.
        for (i, slot_info) in f.slots.iter().enumerate().take(n) {
            let start = slot_info.0;
            let slot = -8 * (start as i32 + 1);
            if let Some(reg) = IREGS.get(i) {
                let _ = writeln!(out, "    mov {reg}, [rbp{slot}]");
            } else {
                let off = 32 + (i - 4) * 8;
                let _ = writeln!(out, "    mov rax, [rbp{slot}]");
                let _ = writeln!(out, "    mov [rsp+{off}], rax");
            }
        }
        let _ = writeln!(out, "    call {}", Self::fnsym(&f.name));

        if f.fallible {
            // Validate/convert while the guard is still active: a dynamic
            // return mismatch is an error status, not a host crash.
            self.emit_export_convert(&mut out, &f.ret);
            if let Some(oi) = f.out_index {
                let oslot = -8 * (oi as i32 + 1);
                match &f.ret {
                    AbiRet::Scalar(AbiScalar::F32) => {
                        let _ = writeln!(out, "    mov rdx, [rbp{oslot}]");
                        out.push_str("    movss [rdx], xmm0\n");
                    }
                    AbiRet::Scalar(AbiScalar::F64) => {
                        let _ = writeln!(out, "    mov rdx, [rbp{oslot}]");
                        out.push_str("    movsd [rdx], xmm0\n");
                    }
                    AbiRet::Scalar(s) => {
                        let _ = writeln!(out, "    mov rdx, [rbp{oslot}]");
                        match s.int_bytes() {
                            1 => out.push_str("    mov [rdx], al\n"),
                            2 => out.push_str("    mov [rdx], ax\n"),
                            4 => out.push_str("    mov [rdx], eax\n"),
                            _ => out.push_str("    mov [rdx], rax\n"),
                        }
                    }
                    AbiRet::Str | AbiRet::Ptr(_) | AbiRet::Handle => {
                        let _ = writeln!(out, "    mov rdx, [rbp{oslot}]");
                        out.push_str("    mov [rdx], rax\n");
                    }
                    AbiRet::Struct(_, sz) => {
                        let _ = writeln!(out, "    mov rcx, rax");
                        let _ = writeln!(out, "    mov rdx, [rbp{oslot}]");
                        let _ = writeln!(out, "    mov r8, {sz}");
                        out.push_str("    call lumen_export_struct_copy\n");
                    }
                    AbiRet::Void => {}
                }
            }
            out.push_str("    call lumen_try_pop\n    call lumen_clear_last_error\n    xor eax, eax\n");
            let _ = writeln!(out, "    jmp {}", Self::exp_done(f));
            let _ = writeln!(out, "{}:", Self::exp_err(f));
            out.push_str("    call lumen_caught_msg\n    mov rcx, rax\n    call lumen_store_last_error\n");
            out.push_str("    mov eax, 1\n");
            let _ = writeln!(out, "    jmp {}", Self::exp_done(f));
        } else if let Some(sz) = f.sret_size {
            let _ = writeln!(out, "    mov rcx, rax");
            let _ = writeln!(out, "    mov rdx, [rbp{sret_slot}]");
            let _ = writeln!(out, "    mov r8, {sz}");
            out.push_str("    call lumen_export_struct_copy\n");
            let _ = writeln!(out, "    mov rax, [rbp{sret_slot}]");
        } else {
            self.emit_export_convert(&mut out, &f.ret);
        }

        let _ = writeln!(out, "{}:", Self::exp_done(f));
        let _ = writeln!(out, "    mov [rbp{save_rax}], rax");
        let _ = writeln!(out, "    movsd [rbp{save_xmm}], xmm0");
        out.push_str("    mov rcx, rbp\n    call lumen_export_leave\n");
        let _ = writeln!(out, "    mov rax, [rbp{save_rax}]");
        let _ = writeln!(out, "    movsd xmm0, [rbp{save_xmm}]");
        out.push_str("    mov rsp, rbp\n    pop rbp\n    ret\n    .seh_endproc\n");
        // Static-library consumers link the public name directly; a DLL uses
        // the .def mapping instead, so this alias is inert there.
        let _ = writeln!(out, "    .globl {}", f.name);
        let _ = writeln!(out, "    .set {}, {}", f.name, f.symbol);
        Ok(out)
    }

    fn exp_done(f: &ExportFn) -> String {
        format!(".Lexp_{}_done", f.name)
    }

    fn exp_err(f: &ExportFn) -> String {
        format!(".Lexp_{}_err", f.name)
    }

    /// Convert the boxed result in rax/xmm0 to the declared C return value.
    fn emit_export_convert(&self, out: &mut String, ret: &AbiRet) {
        match ret {
            AbiRet::Void => {}
            AbiRet::Scalar(AbiScalar::F16) => {
                out.push_str(
                    "    mov rcx, rax\n    call lumen_export_f64\n    cvtsd2ss xmm0, xmm0\n    call lumen_raw_f32_to_f16\n    movzx eax, ax\n",
                );
            }
            AbiRet::Scalar(AbiScalar::Bf16) => {
                out.push_str(
                    "    mov rcx, rax\n    call lumen_export_f64\n    cvtsd2ss xmm0, xmm0\n    call lumen_raw_f32_to_bf16\n    movzx eax, ax\n",
                );
            }
            AbiRet::Scalar(AbiScalar::F32) => {
                out.push_str("    mov rcx, rax\n    call lumen_export_f64\n    cvtsd2ss xmm0, xmm0\n");
            }
            AbiRet::Scalar(AbiScalar::F64) => {
                out.push_str("    mov rcx, rax\n    call lumen_export_f64\n");
            }
            AbiRet::Scalar(AbiScalar::Bool) => {
                out.push_str("    mov rcx, rax\n    call lumen_export_bool\n    movzx eax, al\n");
            }
            AbiRet::Scalar(start) => {
                out.push_str("    mov rcx, rax\n    call lumen_export_i64\n");
                match start.int_bytes() {
                    1 => {
                        if start.is_signed() {
                            out.push_str("    movsx rax, al\n");
                        } else {
                            out.push_str("    movzx eax, al\n");
                        }
                    }
                    2 => {
                        if start.is_signed() {
                            out.push_str("    movsx rax, ax\n");
                        } else {
                            out.push_str("    movzx eax, ax\n");
                        }
                    }
                    4 => {
                        if start.is_signed() {
                            out.push_str("    movsxd rax, eax\n");
                        } else {
                            out.push_str("    mov eax, eax\n");
                        }
                    }
                    _ => {}
                }
            }
            AbiRet::Str => {
                out.push_str("    mov rcx, rax\n    call lumen_export_str\n");
            }
            AbiRet::Ptr(_) => {
                out.push_str("    mov rcx, rax\n    call lumen_export_ptr\n");
            }
            AbiRet::Handle => {
                out.push_str("    mov rcx, rax\n    call lumen_export_handle\n");
            }
            AbiRet::Struct(_, sz) => {
                out.push_str("    sub rsp, 32\n    mov qword ptr [rsp], 0\n    mov rcx, rax\n    mov rdx, rsp\n");
                let _ = writeln!(out, "    mov r8, {sz}");
                out.push_str("    call lumen_export_struct_copy\n    mov rax, [rsp]\n    add rsp, 32\n");
            }
        }
    }

    fn gen_impl(
        &mut self,
        sym: &str,
        f: &FnDef,
        struct_hint: Option<String>,
        raw_abi: bool,
    ) -> Result<String, String> {
        // MIR numeric tier (SSA + linear-scan regalloc), opt-in via LUMEN_MIR=1
        // while proven byte-identical against the AST path.
        let mir_on = std::env::var("LUMEN_MIR").as_deref() == Ok("1");
        let mut mir_body: Option<String> = None;
        if mir_on
            && raw_abi
            && crate::mir::mir_eligible_with_sigs(f, &self.int_info, &self.mir_sigs)
        {
            if let Ok(mir) = crate::mir::lower_fn(f, &self.mir_sigs) {
                if Self::mir_allint(&mir) {
                    let ra = crate::mir::regalloc(&mir);

                    let mut mctx = FnCtx {
                        locals: HashMap::new(),
                        local_kinds: HashMap::new(),
                        var_types: HashMap::new(),
                        stack_size: 0,
                        loop_stack: Vec::new(),
                        try_depth: 0,
                        struct_hint: None,
                        func_name: f.name.clone(),
                        raw_int: self
                            .int_info
                            .int_vars
                            .get(&f.name)
                            .cloned()
                            .unwrap_or_default(),
                        raw_float: Default::default(),
                        raw_return: true,
                        tail_label: None,
                        tail_params: Vec::new(),
                        callee_saves: Vec::new(),
                        next_callee: 0,
                        float_loc: std::collections::HashMap::new(),
                        xmm_saves: Vec::new(),
                        next_xmm: 0,
                        xmm_region: false,
                        int_loc: std::collections::HashMap::new(),
                        escaping_loop_vars: std::collections::HashSet::new(),
                    };

                    // Save slots first, at the top of the frame, where Win64
                    // unwind data can describe them (see seh_prologue).
                    let mut saves: Vec<(&'static str, i32)> = Vec::new();
                    for reg in &ra.saved_regs {
                        mctx.stack_size += 8;
                        saves.push((reg, -mctx.stack_size));
                    }
                    let arg_regs = ["rcx", "rdx", "r8", "r9"];
                    let mut mprologue = String::new();
                    for (i, p) in f.params.iter().enumerate() {
                        mctx.stack_size += 8;
                        let off = -mctx.stack_size;
                        mctx.locals.insert(p.name.clone(), off);
                        if i < 4 {
                            let _ = writeln!(mprologue, "    mov [rbp{}], {}", off, arg_regs[i]);
                        } else {
                            let caller_off = 48 + (i as i32 - 4) * 8;
                            let _ = writeln!(mprologue, "    mov rax, [rbp+{caller_off}]");
                            let _ = writeln!(mprologue, "    mov [rbp{off}], rax");
                        }
                    }
                    if let Ok(body) = self.gen_mirbody(&mir, &ra, f, &mut mctx) {
                        let mut restore = String::new();
                        for (reg, slot) in &saves {
                            let _ = writeln!(restore, "    mov {reg}, {}", rbp_mem(*slot));
                        }
                        let frame = ((mctx.stack_size + 32 + 15) / 16) * 16;
                        let mut out = String::new();
                        fn_name_record(&mut out, &f.name);
                        out.push_str(&seh_prologue(sym, "", frame, &saves, &[]));
                        out.push_str(&mprologue);
                        out.push_str(&body);

                        out.push_str("    xor eax, eax\n    mov rsp, rbp\n    pop rbp\n    ret\n");

                        if !restore.is_empty() {
                            let ret_seq = "    mov rsp, rbp\n    pop rbp\n    ret\n";
                            let replacement = format!("{restore}{ret_seq}");
                            out = out.replace(ret_seq, &replacement);
                        }
                        out.push_str("    .seh_endproc\n");
                        mir_body = Some(out);
                    }
                }
            }
        }
        if let Some(asm) = mir_body {
            return Ok(asm);
        }
        let mut ctx = FnCtx {
            locals: HashMap::new(),
            local_kinds: HashMap::new(),
            var_types: HashMap::new(),
            stack_size: 0,
            loop_stack: Vec::new(),
            try_depth: 0,
            struct_hint,
            func_name: f.name.clone(),

            raw_int: self
                .int_info
                .int_vars
                .get(&f.name)
                .cloned()
                .unwrap_or_default(),

            raw_float: self
                .int_info
                .float_vars
                .get(&f.name)
                .cloned()
                .unwrap_or_default(),

            raw_return: raw_abi,

            tail_label: None,
            tail_params: Vec::new(),
            callee_saves: Vec::new(),
            next_callee: 0,
            float_loc: std::collections::HashMap::new(),
            xmm_saves: Vec::new(),
            next_xmm: 0,
            xmm_region: false,
            int_loc: std::collections::HashMap::new(),
            escaping_loop_vars: {
                let mut vars = std::collections::BTreeSet::new();
                Self::loop_vars(&f.body, &mut vars);
                vars.into_iter()
                    .filter(|v| Self::reads_here(v, &f.body))
                    .map(str::to_string)
                    .collect()
            },
        };
        // Callee-saved registers are saved where Win64 unwind data can
        // describe them (see seh_prologue): r12-r15 in the home space, xmm6-9
        // in 16-byte slots at the top of the frame, reserved here before any
        // local gets a slot. The XMM pool only holds raw-float loop
        // accumulators, so other functions do not pay for the slots.
        if !ctx.raw_float.is_empty() && Self::stmts_have_loop(&f.body) {
            ctx.xmm_region = true;
            ctx.stack_size = 16 * XMM_POOL.len() as i32;
        }
        let arg_regs = ["rcx", "rdx", "r8", "r9"];
        let mut prologue = String::new();
        for (i, p) in f.params.iter().enumerate() {
            ctx.stack_size += 8;
            let off = -ctx.stack_size;
            ctx.locals.insert(p.name.clone(), off);
            let kind = if p.name == "self" {
                ctx.struct_hint.clone().map(RecvKind::Struct)
            } else {
                crate::dispatch::Resolver::new(&self.methods, &self.structs, &self.fns)
                    .type_kind(&p.ty)
            };
            if let Some(kind) = kind {
                ctx.local_kinds.insert(p.name.clone(), kind);
            }
            if !matches!(p.ty, Type::Unknown) {
                ctx.var_types.insert(p.name.clone(), p.ty.clone());
            }

            if i < 4 {
                let _ = writeln!(prologue, "    mov [rbp{}], {}", off, arg_regs[i]);
            } else {
                // Args 5+ are passed on the caller's stack. After our push rbp
                // (8) + return addr (8) + the 32-byte Win64 shadow space, the
                // first stack arg sits at rbp+48.
                let caller_off = 48 + (i as i32 - 4) * 8;
                let _ = writeln!(prologue, "    mov rax, [rbp+{caller_off}]");
                let _ = writeln!(prologue, "    mov [rbp{off}], rax");
            }
        }
        if !raw_abi {
            for p in &f.params {
                if ctx.raw_int.contains(&p.name) {
                    let off = *ctx.locals.get(&p.name).unwrap();
                    let _ = writeln!(prologue, "    mov rax, [rbp{off}]");
                    self.emit_unbox_val(&mut prologue);
                    let _ = writeln!(prologue, "    mov [rbp{off}], rax");
                }
            }
        }

        // Self-recursive tail call: overwrite the param slots and jump back to a
        // label after the prologue instead of recursing. Plain functions only (no
        // struct_hint/method) for stable frame layout. Records each slot and rawness.
        if ctx.struct_hint.is_none() && !f.is_method && Self::has_tailcall(&f.body, &f.name) {
            let label = self.new_label("tailtop");
            let tparams: Vec<(i32, bool)> = f
                .params
                .iter()
                .map(|p| (*ctx.locals.get(&p.name).unwrap(), ctx.is_raw(&p.name)))
                .collect();
            ctx.tail_label = Some(label);
            ctx.tail_params = tparams;
        }

        let mut body = String::new();

        if let Some(lbl) = &ctx.tail_label {
            let _ = writeln!(body, "{lbl}:");
        }

        let mut fastpath = String::new();
        let body_start = if ctx.tail_label.is_none() {
            match self.raw_base(f, raw_abi) {
                Some((fast, start)) => {
                    fastpath = fast;
                    start
                }
                None => 0,
            }
        } else {
            0
        };
        for s in &f.body[body_start..] {
            self.gen_stmt(s, &mut ctx, &mut body)?;
        }

        // Round the frame up to a 16-byte multiple. The +32 reserves Win64
        // shadow space for any callee; keeping rsp 16-aligned at call sites is
        // an ABI requirement (movaps and friends fault otherwise).
        let frame = ((ctx.stack_size + 32 + 15) / 16) * 16;
        let mut out = String::new();
        fn_name_record(&mut out, &f.name);
        out.push_str(&seh_prologue(sym, &fastpath, frame, &ctx.callee_saves, &ctx.xmm_saves));
        out.push_str(&prologue);
        out.push_str(&body);

        if raw_abi {
            out.push_str("    xor eax, eax\n    mov rsp, rbp\n    pop rbp\n    ret\n");
        } else {
            out.push_str("    call lumen_nil\n    mov rsp, rbp\n    pop rbp\n    ret\n");
        }

        if !ctx.callee_saves.is_empty() || !ctx.xmm_saves.is_empty() {
            let mut restore = String::new();
            for (reg, slot) in ctx.callee_saves.iter().rev() {
                let _ = writeln!(restore, "    mov {reg}, {}", rbp_mem(*slot));
            }

            for (reg, slot) in ctx.xmm_saves.iter().rev() {
                let _ = writeln!(restore, "    movdqu {reg}, {}", rbp_mem(*slot));
            }
            let ret_seq = "    mov rsp, rbp\n    pop rbp\n    ret\n";
            let replacement = format!("{restore}{ret_seq}");
            out = out.replace(ret_seq, &replacement);
        }
        out.push_str("    .seh_endproc\n");
        Ok(out)
    }

    fn slot(&self, ctx: &mut FnCtx, name: &str) -> i32 {
        if let Some(&o) = ctx.locals.get(name) {
            return o;
        }
        ctx.stack_size += 8;
        let off = -ctx.stack_size;
        ctx.locals.insert(name.to_string(), off);
        off
    }
    fn temp(&self, ctx: &mut FnCtx) -> i32 {
        ctx.stack_size += 8;
        -ctx.stack_size
    }

    /// Reserve `n` contiguous 8-byte slots and return the lowest address. Used
    /// for argument vectors passed to runtime dispatch.
    fn temp_array(&self, ctx: &mut FnCtx, n: usize) -> i32 {
        ctx.stack_size += 8 * n as i32;
        -ctx.stack_size
    }

    fn take_callee(&self, ctx: &mut FnCtx) -> Option<&'static str> {
        if ctx.next_callee >= CALLEE_POOL.len() {
            return None;
        }
        let reg = CALLEE_POOL[ctx.next_callee];
        // The caller-allocated home space above the return address
        // (rbp+16..rbp+48); this backend keeps nothing else there.
        let slot = 16 + 8 * ctx.next_callee as i32;
        ctx.next_callee += 1;
        ctx.callee_saves.push((reg, slot));
        Some(reg)
    }

    fn gen_stmt(&mut self, s: &Stmt, ctx: &mut FnCtx, out: &mut String) -> Result<(), String> {
        match s {
            Stmt::Let { name, ty, value, .. } => {
                let kind = crate::dispatch::Resolver::new(&self.methods, &self.structs, &self.fns)
                    .infer(value, &ctx.local_kinds);
                let off = self.slot(ctx, name);
                if ctx.is_raw(name) {
                    self.eval_raw(value, ctx, out)?;
                    let _ = writeln!(out, "    mov [rbp{off}], rax");
                } else if ctx.raw_fval(name) {
                    self.eval_rfloat(value, ctx, out)?;

                    if let Some(reg) = ctx.float_loc.get(name) {
                        let _ = writeln!(out, "    movapd {reg}, xmm0");
                    } else {
                        let _ = writeln!(out, "    movsd [rbp{off}], xmm0");
                    }
                } else {
                    self.gen_expr(value, ctx, out)?;
                    let _ = writeln!(out, "    mov [rbp{off}], rax");
                }
                match kind {
                    Some(kind) => {
                        ctx.local_kinds.insert(name.clone(), kind);
                    }
                    None => {
                        ctx.local_kinds.remove(name);
                    }
                }
                if !matches!(ty, Type::Unknown) {
                    ctx.var_types.insert(name.clone(), ty.clone());
                } else if let Expr::Cast { ty: cast_ty, .. } = value {
                    ctx.var_types.insert(name.clone(), cast_ty.clone());
                } else if let Some(st) =
                    crate::cabi::extern_struct_return(value, &self.externs, &self.cabi)
                {
                    ctx.var_types.insert(name.clone(), st);
                } else {
                    ctx.var_types.remove(name);
                }
            }
            Stmt::DerefAssign { ptr, value } => {
                let deref = Expr::Deref(Box::new(ptr.clone()));
                match crate::cabi::resolve_access(&deref, &self.cabi, &ctx.var_types)
                    .map_err(|e| self.err(e))?
                {
                    Some(acc) => self.gen_caccess_store(&acc, value, ctx, out)?,
                    None => {
                        return Err(
                            self.err("dereference assignment requires a typed pointer (*T)")
                        );
                    }
                }
            }
            Stmt::Assign { target, value } => match target {
                Expr::Ident(n) => {
                    let kind = crate::dispatch::Resolver::new(&self.methods, &self.structs, &self.fns)
                        .infer(value, &ctx.local_kinds);
                    match kind {
                        Some(kind) => {
                            ctx.local_kinds.insert(n.clone(), kind);
                        }
                        None => {
                            ctx.local_kinds.remove(n);
                        }
                    }
                    let off = self.slot(ctx, n);
                    if ctx.is_raw(n) {
                        self.eval_raw(value, ctx, out)?;
                        if let Some(reg) = ctx.int_loc.get(n) {
                            let _ = writeln!(out, "    mov {reg}, rax");
                        } else {
                            let _ = writeln!(out, "    mov [rbp{off}], rax");
                        }
                    } else if ctx.raw_fval(n) {
                        self.eval_rfloat(value, ctx, out)?;

                        if let Some(reg) = ctx.float_loc.get(n) {
                            let _ = writeln!(out, "    movapd {reg}, xmm0");
                        } else {
                            let _ = writeln!(out, "    movsd [rbp{off}], xmm0");
                        }
                    } else {
                        self.gen_expr(value, ctx, out)?;
                        let _ = writeln!(out, "    mov [rbp{off}], rax");
                    }
                }
                Expr::Field { obj, name } => {
                    if let Some(acc) =
                        crate::cabi::resolve_access(target, &self.cabi, &ctx.var_types)
                            .map_err(|e| self.err(e))?
                    {
                        return self.gen_caccess_assign(&acc, target, value, ctx, out);
                    }
                    self.gen_expr(value, ctx, out)?;
                    let v = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{v}], rax");
                    self.gen_expr(obj, ctx, out)?;
                    let o = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{o}], rax");
                    let lbl = self.add_string(name);
                    let _ = writeln!(out, "    mov rcx, [rbp{o}]");
                    let _ = writeln!(out, "    lea rdx, [rip + {lbl}]");
                    let hint = self.field_hint(name);
                    if hint >= 0 {
                        let _ = writeln!(out, "    mov r8, {hint}");
                        let _ = writeln!(out, "    mov r9, [rbp{v}]");
                        out.push_str("    call lumen_struct_set_at\n");
                    } else {
                        let _ = writeln!(out, "    mov r8, [rbp{v}]");
                        out.push_str("    call lumen_struct_set\n");
                    }
                }
                Expr::Index { obj, index } => {
                    if let Some(acc) =
                        crate::cabi::resolve_access(target, &self.cabi, &ctx.var_types)
                            .map_err(|e| self.err(e))?
                    {
                        return self.gen_caccess_assign(&acc, target, value, ctx, out);
                    }
                    // The right side runs first, then the object, then the index.
                    self.gen_expr(value, ctx, out)?;
                    let v = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{v}], rax");
                    self.gen_expr(obj, ctx, out)?;
                    let o = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{o}], rax");
                    self.gen_expr(index, ctx, out)?;
                    let i = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{i}], rax");

                    let _ = writeln!(out, "    mov rcx, [rbp{o}]");
                    let _ = writeln!(out, "    mov rdx, [rbp{i}]");
                    let _ = writeln!(out, "    mov r8, [rbp{v}]");
                    out.push_str("    call lumen_index_set\n");
                }
                _ => return Err("native: invalid assignment target".into()),
            },
            Stmt::ExprStmt(e) => {
                self.gen_expr(e, ctx, out)?;
            }
            Stmt::Return(opt) => {
                if let Some(lbl) = ctx.tail_label.clone() {
                    if let Some(Expr::Call { callee, args }) = opt {
                        if matches!(&**callee, Expr::Ident(n) if *n == ctx.func_name)
                            && args.len() == ctx.tail_params.len()
                        {
                            let tparams = ctx.tail_params.clone();
                            let mut tmps = Vec::with_capacity(args.len());
                            // Evaluate all args into temps first, then write them
                            // back into param slots: two passes avoid clobbering a
                            // param we still need to read (e.g. f(b, a) swap).
                            for (a, (_slot, is_raw)) in args.iter().zip(tparams.iter()) {
                                if *is_raw {
                                    self.eval_raw(a, ctx, out)?;
                                } else {
                                    self.gen_expr(a, ctx, out)?;
                                }
                                let t = self.temp(ctx);
                                let _ = writeln!(out, "    mov [rbp{t}], rax");
                                tmps.push(t);
                            }
                            for (t, (slot, _)) in tmps.iter().zip(tparams.iter()) {
                                let _ = writeln!(out, "    mov rax, [rbp{t}]");
                                let _ = writeln!(out, "    mov [rbp{slot}], rax");
                            }

                            self.emit_poll(out);
                            for _ in 0..ctx.try_depth {
                                out.push_str("    call lumen_try_pop\n");
                            }
                            let _ = writeln!(out, "    jmp {lbl}");
                            return Ok(());
                        }
                    }
                }
                if let Some(e) = opt {
                    if ctx.raw_return {
                        self.eval_raw(e, ctx, out)?;
                    } else {
                        self.gen_expr(e, ctx, out)?;
                    }
                } else if ctx.raw_return {
                    out.push_str("    xor eax, eax\n");
                } else {
                    out.push_str("    call lumen_nil\n");
                }
                if ctx.try_depth > 0 {
                    let ret_tmp = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{ret_tmp}], rax");
                    for _ in 0..ctx.try_depth {
                        out.push_str("    call lumen_try_pop\n");
                    }
                    let _ = writeln!(out, "    mov rax, [rbp{ret_tmp}]");
                }
                out.push_str("    mov rsp, rbp\n    pop rbp\n    ret\n");
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                let before_kinds = ctx.local_kinds.clone();
                let before_types = ctx.var_types.clone();
                let mut arm_kinds: Vec<HashMap<String, RecvKind>> = Vec::new();
                let mut arm_types: Vec<HashMap<String, Type>> = Vec::new();
                let end = self.new_label("ifend");
                let next = self.new_label("ifnext");
                self.cond_false(cond, ctx, out, &next)?;
                for st in then {
                    self.gen_stmt(st, ctx, out)?;
                }
                arm_kinds.push(ctx.local_kinds.clone());
                arm_types.push(ctx.var_types.clone());
                let _ = writeln!(out, "    jmp {end}\n{next}:");
                for (c, body) in elifs {
                    // Sibling arms do not see each other's locals (P3-06 in the
                    // backend kind map; the optimizer used to hide this by
                    // deleting `if false` arms).
                    ctx.local_kinds = before_kinds.clone();
                    ctx.var_types = before_types.clone();
                    let n2 = self.new_label("ifnext");
                    self.cond_false(c, ctx, out, &n2)?;
                    for st in body {
                        self.gen_stmt(st, ctx, out)?;
                    }
                    arm_kinds.push(ctx.local_kinds.clone());
                    arm_types.push(ctx.var_types.clone());
                    let _ = writeln!(out, "    jmp {end}\n{n2}:");
                }
                if let Some(body) = els {
                    ctx.local_kinds = before_kinds.clone();
                    ctx.var_types = before_types.clone();
                    for st in body {
                        self.gen_stmt(st, ctx, out)?;
                    }
                    arm_kinds.push(ctx.local_kinds.clone());
                    arm_types.push(ctx.var_types.clone());
                } else {
                    arm_kinds.push(before_kinds);
                    arm_types.push(before_types);
                }
                let _ = writeln!(out, "{end}:");
                ctx.local_kinds = crate::dispatch::intersect_map(&arm_kinds);
                ctx.var_types = crate::dispatch::intersect_map(&arm_types);
            }
            Stmt::While { cond, body } => {
                let before_kinds = ctx.local_kinds.clone();
                let before_types = ctx.var_types.clone();
                // Hoist raw-float accumulators into callee-saved xmm regs for the
                // loop so the hot body avoids movsd spills. Only safe when the var
                // isn't read before its first write each iteration and isn't aliased;
                // flushed back to its slot at loop end.
                let mut promoted_active: Vec<(String, &'static str, i32)> = Vec::new();
                let may_promote = Self::may_promote(body, ctx);
                {
                    let mut promoted: Vec<String> = Vec::new();
                    let mut seen: std::collections::HashSet<String> =
                        std::collections::HashSet::new();
                    for st in body.iter() {
                        if let Stmt::Assign {
                            target: Expr::Ident(v),
                            ..
                        } = st
                        {
                            if may_promote
                                && ctx.raw_fval(v)
                                && !ctx.float_loc.contains_key(v)
                                && !seen.contains(v)
                                && !Self::used_expr(v, cond)
                                && Self::faccum_safe(v, body)
                            {
                                seen.insert(v.clone());
                                promoted.push(v.clone());
                            }
                        }
                    }
                    promoted.sort();
                    for v in &promoted {
                        if let Some(reg) = self.take_xmm(ctx) {
                            let off = *ctx.locals.get(v).expect("raw-float local has a slot");
                            let _ = writeln!(out, "    movsd xmm0, qword ptr [rbp{off}]");
                            let _ = writeln!(out, "    movapd {reg}, xmm0");
                            ctx.float_loc.insert(v.clone(), reg);
                            promoted_active.push((v.clone(), reg, off));
                        }
                    }
                }

                let top = self.new_label("wtop");
                let end = self.new_label("wend");
                let _ = writeln!(out, "{top}:");
                self.cond_false(cond, ctx, out, &end)?;
                self.poll_cond(body, out);
                ctx.loop_stack
                    .push((top.clone(), end.clone(), ctx.try_depth));
                for st in body {
                    self.gen_stmt(st, ctx, out)?;
                }
                ctx.loop_stack.pop();
                let _ = writeln!(out, "    jmp {top}\n{end}:");

                for (v, reg, off) in &promoted_active {
                    let _ = writeln!(out, "    movsd qword ptr [rbp{off}], {reg}");
                    ctx.float_loc.remove(v);
                }
                ctx.local_kinds
                    .retain(|name, kind| before_kinds.get(name) == Some(kind));
                ctx.var_types
                    .retain(|name, ty| before_types.get(name) == Some(&*ty));
            }
            Stmt::For { var, iter, body } => {
                let before_kinds = ctx.local_kinds.clone();
                let before_types = ctx.var_types.clone();
                // `range(n)` / `range(lo, hi)` are the same counter loop as
                // `lo..hi` (LB-07 step 1); only value-position range() needs a
                // materialized list.
                let step_bounds = match iter {
                    Expr::Call { callee, args } => match &**callee {
                        Expr::Ident(n) if n == "range" && args.len() == 3 => {
                            Some((&args[0], &args[1], &args[2]))
                        }
                        _ => None,
                    },
                    _ => None,
                };
                if let Some((lo, hi, st)) = step_bounds {
                    self.gen_range_step(var, lo, hi, st, body, ctx, out)?;
                } else {
                    let bounds = match iter {
                        Expr::Range { lo, hi } => Some((Some(lo.as_ref()), hi.as_ref())),
                        Expr::Call { callee, args } => match &**callee {
                            Expr::Ident(n) if n == "range" => match args.as_slice() {
                                [hi] => Some((None, hi)),
                                [lo, hi] => Some((Some(lo), hi)),
                                _ => None,
                            },
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some((lo, hi)) = bounds {
                        let zero = Expr::Int(0);
                        self.gen_range(var, lo.unwrap_or(&zero), hi, body, ctx, out)?;
                    } else {
                        self.gen_forlist(var, iter, body, ctx, out)?;
                    }
                }
                ctx.local_kinds
                    .retain(|name, kind| before_kinds.get(name) == Some(kind));
                ctx.var_types
                    .retain(|name, ty| before_types.get(name) == Some(&*ty));
            }
            Stmt::Break => {
                let (_, end, target_try_depth) =
                    ctx.loop_stack.last().cloned().ok_or("break outside loop")?;
                for _ in target_try_depth..ctx.try_depth {
                    out.push_str("    call lumen_try_pop\n");
                }
                let _ = writeln!(out, "    jmp {end}");
            }
            Stmt::Continue => {
                let (cont, _, target_try_depth) = ctx
                    .loop_stack
                    .last()
                    .cloned()
                    .ok_or("continue outside loop")?;
                for _ in target_try_depth..ctx.try_depth {
                    out.push_str("    call lumen_try_pop\n");
                }
                let _ = writeln!(out, "    jmp {cont}");
            }
            Stmt::Raise(e) => {
                self.gen_expr(e, ctx, out)?;
                if crate::desugar::is_cleanup_reraise(e) {
                    out.push_str("    mov rcx, rax\n    call lumen_reraise\n");
                } else {
                    out.push_str("    mov rcx, rax\n    call lumen_to_str\n");
                    out.push_str("    mov rcx, rax\n    call lumen_raise\n");
                }
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                let before_kinds = ctx.local_kinds.clone();
                let before_types = ctx.var_types.clone();
                let catch_lbl = self.new_label("catch");
                let end_lbl = self.new_label("tryend");
                let cleanup = crate::desugar::is_cleanup_var(catch_var);
                let push = if cleanup { "lumen_try_push_cleanup" } else { "lumen_try_push" };
                let _ = writeln!(out, "    call {push}");

                out.push_str("    mov rcx, rax\n");
                out.push_str("    call lumen_setjmp\n");
                out.push_str("    test eax, eax\n");
                let _ = writeln!(out, "    jnz {catch_lbl}");

                let outer_try_depth = ctx.try_depth;
                ctx.try_depth += 1;
                for st in body {
                    self.gen_stmt(st, ctx, out)?;
                }
                ctx.try_depth = outer_try_depth;
                let after_body_kinds = ctx.local_kinds.clone();
                let after_body_types = ctx.var_types.clone();

                out.push_str("    call lumen_try_pop\n");
                let _ = writeln!(out, "    jmp {end_lbl}");

                let _ = writeln!(out, "{catch_lbl}:");
                out.push_str("    call lumen_try_unwind_arena\n");
                let _ = before_kinds;
                ctx.local_kinds.clear();
                ctx.var_types = before_types.clone();
                ctx.var_types.remove(catch_var);
                let off = self.slot(ctx, catch_var);
                let caught = if cleanup { "lumen_cleanup_msg" } else { "lumen_caught_msg" };
                let _ = writeln!(out, "    call {caught}");
                let _ = writeln!(out, "    mov [rbp{off}], rax");
                for st in catch_body {
                    self.gen_stmt(st, ctx, out)?;
                }
                let _ = writeln!(out, "{end_lbl}:");
                ctx.local_kinds =
                    crate::dispatch::intersect_map(&[after_body_kinds, ctx.local_kinds.clone()]);
                ctx.var_types =
                    crate::dispatch::intersect_map(&[after_body_types, ctx.var_types.clone()]);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                for st in body {
                    self.gen_stmt(st, ctx, out)?;
                }
            }
            Stmt::SrcLine(n) => {
                self.cur_line = *n;
                let _ = writeln!(out, "    mov dword ptr [rip + lumen_current_line], {n}");
            }
            Stmt::Yield(_) => return Err(self.err("internal: unlowered yield in codegen")),
        }
        Ok(())
    }

    /// Emits a `for` body. A nested loop over the same name changes what the rest
    /// of this body reads, so the name escapes that loop.
    fn gen_loop_body(
        &mut self,
        var: &str,
        body: &[Stmt],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let added = Self::loop_binds(var, body)
            && Self::reads_here(var, body)
            && ctx.escaping_loop_vars.insert(var.to_string());
        for st in body {
            self.gen_stmt(st, ctx, out)?;
        }
        if added {
            ctx.escaping_loop_vars.remove(var);
        }
        Ok(())
    }

    fn gen_range(
        &mut self,
        var: &str,
        lo: &Expr,
        hi: &Expr,
        body: &[Stmt],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let ci = self.take_callee(ctx);
        let li = self.take_callee(ctx);

        let (counter, limit, use_regs): (String, String, bool) = match (ci, li) {
            (Some(c), Some(l)) => (c.to_string(), l.to_string(), true),
            _ => {
                let rawi = self.temp(ctx);
                let rawhi = self.temp(ctx);
                (format!("[rbp{rawi}]"), format!("[rbp{rawhi}]"), false)
            }
        };

        self.gen_expr(lo, ctx, out)?;
        self.emit_unbox_val(out);
        let _ = writeln!(out, "    mov {counter}, rax");
        self.gen_expr(hi, ctx, out)?;
        self.emit_unbox_val(out);
        let _ = writeln!(out, "    mov {limit}, rax");
        let ioff = self.slot(ctx, var);
        let var_raw = ctx.is_raw(var);
        ctx.var_types.remove(var);

        let may_promote = Self::may_promote(body, ctx);
        let mut promoted: Vec<String> = Vec::new();
        {
            let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
            for st in body.iter() {
                if let Stmt::Assign {
                    target: Expr::Ident(v),
                    ..
                } = st
                {
                    if may_promote
                        && v != var
                        && ctx.raw_fval(v)
                        && !ctx.float_loc.contains_key(v)
                        && !seen.contains(v)
                        && Self::faccum_safe(v, body)
                    {
                        seen.insert(v.clone());
                        promoted.push(v.clone());
                    }
                }
            }
        }
        promoted.sort();

        let mut promoted_active: Vec<(String, &'static str, i32)> = Vec::new();
        for v in &promoted {
            if let Some(reg) = self.take_xmm(ctx) {
                let off = *ctx.locals.get(v).expect("raw-float local has a slot");

                let _ = writeln!(out, "    movsd xmm0, qword ptr [rbp{off}]");
                let _ = writeln!(out, "    movapd {reg}, xmm0");
                ctx.float_loc.insert(v.clone(), reg);
                promoted_active.push((v.clone(), reg, off));
            }
        }

        // Int accumulators: hoist a raw-int var read+written every iteration into a
        // callee-saved GPR for the loop, so the body uses register arithmetic instead
        // of load/store to its slot. Safety (as floats): var must be raw-int, not the
        // loop var, not already register-mapped, and only read-as-value (iaccum_safe).
        // Flushed to its slot at loop exit. Callee-saved so it survives any call in
        // the body (e.g. an index slow path). Reuses int_loc, honored by ident/eval_raw.
        let mut int_promoted: Vec<String> = Vec::new();
        {
            let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
            for st in body.iter() {
                if let Stmt::Assign {
                    target: Expr::Ident(v),
                    ..
                } = st
                {
                    if may_promote
                        && v != var
                        && ctx.is_raw(v)
                        && !ctx.int_loc.contains_key(v)
                        && !seen.contains(v)
                        && Self::iaccum_safe(v, body)
                        && !Self::loop_binds(v, body)
                    {
                        seen.insert(v.clone());
                        int_promoted.push(v.clone());
                    }
                }
            }
        }
        int_promoted.sort();
        let mut promo_on: Vec<(String, &'static str, i32)> = Vec::new();
        for v in &int_promoted {
            if let Some(reg) = self.take_callee(ctx) {
                let off = *ctx.locals.get(v).expect("raw-int local has a slot");
                let _ = writeln!(out, "    mov {reg}, [rbp{off}]");
                ctx.int_loc.insert(v.clone(), reg.to_string());
                promo_on.push((v.clone(), reg, off));
            }
        }

        let top = self.new_label("ftop");
        let end = self.new_label("fend");
        let cont = self.new_label("fcont");
        let _ = writeln!(out, "{top}:");

        if use_regs {
            let _ = writeln!(out, "    cmp {counter}, {limit}");
            let _ = writeln!(out, "    jge {end}");
            let _ = writeln!(out, "    mov rax, {counter}");
        } else {
            let _ = writeln!(out, "    mov rax, {counter}");
            let _ = writeln!(out, "    mov rcx, {limit}");
            out.push_str("    cmp rax, rcx\n");
            let _ = writeln!(out, "    jge {end}");
        }

        let mapped_loopvar =
            var_raw && use_regs && Self::used_body(var, body) && !Self::body_assigns(var, body);
        if mapped_loopvar {
            ctx.int_loc.insert(var.to_string(), counter.clone());
            if ctx.escaping_loop_vars.contains(var) {
                let _ = writeln!(out, "    mov [rbp{ioff}], rax");
            }
        } else if Self::used_body(var, body) || ctx.escaping_loop_vars.contains(var) {
            if !var_raw {
                self.emit_box_val(out);
            }
            let _ = writeln!(out, "    mov [rbp{ioff}], rax");
        }
        self.poll_cond(body, out);
        ctx.loop_stack
            .push((cont.clone(), end.clone(), ctx.try_depth));
        self.gen_loop_body(var, body, ctx, out)?;
        ctx.loop_stack.pop();
        if mapped_loopvar {
            ctx.int_loc.remove(var);
        }
        let _ = writeln!(out, "{cont}:");

        if use_regs {
            let _ = writeln!(out, "    add {counter}, 1");
        } else {
            let _ = writeln!(out, "    mov rax, {counter}");
            out.push_str("    add rax, 1\n");
            let _ = writeln!(out, "    mov {counter}, rax");
        }
        let _ = writeln!(out, "    jmp {top}\n{end}:");

        for (v, reg, off) in &promoted_active {
            let _ = writeln!(out, "    movsd qword ptr [rbp{off}], {reg}");
            ctx.float_loc.remove(v);
        }
        for (v, reg, off) in &promo_on {
            let _ = writeln!(out, "    mov [rbp{off}], {reg}");
            ctx.int_loc.remove(v);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn gen_range_step(
        &mut self,
        var: &str,
        lo: &Expr,
        hi: &Expr,
        st: &Expr,
        body: &[Stmt],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let rawi = self.temp(ctx);
        let rawhi = self.temp(ctx);
        let rawst = self.temp(ctx);
        self.gen_expr(lo, ctx, out)?;
        self.emit_unbox_val(out);
        let _ = writeln!(out, "    mov [rbp{rawi}], rax");
        self.gen_expr(hi, ctx, out)?;
        self.emit_unbox_val(out);
        let _ = writeln!(out, "    mov [rbp{rawhi}], rax");
        self.gen_expr(st, ctx, out)?;
        self.emit_unbox_val(out);
        let _ = writeln!(out, "    mov [rbp{rawst}], rax");
        let _ = writeln!(
            out,
            "    mov rcx, rax\n    call lumen_range_step_check"
        );
        let ioff = self.slot(ctx, var);
        let var_raw = ctx.is_raw(var);
        ctx.var_types.remove(var);

        let top = self.new_label("fstop");
        let pos = self.new_label("fspos");
        let go = self.new_label("fsgo");
        let end = self.new_label("fsend");
        let cont = self.new_label("fscont");
        let _ = writeln!(out, "{top}:");
        let _ = writeln!(out, "    mov rax, [rbp{rawi}]");
        let _ = writeln!(out, "    mov rcx, [rbp{rawhi}]");
        let _ = writeln!(out, "    mov rdx, [rbp{rawst}]");
        let _ = writeln!(out, "    cmp rdx, 0\n    jg {pos}");
        let _ = writeln!(out, "    cmp rax, rcx\n    jle {end}\n    jmp {go}");
        let _ = writeln!(out, "{pos}:");
        let _ = writeln!(out, "    cmp rax, rcx\n    jge {end}");
        let _ = writeln!(out, "{go}:");
        if Self::used_body(var, body) || ctx.escaping_loop_vars.contains(var) {
            if !var_raw {
                self.emit_box_val(out);
            }
            let _ = writeln!(out, "    mov [rbp{ioff}], rax");
        }
        self.poll_cond(body, out);
        ctx.loop_stack
            .push((cont.clone(), end.clone(), ctx.try_depth));
        self.gen_loop_body(var, body, ctx, out)?;
        ctx.loop_stack.pop();
        let _ = writeln!(out, "{cont}:");
        let _ = writeln!(out, "    mov rax, [rbp{rawi}]");
        let _ = writeln!(out, "    add rax, [rbp{rawst}]");
        let _ = writeln!(out, "    mov [rbp{rawi}], rax\n    jmp {top}\n{end}:");
        Ok(())
    }

    fn gen_forlist(
        &mut self,
        var: &str,
        iter: &Expr,
        body: &[Stmt],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        self.gen_expr(iter, ctx, out)?;

        out.push_str("    mov rcx, rax\n    call lumen_iter_start\n");
        let listoff = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{listoff}], rax");
        let idxoff = self.temp(ctx);
        let _ = writeln!(out, "    mov qword ptr [rbp{idxoff}], 0");
        let eloff = self.temp(ctx);
        let _ = self.slot(ctx, var);
        ctx.var_types.remove(var);

        let top = self.new_label("ltop");
        let end = self.new_label("lend");
        let cont = self.new_label("lcont");
        let _ = writeln!(out, "{top}:");

        let _ = writeln!(out, "    mov rcx, [rbp{listoff}]");
        let _ = writeln!(out, "    lea rdx, [rbp{idxoff}]");
        let _ = writeln!(out, "    lea r8, [rbp{eloff}]");
        out.push_str("    call lumen_iter_next\n    test rax, rax\n");
        let _ = writeln!(out, "    jz {end}");
        let _ = writeln!(out, "    mov rax, [rbp{eloff}]");
        let voff = *ctx.locals.get(var).unwrap();
        let _ = writeln!(out, "    mov [rbp{voff}], rax");
        self.emit_poll(out);
        ctx.loop_stack
            .push((cont.clone(), end.clone(), ctx.try_depth));
        self.gen_loop_body(var, body, ctx, out)?;
        ctx.loop_stack.pop();
        let _ = writeln!(out, "{cont}:");
        let _ = writeln!(out, "    jmp {top}\n{end}:");
        Ok(())
    }

    fn cond_false(
        &mut self,
        cond: &Expr,
        ctx: &mut FnCtx,
        out: &mut String,
        target: &str,
    ) -> Result<(), String> {
        if let Expr::Binary { op, lhs, rhs } = cond {
            let cc_false: Option<&str> = match op {
                BinOp::Lt => Some("jge"),
                BinOp::Le => Some("jg"),
                BinOp::Gt => Some("jle"),
                BinOp::Ge => Some("jl"),
                BinOp::Eq => Some("jne"),
                BinOp::Ne => Some("je"),
                _ => None,
            };
            if let Some(jcc) = cc_false {
                if self.is_kint(lhs, ctx) && self.is_kint(rhs, ctx) {
                    let lhs_simple = self.simple_rop(lhs, ctx);
                    let rhs_simple = self.simple_rop(rhs, ctx);
                    match (&lhs_simple, &rhs_simple) {
                        (Some(l), Some(r)) => {
                            let _ = writeln!(out, "    mov r8, {l}");
                            let _ = writeln!(out, "    mov r9, {r}");
                        }
                        (_, Some(r)) => {
                            self.eval_raw(lhs, ctx, out)?;
                            out.push_str("    mov r8, rax\n");
                            let _ = writeln!(out, "    mov r9, {r}");
                        }
                        (Some(l), None) => {
                            self.eval_raw(rhs, ctx, out)?;
                            out.push_str("    mov r9, rax\n");
                            let _ = writeln!(out, "    mov r8, {l}");
                        }
                        (None, None) => {
                            self.eval_raw(lhs, ctx, out)?;
                            let lt = self.temp(ctx);
                            let _ = writeln!(out, "    mov [rbp{lt}], rax");
                            self.eval_raw(rhs, ctx, out)?;
                            let _ = writeln!(out, "    mov r9, rax");
                            let _ = writeln!(out, "    mov r8, [rbp{lt}]");
                        }
                    }
                    out.push_str("    cmp r8, r9\n");
                    let _ = writeln!(out, "    {jcc} {target}");
                    return Ok(());
                }
            }
        }
        self.gen_expr(cond, ctx, out)?;
        if Self::is_bool(cond) {
            out.push_str("    test al, 1\n");
            let _ = writeln!(out, "    jz {target}");
            return Ok(());
        }
        out.push_str("    mov rcx, rax\n    call lumen_truthy\n");
        out.push_str("    cmp rax, 0\n");
        let _ = writeln!(out, "    je {target}");
        Ok(())
    }

    fn is_bool(e: &Expr) -> bool {
        match e {
            Expr::Bool(_) => true,
            Expr::Binary { op, .. } => matches!(
                op,
                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne
            ),
            Expr::Unary { op: UnOp::Not, .. } => true,
            _ => false,
        }
    }

    fn gen_expr(&mut self, e: &Expr, ctx: &mut FnCtx, out: &mut String) -> Result<(), String> {
        match e {
            Expr::Lambda { .. } | Expr::Await(_) => {
                return Err("internal: unlifted lambda/await in codegen".into());
            }
            Expr::Closure { fn_name, captures } => {
                let f = self
                    .fns
                    .get(fn_name)
                    .ok_or_else(|| self.err(format!("internal: unknown closure '{fn_name}'")))?;

                let total = f.params.len();
                let ncap = captures.len();
                let user_arity = total - ncap;
                let sym = Self::fnsym(fn_name);
                let _ = writeln!(out, "    lea rcx, [rip + {sym}]");
                let _ = writeln!(out, "    mov rdx, {user_arity}");
                let _ = writeln!(out, "    mov r8, {ncap}");
                out.push_str("    call lumen_closure_new\n");

                let coff = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{coff}], rax");
                for (i, cap) in captures.iter().enumerate() {
                    self.gen_expr(cap, ctx, out)?;
                    let _ = writeln!(out, "    mov r8, rax");
                    let _ = writeln!(out, "    mov rdx, {i}");
                    let _ = writeln!(out, "    mov rcx, [rbp{coff}]");
                    out.push_str("    call lumen_closure_set_cap\n");
                }
                let _ = writeln!(out, "    mov rax, [rbp{coff}]");
            }
            Expr::Int(n) => {
                if *n >= -(1i64 << 47) && *n < (1i64 << 47) {
                    let boxed: u64 = 0x7FF9_0000_0000_0000u64 | ((*n as u64) & 0xFFFF_FFFF_FFFF);
                    let _ = writeln!(out, "    mov rax, {boxed}");
                } else {
                    let _ = writeln!(out, "    mov rcx, {n}");
                    out.push_str("    call lumen_from_int\n");
                }
            }
            Expr::ByteStr(_)
            | Expr::Utf16Str(_)
            | Expr::Zeroed
            | Expr::AddrOf(_)
            | Expr::InlineAsm { .. } => {
                return Err(self.err(
                    "this systems construct requires the LLVM backend (`--backend llvm`)",
                ));
            }
            Expr::Cast { expr, ty } => {
                self.gen_expr(expr, ctx, out)?;
                match ty {
                    Type::Named(tn) if tn == "f64" => {
                        out.push_str(
                            "    mov rcx, rax\n    call lumen_export_f64\n    call lumen_from_double\n",
                        );
                    }
                    Type::Named(tn) if tn == "f32" => {
                        out.push_str(
                            "    mov rcx, rax\n    call lumen_export_f64\n    cvtsd2ss xmm0, xmm0\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                        );
                    }
                    Type::Named(tn) if tn == "bool" => {
                        out.push_str(
                            "    mov rcx, rax\n    call lumen_truthy\n    test eax, eax\n    setne cl\n    movzx rcx, cl\n    call lumen_bool\n",
                        );
                    }
                    Type::Ptr(_) | Type::FnPtr { .. } => {
                        out.push_str(
                            "    mov rcx, rax\n    call lumen_ffi_argint\n    mov rcx, rax\n    call lumen_from_int\n",
                        );
                    }
                    Type::Named(tn) => {
                        out.push_str("    mov rcx, rax\n    call lumen_ffi_argint\n");
                        match tn.as_str() {
                            "i8" => out.push_str("    movsx rcx, al\n"),
                            "u8" => out.push_str("    movzx rcx, al\n"),
                            "i16" => out.push_str("    movsx rcx, ax\n"),
                            "u16" => out.push_str("    movzx rcx, ax\n"),
                            "i32" => out.push_str("    movsxd rcx, eax\n"),
                            "u32" => out.push_str("    mov ecx, eax\n"),
                            _ => out.push_str("    mov rcx, rax\n"),
                        }
                        out.push_str("    call lumen_from_int\n");
                    }
                    _ => {}
                }
            }
            Expr::Float(x) => {
                let bits = x.to_bits();
                let _ = writeln!(out, "    mov rax, {bits}");
                out.push_str("    movq xmm0, rax\n    call lumen_from_double\n");
            }
            Expr::Bool(b) => {
                let boxed: u64 = if *b {
                    0x7FFA_0000_0000_0001
                } else {
                    0x7FFA_0000_0000_0000
                };
                let _ = writeln!(out, "    mov rax, {boxed}");
            }
            Expr::Nil => {
                let _ = writeln!(out, "    mov rax, {}", 0x7FFB_0000_0000_0000u64);
            }
            Expr::Str(s) => self.emit_str_lit(s, out),
            Expr::FStr(parts) => self.gen_fstring(parts, ctx, out)?,
            Expr::Ident(n) => {
                if ctx.raw_fval(n) && ctx.locals.contains_key(n) {
                    self.eval_rfloat(e, ctx, out)?;
                    self.box_float(out);
                } else if let Some(reg) = ctx.int_loc.get(n) {
                    let _ = writeln!(out, "    mov rax, {reg}");
                    self.emit_box_val(out);
                } else if let Some(&off) = ctx.locals.get(n) {
                    let _ = writeln!(out, "    mov rax, [rbp{off}]");
                    if ctx.is_raw(n) {
                        self.emit_box_val(out);
                    }
                } else if let Some(f) = self.fns.get(n) {
                    let arity = f.params.len();
                    let sym = Self::fnsym(n);
                    let _ = writeln!(out, "    lea rcx, [rip + {sym}]");
                    let _ = writeln!(out, "    mov rdx, {arity}");
                    out.push_str("    call lumen_func_new\n");
                } else {
                    return Err(self.err(format!(
                        "undefined variable '{n}' - is it spelled correctly and in scope?"
                    )));
                }
            }
            Expr::SelfExpr => {
                let off = *ctx.locals.get("self").ok_or("native: self not in scope")?;
                let _ = writeln!(out, "    mov rax, [rbp{off}]");
            }
            Expr::List(elems) => {
                let _ = writeln!(out, "    mov rcx, {}", elems.len());
                out.push_str("    call lumen_list_new\n");
                let loff = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{loff}], rax");
                for el in elems {
                    self.gen_expr(el, ctx, out)?;
                    let _ = writeln!(out, "    mov rdx, rax\n    mov rcx, [rbp{loff}]");
                    out.push_str("    call lumen_list_push\n");
                }
                let _ = writeln!(out, "    mov rax, [rbp{loff}]");
            }

            Expr::ListComp {
                elem,
                var,
                iter,
                cond,
            } => {
                let acc = format!("__lc_acc_{}", self.new_unique());
                out.push_str("    mov rcx, 0\n    call lumen_list_new\n");
                let accoff = self.slot(ctx, &acc);
                let _ = writeln!(out, "    mov [rbp{accoff}], rax");

                let voff = self.slot(ctx, var);
                let saveoff = self.temp(ctx);
                let _ = writeln!(out, "    mov rax, [rbp{voff}]");
                let _ = writeln!(out, "    mov [rbp{saveoff}], rax");
                let push = Stmt::ExprStmt(Expr::Method {
                    obj: Box::new(Expr::Ident(acc.clone())),
                    name: "push".to_string(),
                    args: vec![(**elem).clone()],
                });
                let body = match cond {
                    Some(c) => vec![Stmt::If {
                        cond: (**c).clone(),
                        then: vec![push],
                        elifs: vec![],
                        els: None,
                    }],
                    None => vec![push],
                };
                let for_stmt = Stmt::For {
                    var: var.clone(),
                    iter: (**iter).clone(),
                    body,
                };
                self.gen_stmt(&for_stmt, ctx, out)?;

                let _ = writeln!(out, "    mov rax, [rbp{saveoff}]");
                let _ = writeln!(out, "    mov [rbp{voff}], rax");
                let _ = writeln!(out, "    mov rax, [rbp{accoff}]");
            }
            Expr::Map(entries) => {
                out.push_str("    call lumen_map_new\n");
                let moff = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{moff}], rax");
                for (k, v) in entries {
                    self.gen_expr(k, ctx, out)?;
                    let koff = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{koff}], rax");
                    self.gen_expr(v, ctx, out)?;
                    let _ = writeln!(out, "    mov r8, rax");
                    let _ = writeln!(out, "    mov rdx, [rbp{koff}]");
                    let _ = writeln!(out, "    mov rcx, [rbp{moff}]");
                    out.push_str("    call lumen_map_set\n");
                }
                let _ = writeln!(out, "    mov rax, [rbp{moff}]");
            }
            Expr::Range { lo, hi } => {
                self.gen_rangelist(lo, hi, ctx, out)?;
            }

            Expr::IfElse { cond, then, els } => {
                let else_lbl = self.new_label("cond_else");
                let end_lbl = self.new_label("cond_end");
                self.gen_expr(cond, ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_truthy\n    cmp rax, 0\n");
                let _ = writeln!(out, "    je {else_lbl}");
                self.gen_expr(then, ctx, out)?;
                let _ = writeln!(out, "    jmp {end_lbl}");
                let _ = writeln!(out, "{else_lbl}:");
                self.gen_expr(els, ctx, out)?;
                let _ = writeln!(out, "{end_lbl}:");
            }
            Expr::Index { obj, index } => {
                if let Some(acc) = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)
                    .map_err(|err| self.err(err))?
                {
                    return self.gen_caccess_read(e, &acc, ctx, out);
                }
                self.gen_expr(obj, ctx, out)?;
                let o = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{o}], rax");
                self.gen_expr(index, ctx, out)?;

                out.push_str("    mov rdx, rax\n");
                let _ = writeln!(out, "    mov rcx, [rbp{o}]");
                out.push_str("    call lumen_index_get\n");
            }

            Expr::Slice { obj, lo, hi } => {
                self.gen_expr(obj, ctx, out)?;
                let o = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{o}], rax");
                match lo {
                    Some(e) => self.gen_expr(e, ctx, out)?,
                    None => out.push_str("    call lumen_nil\n"),
                }
                let lt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{lt}], rax");
                match hi {
                    Some(e) => self.gen_expr(e, ctx, out)?,
                    None => out.push_str("    call lumen_nil\n"),
                }
                let ht = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{ht}], rax");
                let _ = writeln!(out, "    mov rcx, [rbp{o}]");
                let _ = writeln!(out, "    mov rdx, [rbp{lt}]");
                let _ = writeln!(out, "    mov r8, [rbp{ht}]");
                out.push_str("    call lumen_slice\n");
            }
            Expr::Field { obj, name } => {
                if let Some(acc) = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)
                    .map_err(|err| self.err(err))?
                {
                    return self.gen_caccess_read(e, &acc, ctx, out);
                }
                if let Some(msg) =
                    crate::cabi::field_on_extern_struct_call(e, &self.externs, &self.cabi)
                {
                    return Err(self.err(msg));
                }
                self.gen_expr(obj, ctx, out)?;
                let lbl = self.add_string(name);
                out.push_str("    mov rcx, rax\n");
                let _ = writeln!(out, "    lea rdx, [rip + {lbl}]");
                let hint = self.field_hint(name);
                if hint >= 0 {
                    let _ = writeln!(out, "    mov r8, {hint}\n    call lumen_struct_get_at");
                } else {
                    out.push_str("    call lumen_struct_get\n");
                }
            }
            Expr::Deref(_) => {
                match crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)
                    .map_err(|err| self.err(err))?
                {
                    Some(acc) => self.gen_caccess_load(&acc, ctx, out)?,
                    None => return Err(self.err("dereference '*' requires a typed pointer (*T)")),
                }
            }
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                let n = crate::cabi::eval_layout_intrinsic(e, &self.cabi, &HashMap::new())
                    .map_err(|err| self.err(err))?
                    .ok_or_else(|| self.err("internal: failed to evaluate layout intrinsic"))?;
                let _ = writeln!(out, "    mov rcx, {n}");
                out.push_str("    call lumen_from_int\n");
            }
            Expr::Unary { op, expr } => {
                if matches!(op, UnOp::Neg) && self.is_kfloat(expr, ctx) {
                    self.eval_rfloat(e, ctx, out)?;
                    self.box_float(out);
                    return Ok(());
                }
                if matches!(op, UnOp::BitNot) && self.is_kint(expr, ctx) {
                    self.eval_raw(expr, ctx, out)?;
                    out.push_str("    not rax\n");
                    self.emit_box_val(out);
                    return Ok(());
                }
                self.gen_expr(expr, ctx, out)?;
                match op {
                    UnOp::Neg => out.push_str("    mov rcx, rax\n    call lumen_neg\n"),
                    UnOp::BitNot => out.push_str("    mov rcx, rax\n    call lumen_bitnot\n"),
                    UnOp::Not => {
                        out.push_str("    mov rcx, rax\n    call lumen_truthy\n");
                        out.push_str(
                            "    cmp rax, 0\n    sete cl\n    movzx rcx, cl\n    call lumen_bool\n",
                        );
                    }
                }
            }
            Expr::Binary { op, lhs, rhs } => self.gen_binary(*op, lhs, rhs, ctx, out)?,
            Expr::Method { obj, name, args } => self.gen_method(obj, name, args, ctx, out)?,
            Expr::Call { callee, args } => self.gen_call(callee, args, ctx, out)?,
            Expr::NamedCall { callee, args } => self.gen_ncall(callee, args, ctx, out)?,
            Expr::TypeApp { .. } => {
                return Err("internal: unmonomorphized type application reached codegen".into())
            }
        }
        Ok(())
    }

    fn gen_rangelist(
        &mut self,
        lo: &Expr,
        hi: &Expr,
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        self.gen_expr(lo, ctx, out)?;
        out.push_str("    mov rcx, rax\n    call lumen_to_int\n");
        let ioff = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{ioff}], rax");
        self.gen_expr(hi, ctx, out)?;
        out.push_str("    mov rcx, rax\n    call lumen_to_int\n");
        let hoff = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{hoff}], rax");
        // Reject an absurd materialized range before allocating the list
        // (LB-26). Counter-loop lowering never reaches this path.
        let _ = writeln!(out, "    mov rcx, [rbp{ioff}]");
        let _ = writeln!(out, "    mov rdx, [rbp{hoff}]");
        out.push_str("    call lumen_range_check\n");
        out.push_str("    mov rcx, 0\n    call lumen_list_new\n");
        let loff = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{loff}], rax");
        let top = self.new_label("rtop");
        let end = self.new_label("rend");
        let _ = writeln!(out, "{top}:");
        let _ = writeln!(
            out,
            "    mov rax, [rbp{ioff}]\n    mov rcx, [rbp{hoff}]\n    cmp rax, rcx\n    jge {end}"
        );
        let _ = writeln!(out, "    mov rcx, [rbp{ioff}]\n    call lumen_from_int\n    mov rdx, rax\n    mov rcx, [rbp{loff}]\n    call lumen_list_push");
        let _ = writeln!(out, "    mov rax, [rbp{ioff}]\n    add rax, 1");
        let _ = writeln!(out, "    mov [rbp{ioff}], rax\n    jmp {top}");
        let _ = writeln!(out, "{end}:");
        let _ = writeln!(out, "    mov rax, [rbp{loff}]");
        Ok(())
    }

    fn gen_binary(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        if matches!(
            op,
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
        ) && self.is_kfloat(lhs, ctx)
            && self.is_kfloat(rhs, ctx)
        {
            let e = Expr::Binary {
                op,
                lhs: Box::new(lhs.clone()),
                rhs: Box::new(rhs.clone()),
            };
            self.eval_rfloat(&e, ctx, out)?;
            self.box_float(out);
            return Ok(());
        }
        if op == BinOp::Coalesce {
            let lbl = self.new_label("coal");
            self.gen_expr(lhs, ctx, out)?;
            let _ = writeln!(out, "    mov r10, {}", 0x7FFB_0000_0000_0000u64);
            out.push_str("    cmp rax, r10\n");
            let _ = writeln!(out, "    jne {lbl}_end");
            self.gen_expr(rhs, ctx, out)?;
            let _ = writeln!(out, "{lbl}_end:");
            return Ok(());
        }
        if op == BinOp::And || op == BinOp::Or {
            let lbl = self.new_label("sc");
            self.gen_expr(lhs, ctx, out)?;
            out.push_str("    mov rcx, rax\n    call lumen_truthy\n    cmp rax, 0\n");
            if op == BinOp::And {
                let _ = writeln!(out, "    je {lbl}");
            } else {
                let _ = writeln!(out, "    jne {lbl}");
            }
            self.gen_expr(rhs, ctx, out)?;
            out.push_str(
                "    mov rcx, rax\n    call lumen_truthy\n    mov rcx, rax\n    call lumen_bool\n",
            );
            let _ = writeln!(out, "    jmp {lbl}_end");
            let short = if op == BinOp::And { 0 } else { 1 };
            let _ = writeln!(
                out,
                "{lbl}:\n    mov rcx, {short}\n    call lumen_bool\n{lbl}_end:"
            );
            return Ok(());
        }

        if matches!(op, BinOp::Shl | BinOp::Shr)
            && matches!(rhs, Expr::Int(k) if *k >= 0)
            && self.is_kint(lhs, ctx)
        {
            self.eval_raw(
                &Expr::Binary {
                    op,
                    lhs: Box::new(lhs.clone()),
                    rhs: Box::new(rhs.clone()),
                },
                ctx,
                out,
            )?;
            self.emit_box_val(out);
            return Ok(());
        }
        let fast_kind: Option<&str> = match op {
            BinOp::Add => Some("add"),
            BinOp::Sub => Some("sub"),
            BinOp::Mul => Some("imul"),
            BinOp::BitAnd => Some("and"),
            BinOp::BitOr => Some("or"),
            BinOp::BitXor => Some("xor"),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne => Some("cmp"),
            _ => None,
        };
        if let Some(kind) = fast_kind {
            if self.is_kint(lhs, ctx) && self.is_kint(rhs, ctx) {
                let lhs_simple = self.simple_rop(lhs, ctx);
                let rhs_simple = self.simple_rop(rhs, ctx);
                match (&lhs_simple, &rhs_simple) {
                    (Some(l), Some(r)) => {
                        let _ = writeln!(out, "    mov r8, {l}");
                        let _ = writeln!(out, "    mov r9, {r}");
                    }
                    (_, Some(r)) => {
                        self.eval_raw(lhs, ctx, out)?;
                        out.push_str("    mov r8, rax\n");
                        let _ = writeln!(out, "    mov r9, {r}");
                    }
                    (Some(l), None) => {
                        self.eval_raw(rhs, ctx, out)?;
                        out.push_str("    mov r9, rax\n");
                        let _ = writeln!(out, "    mov r8, {l}");
                    }
                    (None, None) => {
                        self.eval_raw(lhs, ctx, out)?;
                        let lt = self.temp(ctx);
                        let _ = writeln!(out, "    mov [rbp{lt}], rax");
                        self.eval_raw(rhs, ctx, out)?;
                        let _ = writeln!(out, "    mov r9, rax");
                        let _ = writeln!(out, "    mov r8, [rbp{lt}]");
                    }
                }
                if kind == "cmp" {
                    out.push_str("    cmp r8, r9\n");
                    let cc = match op {
                        BinOp::Lt => "setl",
                        BinOp::Le => "setle",
                        BinOp::Gt => "setg",
                        BinOp::Ge => "setge",
                        BinOp::Eq => "sete",
                        BinOp::Ne => "setne",
                        _ => unreachable!(),
                    };
                    let _ = writeln!(out, "    {cc} al\n    movzx rax, al");

                    out.push_str("    mov rcx, 0x7FFA000000000000\n    or rax, rcx\n");
                } else {
                    let _ = writeln!(out, "    {kind} r8, r9");
                    out.push_str("    mov rax, r8\n");
                    self.emit_box_val(out);
                }
                return Ok(());
            }
        }

        self.gen_expr(lhs, ctx, out)?;
        let lt = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{lt}], rax");
        self.gen_expr(rhs, ctx, out)?;
        out.push_str("    mov rdx, rax\n");
        let _ = writeln!(out, "    mov rcx, [rbp{lt}]");

        let fast: Option<&str> = match op {
            BinOp::Add => Some("add"),
            BinOp::Sub => Some("sub"),
            BinOp::Mul => Some("imul"),
            BinOp::BitAnd => Some("and"),
            BinOp::BitOr => Some("or"),
            BinOp::BitXor => Some("xor"),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne => Some("cmp"),
            _ => None,
        };
        if let Some(kind) = fast {
            let slow = self.new_label("bin_slow");
            let done = self.new_label("bin_done");

            out.push_str("    mov r8, rcx\n    shr r8, 48\n    cmp r8, 0x7FF9\n");
            let _ = writeln!(out, "    jne {slow}");
            out.push_str("    mov r9, rdx\n    shr r9, 48\n    cmp r9, 0x7FF9\n");
            let _ = writeln!(out, "    jne {slow}");

            out.push_str("    mov r8, rcx\n    shl r8, 16\n    sar r8, 16\n");
            out.push_str("    mov r9, rdx\n    shl r9, 16\n    sar r9, 16\n");
            if kind == "cmp" {
                out.push_str("    cmp r8, r9\n");

                let cc = match op {
                    BinOp::Lt => "setl",
                    BinOp::Le => "setle",
                    BinOp::Gt => "setg",
                    BinOp::Ge => "setge",
                    BinOp::Eq => "sete",
                    BinOp::Ne => "setne",
                    _ => unreachable!(),
                };
                let _ = writeln!(out, "    {cc} al\n    movzx rax, al");

                out.push_str("    mov rcx, 0x7FFA000000000000\n    or rax, rcx\n");
            } else {
                let _ = writeln!(out, "    {kind} r8, r9");
                out.push_str("    mov rax, r8\n");
                self.emit_box_val(out);
            }
            let _ = writeln!(out, "    jmp {done}");
            let _ = writeln!(out, "{slow}:");

            let _ = writeln!(out, "    mov rcx, [rbp{lt}]");
            let f = Self::op_name(op);
            let _ = writeln!(out, "    call {f}");
            let _ = writeln!(out, "{done}:");
            return Ok(());
        }

        let f = Self::op_name(op);
        let _ = writeln!(out, "    call {f}");
        Ok(())
    }

    fn is_kint(&self, e: &Expr, ctx: &FnCtx) -> bool {
        match e {
            Expr::Int(_) | Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => true,
            Expr::Ident(n) => self.int_info.is_ivar(&ctx.func_name, n),
            Expr::Unary {
                op: UnOp::Neg | UnOp::BitNot,
                expr,
            } => self.is_kint(expr, ctx),
            Expr::Binary { op, lhs, rhs } => {
                let basic = matches!(
                    op,
                    BinOp::Add
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::Div
                        | BinOp::Mod
                        | BinOp::BitAnd
                        | BinOp::BitOr
                        | BinOp::BitXor
                );
                let shift = matches!(op, BinOp::Shl | BinOp::Shr)
                    && matches!(&**rhs, Expr::Int(k) if *k >= 0);
                (basic || shift) && self.is_kint(lhs, ctx) && self.is_kint(rhs, ctx)
            }
            Expr::Call { callee, .. } => {
                matches!(&**callee, Expr::Ident(n) if self.int_info.int_ret.contains(n))
            }
            Expr::Index { obj, index } => {
                matches!(&**obj, Expr::Ident(n)
                    if self.int_info.is_ilist(&ctx.func_name, n))
                    && self.idx_intish(index, ctx)
            }
            _ => false,
        }
    }

    fn simple_rop(&self, e: &Expr, ctx: &FnCtx) -> Option<String> {
        match e {
            Expr::Int(n) => Some(format!("{n}")),
            Expr::Ident(n) if ctx.is_raw(n) => {
                if let Some(reg) = ctx.int_loc.get(n) {
                    return Some(reg.clone());
                }
                ctx.locals.get(n).map(|off| format!("[rbp{off}]"))
            }
            _ => None,
        }
    }

    // Signed division by a compile-time constant, no idiv. Power-of-two divisors use
    // a shift (plus a bias so truncation rounds toward zero, not negative infinity);
    // everything else uses a precomputed magic multiply. Mirrors the interpreter so
    // both backends agree bit-for-bit.
    fn const_div(&mut self, d: i64, out: &mut String) {
        if d == 1 {
            return;
        }
        if d == -1 {
            out.push_str("    neg rax\n");
            return;
        }
        let ad = (d as i128).unsigned_abs() as u64;
        if ad.is_power_of_two() {
            let k = ad.trailing_zeros();
            if k == 0 {
                // Dividing by +/-1: the shift is a no-op; sign handled below.
            } else {
                // Add (sign>>(64-k)) before the arithmetic shift so negatives
                // round toward zero to match C/Lumen integer division.
                out.push_str("    mov rcx, rax\n");
                out.push_str("    sar rcx, 63\n");
                let _ = writeln!(out, "    shr rcx, {}", 64 - k);
                out.push_str("    add rax, rcx\n");
                let _ = writeln!(out, "    sar rax, {k}");
            }
            if d < 0 {
                out.push_str("    neg rax\n");
            }
            return;
        }

        let (m, s) = magic_signed(ad);

        // Magic-number division: rax = (n * m) >> (64 + s), reading the high half
        // of the 128-bit imul from rdx. When m is "negative" (top bit set) add n
        // back to correct it, then add the sign bit so the result rounds toward 0.
        out.push_str("    mov rcx, rax\n");
        let _ = writeln!(out, "    movabs rdx, {m}");
        out.push_str("    imul rdx\n");
        out.push_str("    mov rax, rdx\n");

        if m < 0 {
            out.push_str("    add rax, rcx\n");
        }

        if s > 0 {
            let _ = writeln!(out, "    sar rax, {s}");
        }

        out.push_str("    mov rcx, rax\n");
        out.push_str("    shr rcx, 63\n");
        out.push_str("    add rax, rcx\n");

        if d < 0 {
            out.push_str("    neg rax\n");
        }
    }

    fn simple_fop(&self, e: &Expr, ctx: &FnCtx) -> Option<String> {
        match e {
            Expr::Ident(n) if ctx.raw_fval(n) => {
                if let Some(reg) = ctx.float_loc.get(n) {
                    return Some(reg.to_string());
                }
                ctx.locals.get(n).map(|off| format!("[rbp{off}]"))
            }
            _ => None,
        }
    }

    fn fmt_xmm(op: &str) -> String {
        if op.starts_with("xmm") {
            op.to_string()
        } else {
            format!("qword ptr {op}")
        }
    }

    fn eval_raw(&mut self, e: &Expr, ctx: &mut FnCtx, out: &mut String) -> Result<(), String> {
        match e {
            Expr::Int(n) => {
                let _ = writeln!(out, "    mov rax, {n}");
            }
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                let n = crate::cabi::eval_layout_intrinsic(e, &self.cabi, &HashMap::new())
                    .map_err(|err| self.err(err))?
                    .ok_or_else(|| self.err("internal: failed to evaluate layout intrinsic"))?;
                let _ = writeln!(out, "    mov rax, {n}");
            }

            Expr::Ident(n) if ctx.is_raw(n) => {
                if let Some(reg) = ctx.int_loc.get(n) {
                    let _ = writeln!(out, "    mov rax, {reg}");
                } else {
                    let off = *ctx.locals.get(n).ok_or("native: raw ident not in scope")?;
                    let _ = writeln!(out, "    mov rax, [rbp{off}]");
                }
            }
            Expr::Unary {
                op: UnOp::Neg,
                expr,
            } if self.is_kint(expr, ctx) => {
                self.eval_raw(expr, ctx, out)?;
                out.push_str("    neg rax\n");
            }
            Expr::Unary {
                op: UnOp::BitNot,
                expr,
            } if self.is_kint(expr, ctx) => {
                self.eval_raw(expr, ctx, out)?;
                out.push_str("    not rax\n");
            }
            Expr::Binary { op, lhs, rhs }
                if matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor)
                    && self.is_kint(lhs, ctx)
                    && self.is_kint(rhs, ctx) =>
            {
                self.eval_raw(lhs, ctx, out)?;
                let lt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{lt}], rax");
                self.eval_raw(rhs, ctx, out)?;
                let _ = writeln!(out, "    mov rcx, [rbp{lt}]");
                match op {
                    BinOp::BitAnd => out.push_str("    and rax, rcx\n"),
                    BinOp::BitOr => out.push_str("    or rax, rcx\n"),
                    BinOp::BitXor => out.push_str("    xor rax, rcx\n"),
                    _ => unreachable!(),
                }
            }
            Expr::Binary { op, lhs, rhs }
                if matches!(op, BinOp::Shl | BinOp::Shr)
                    && matches!(&**rhs, Expr::Int(k) if *k >= 0)
                    && self.is_kint(lhs, ctx) =>
            {
                self.eval_raw(lhs, ctx, out)?;
                let Expr::Int(k) = &**rhs else {
                    unreachable!()
                };
                let sh = *k;
                if sh >= 64 {
                    if *op == BinOp::Shl {
                        out.push_str("    xor eax, eax\n");
                    } else {
                        out.push_str("    sar rax, 63\n");
                    }
                } else if sh > 0 {
                    let inst = if *op == BinOp::Shl { "shl" } else { "sar" };
                    let _ = writeln!(out, "    {inst} rax, {sh}");
                }
            }

            Expr::Binary { op, lhs, rhs }
                if matches!(
                    op,
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
                ) && self.is_kint(lhs, ctx)
                    && self.is_kint(rhs, ctx) =>
            {
                if matches!(op, BinOp::Div | BinOp::Mod) {
                    if let Expr::Int(d) = &**rhs {
                        let d = *d;
                        if d != 0 {
                            self.eval_raw(lhs, ctx, out)?;
                            if matches!(op, BinOp::Mod) {
                                // n % 2^k by masking, no idiv/imul. Bias by the
                                // sign so the remainder truncates toward zero
                                // (matches interp wrapping_rem). Guard: positive
                                // power-of-two with d-1 in imm32.
                                let ad = (d as i128).unsigned_abs() as u64;
                                if d > 0 && ad.is_power_of_two() && d <= (1i64 << 31) {
                                    let k = ad.trailing_zeros();
                                    let mask = d - 1;
                                    out.push_str("    mov rcx, rax\n");
                                    out.push_str("    sar rcx, 63\n");
                                    let _ = writeln!(out, "    shr rcx, {}", 64 - k);
                                    out.push_str("    add rax, rcx\n");
                                    let _ = writeln!(out, "    and rax, {mask}");
                                    out.push_str("    sub rax, rcx\n");
                                    return Ok(());
                                }
                                let nt = self.temp(ctx);
                                let _ = writeln!(out, "    mov [rbp{nt}], rax");
                                self.const_div(d, out);

                                let _ = writeln!(out, "    movabs rcx, {d}");
                                out.push_str("    imul rax, rcx\n");
                                out.push_str("    mov rcx, rax\n");
                                let _ = writeln!(out, "    mov rax, [rbp{nt}]");
                                out.push_str("    sub rax, rcx\n");
                            } else {
                                self.const_div(d, out);
                            }
                            return Ok(());
                        }
                    }
                }

                if !matches!(op, BinOp::Div | BinOp::Mod) {
                    if let Some(rhs_op) = self.simple_rop(rhs, ctx) {
                        self.eval_raw(lhs, ctx, out)?;

                        let imm32 = match &**rhs {
                            Expr::Int(n) => i32::try_from(*n).ok(),
                            _ => None,
                        };
                        match (op, imm32) {
                            (BinOp::Add, Some(n)) => {
                                let _ = writeln!(out, "    add rax, {n}");
                            }
                            (BinOp::Sub, Some(n)) => {
                                let _ = writeln!(out, "    sub rax, {n}");
                            }
                            (BinOp::Mul, Some(n)) => {
                                let _ = writeln!(out, "    imul rax, rax, {n}");
                            }
                            _ => {
                                let _ = writeln!(out, "    mov rcx, {rhs_op}");
                                match op {
                                    BinOp::Add => out.push_str("    add rax, rcx\n"),
                                    BinOp::Sub => out.push_str("    sub rax, rcx\n"),
                                    BinOp::Mul => out.push_str("    imul rax, rcx\n"),
                                    _ => unreachable!(),
                                }
                            }
                        }
                        return Ok(());
                    }

                    if let Some(lhs_op) = self.simple_rop(lhs, ctx) {
                        self.eval_raw(rhs, ctx, out)?;
                        match op {
                            BinOp::Add => {
                                let _ = writeln!(out, "    mov rcx, {lhs_op}");
                                out.push_str("    add rax, rcx\n");
                            }
                            BinOp::Mul => {
                                let _ = writeln!(out, "    mov rcx, {lhs_op}");
                                out.push_str("    imul rax, rcx\n");
                            }
                            BinOp::Sub => {
                                out.push_str("    mov rcx, rax\n");
                                let _ = writeln!(out, "    mov rax, {lhs_op}");
                                out.push_str("    sub rax, rcx\n");
                            }
                            _ => unreachable!(),
                        }
                        return Ok(());
                    }
                }

                self.eval_raw(lhs, ctx, out)?;
                let lt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{lt}], rax");
                self.eval_raw(rhs, ctx, out)?;
                match op {
                    BinOp::Add => {
                        let _ = writeln!(out, "    mov rcx, [rbp{lt}]");
                        out.push_str("    add rax, rcx\n");
                    }
                    BinOp::Sub => {
                        out.push_str("    mov rcx, rax\n");
                        let _ = writeln!(out, "    mov rax, [rbp{lt}]");
                        out.push_str("    sub rax, rcx\n");
                    }
                    BinOp::Mul => {
                        let _ = writeln!(out, "    mov rcx, [rbp{lt}]");
                        out.push_str("    imul rax, rcx\n");
                    }

                    BinOp::Div | BinOp::Mod => {
                        // Variable divisor: branch on 0 or -1 to runtime so division by
                        // zero errors identically and INT64_MIN / -1 never triggers #DE.
                        let nz = self.new_label("divnz");
                        let slow = self.new_label("divslow");
                        let done = self.new_label("divdone");
                        out.push_str("    test rax, rax\n");
                        let _ = writeln!(out, "    jz {slow}");
                        out.push_str("    cmp rax, -1\n");
                        let _ = writeln!(out, "    jne {nz}");
                        let _ = writeln!(out, "{slow}:");

                        self.emit_box_val(out);
                        out.push_str("    mov rdx, rax\n");
                        let _ = writeln!(out, "    mov rax, [rbp{lt}]");
                        self.emit_box_val(out);
                        out.push_str("    mov rcx, rax\n");
                        let f = Self::op_name(*op);
                        let _ = writeln!(out, "    call {f}");
                        self.emit_unbox_val(out);
                        let _ = writeln!(out, "    jmp {done}");

                        let _ = writeln!(out, "{nz}:");
                        out.push_str("    mov rcx, rax\n");
                        let _ = writeln!(out, "    mov rax, [rbp{lt}]");
                        out.push_str("    cqo\n    idiv rcx\n");
                        if matches!(op, BinOp::Mod) {
                            out.push_str("    mov rax, rdx\n");
                        }
                        let _ = writeln!(out, "{done}:");
                    }
                    _ => unreachable!(),
                }
            }

            Expr::Binary {
                op: BinOp::Pow,
                lhs,
                rhs,
            } if self.is_kint(lhs, ctx)
                && matches!(&**rhs, Expr::Int(e) if (0..=8).contains(e)) =>
            {
                let exp = match &**rhs {
                    Expr::Int(e) => *e,
                    _ => unreachable!(),
                };
                if exp == 0 {
                    out.push_str("    mov rax, 1\n");
                } else {
                    self.eval_raw(lhs, ctx, out)?;
                    let bt = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{bt}], rax");

                    for _ in 1..exp {
                        let _ = writeln!(out, "    mov rcx, [rbp{bt}]");
                        out.push_str("    imul rax, rcx\n");
                    }
                }
            }

            // Int-list unboxed read: bounds-checked inline load + unbox, skipping
            // the lumen_index_get dispatch. Mirror of the float-list movsd path but
            // the element is a NaN-boxed int, so we shl/sar-unbox instead. The slow
            // path (negative/oob index) falls back to the runtime so it raises the
            // same error and stays byte-identical.
            Expr::Index { obj, index }
                if matches!(&**obj, Expr::Ident(n)
                    if self.int_info.is_ilist(&ctx.func_name, n))
                    && self.idx_intish(index, ctx) =>
            {
                self.gen_expr(obj, ctx, out)?;
                let objt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{objt}], rax");

                self.eval_raw(index, ctx, out)?;
                let idxt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{idxt}], rax");

                let slow = self.new_label("ilidx_slow");
                let done = self.new_label("ilidx_done");

                let _ = writeln!(out, "    mov r8, [rbp{objt}]");
                out.push_str("    mov r11, 0xFFFFFFFFFFFF\n    and r8, r11\n");

                let _ = writeln!(out, "    mov r9, [rbp{idxt}]");
                out.push_str("    test r9, r9\n");
                let _ = writeln!(out, "    js {slow}");
                out.push_str("    cmp r9, qword ptr [r8+16]\n");
                let _ = writeln!(out, "    jae {slow}");

                // items pointer at +32; element is a NaN-boxed int -> unbox into rax.
                out.push_str("    mov r8, qword ptr [r8+32]\n");
                out.push_str("    mov rax, qword ptr [r8+r9*8]\n");
                self.emit_unbox_val(out);
                let _ = writeln!(out, "    jmp {done}");

                let _ = writeln!(out, "{slow}:");
                let _ = writeln!(out, "    mov rax, [rbp{idxt}]");
                self.emit_box_val(out);
                out.push_str("    mov rdx, rax\n");
                let _ = writeln!(out, "    mov rcx, [rbp{objt}]");
                out.push_str("    call lumen_index_get\n");
                self.emit_unbox_val(out);
                let _ = writeln!(out, "{done}:");
            }

            Expr::Call { callee, args }
                if matches!(&**callee, Expr::Ident(n)
                    if self.int_info.int_ret.contains(n)) =>
            {
                if let Expr::Ident(n) = &**callee {
                    if self.raw_fns.contains(n)
                        && self
                            .fns
                            .get(n)
                            .is_some_and(|f| f.params.len() == args.len())
                    {
                        self.raw_call(n, args, ctx, out)?;
                        return Ok(());
                    }
                }
                self.gen_expr(e, ctx, out)?;
                self.emit_unbox_val(out);
            }

            _ => {
                self.gen_expr(e, ctx, out)?;
                self.emit_unbox_val(out);
            }
        }
        Ok(())
    }

    fn is_kfloat(&self, e: &Expr, ctx: &FnCtx) -> bool {
        match e {
            Expr::Float(_) => true,
            Expr::Ident(n) => self.int_info.is_fvar(&ctx.func_name, n),
            Expr::Unary {
                op: UnOp::Neg,
                expr,
            } => self.is_kfloat(expr, ctx),
            Expr::Binary { op, lhs, rhs } => {
                matches!(
                    op,
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
                ) && self.is_kfloat(lhs, ctx)
                    && self.is_kfloat(rhs, ctx)
            }
            Expr::Call { callee, args } => match &**callee {
                // gen_call reaches the builtin conversion whenever no local
                // shadows it; it returns a float or raises.
                Expr::Ident(n) if n == "float" => args.len() == 1 && !ctx.locals.contains_key(n),
                Expr::Ident(n) => self.int_info.float_ret.contains(n),
                _ => false,
            },
            // types::FLOAT_MATH functions return a float or raise; the guard is
            // gen_method's test for a module call.
            Expr::Method { obj, name, args } => {
                matches!(&**obj, Expr::Ident(m) if m == "math" && !ctx.locals.contains_key(m))
                    && crate::types::is_float_math(name, args.len())
            }
            // A field whose every write stores a float (types::float_fields).
            Expr::Field { obj, name } => self.int_info.is_float_field_read(obj, name),

            Expr::Index { obj, index } => {
                matches!(&**obj, Expr::Ident(n)
                    if self.int_info.is_flist(&ctx.func_name, n))
                    && self.idx_intish(index, ctx)
            }
            _ => false,
        }
    }

    fn idx_intish(&self, e: &Expr, ctx: &FnCtx) -> bool {
        match e {
            Expr::Int(_) | Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => true,
            Expr::Ident(n) => self.int_info.is_ivar(&ctx.func_name, n) || ctx.is_raw(n),
            Expr::Binary { op, lhs, rhs } => {
                matches!(
                    op,
                    BinOp::Add
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::Div
                        | BinOp::Mod
                        | BinOp::BitAnd
                        | BinOp::BitOr
                        | BinOp::BitXor
                ) && self.idx_intish(lhs, ctx)
                    && self.idx_intish(rhs, ctx)
            }
            _ => false,
        }
    }

    fn eval_rfloat(&mut self, e: &Expr, ctx: &mut FnCtx, out: &mut String) -> Result<(), String> {
        match e {
            Expr::Float(x) => {
                let lbl = self.add_double(x.to_bits());
                let _ = writeln!(out, "    movsd xmm0, qword ptr [rip + {lbl}]");
            }

            Expr::Ident(n) if ctx.raw_fval(n) => {
                if let Some(reg) = ctx.float_loc.get(n) {
                    let _ = writeln!(out, "    movapd xmm0, {reg}");
                } else {
                    let off = *ctx
                        .locals
                        .get(n)
                        .ok_or("native: raw-float ident not in scope")?;
                    let _ = writeln!(out, "    movsd xmm0, qword ptr [rbp{off}]");
                }
            }

            Expr::Unary {
                op: UnOp::Neg,
                expr,
            } if self.is_kfloat(expr, ctx) => {
                self.eval_rfloat(expr, ctx, out)?;
                out.push_str("    movq rax, xmm0\n");
                out.push_str("    mov rcx, 0x8000000000000000\n    xor rax, rcx\n");
                out.push_str("    movq xmm0, rax\n");
            }

            Expr::Binary { op, lhs, rhs }
                if matches!(
                    op,
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod
                ) && self.is_kfloat(lhs, ctx)
                    && self.is_kfloat(rhs, ctx) =>
            {
                if !matches!(op, BinOp::Mod) {
                    if let Some(rhs_op) = self.simple_fop(rhs, ctx) {
                        self.eval_rfloat(lhs, ctx, out)?;
                        let ins = match op {
                            BinOp::Add => "addsd",
                            BinOp::Sub => "subsd",
                            BinOp::Mul => "mulsd",
                            BinOp::Div => "divsd",
                            _ => unreachable!(),
                        };
                        let _ = writeln!(out, "    {} xmm0, {}", ins, Self::fmt_xmm(&rhs_op));
                        return Ok(());
                    }

                    if let Some(lhs_op) = self.simple_fop(lhs, ctx) {
                        match op {
                            BinOp::Add | BinOp::Mul => {
                                self.eval_rfloat(rhs, ctx, out)?;
                                let ins = if matches!(op, BinOp::Add) {
                                    "addsd"
                                } else {
                                    "mulsd"
                                };
                                let _ =
                                    writeln!(out, "    {} xmm0, {}", ins, Self::fmt_xmm(&lhs_op));
                            }
                            BinOp::Sub | BinOp::Div => {
                                self.eval_rfloat(rhs, ctx, out)?;
                                out.push_str("    movapd xmm1, xmm0\n");

                                if lhs_op.starts_with("xmm") {
                                    let _ = writeln!(out, "    movapd xmm0, {lhs_op}");
                                } else {
                                    let _ = writeln!(out, "    movsd xmm0, qword ptr {lhs_op}");
                                }
                                let ins = if matches!(op, BinOp::Sub) {
                                    "subsd"
                                } else {
                                    "divsd"
                                };
                                let _ = writeln!(out, "    {ins} xmm0, xmm1");
                            }
                            _ => unreachable!(),
                        }
                        return Ok(());
                    }
                }

                self.eval_rfloat(lhs, ctx, out)?;
                let lt = self.temp(ctx);
                let _ = writeln!(out, "    movsd qword ptr [rbp{lt}], xmm0");
                self.eval_rfloat(rhs, ctx, out)?;
                out.push_str("    movapd xmm1, xmm0\n");
                let _ = writeln!(out, "    movsd xmm0, qword ptr [rbp{lt}]");
                match op {
                    BinOp::Add => out.push_str("    addsd xmm0, xmm1\n"),
                    BinOp::Sub => out.push_str("    subsd xmm0, xmm1\n"),
                    BinOp::Mul => out.push_str("    mulsd xmm0, xmm1\n"),
                    BinOp::Div => out.push_str("    divsd xmm0, xmm1\n"),
                    BinOp::Mod => {
                        out.push_str("    movapd xmm2, xmm0\n");
                        out.push_str("    divsd xmm0, xmm1\n");
                        out.push_str("    cvttsd2si rax, xmm0\n");
                        out.push_str("    cvtsi2sd xmm0, rax\n");
                        out.push_str("    mulsd xmm0, xmm1\n");
                        out.push_str("    subsd xmm2, xmm0\n");
                        out.push_str("    movapd xmm0, xmm2\n");
                    }
                    _ => unreachable!(),
                }
            }

            Expr::Index { obj, index }
                if matches!(&**obj, Expr::Ident(n)
                    if self.int_info.is_flist(&ctx.func_name, n))
                    && self.idx_intish(index, ctx) =>
            {
                self.gen_expr(obj, ctx, out)?;
                let objt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{objt}], rax");

                self.eval_raw(index, ctx, out)?;
                let idxt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{idxt}], rax");

                let slow = self.new_label("flidx_slow");
                let done = self.new_label("flidx_done");

                let _ = writeln!(out, "    mov r8, [rbp{objt}]");
                out.push_str("    mov r11, 0xFFFFFFFFFFFF\n    and r8, r11\n");

                let _ = writeln!(out, "    mov r9, [rbp{idxt}]");
                out.push_str("    test r9, r9\n");
                let _ = writeln!(out, "    js {slow}");
                out.push_str("    cmp r9, qword ptr [r8+16]\n");
                let _ = writeln!(out, "    jae {slow}");

                out.push_str("    mov r8, qword ptr [r8+32]\n");
                out.push_str("    movsd xmm0, qword ptr [r8+r9*8]\n");
                let _ = writeln!(out, "    jmp {done}");

                let _ = writeln!(out, "{slow}:");
                let _ = writeln!(out, "    mov rax, [rbp{idxt}]");
                self.emit_box_val(out);
                out.push_str("    mov rdx, rax\n");
                let _ = writeln!(out, "    mov rcx, [rbp{objt}]");
                out.push_str("    call lumen_index_get\n");
                out.push_str("    movq xmm0, rax\n");
                let _ = writeln!(out, "{done}:");
            }

            Expr::Call { callee, .. }
                if matches!(&**callee, Expr::Ident(n)
                    if self.int_info.float_ret.contains(n)) =>
            {
                self.gen_expr(e, ctx, out)?;
                out.push_str("    movq xmm0, rax\n");
            }

            // sqrt, min and max of proven floats in one instruction. minsd and
            // maxsd return the second operand unless the first compares less
            // (greater), which is the runtime's `x < y ? x : y`, NaN included.
            Expr::Method { obj, name, args }
                if matches!(&**obj, Expr::Ident(m) if m == "math")
                    && self.is_kfloat(e, ctx)
                    && matches!((name.as_str(), args.len()), ("sqrt", 1) | ("min", 2) | ("max", 2))
                    && args.iter().all(|a| self.is_kfloat(a, ctx)) =>
            {
                if name == "sqrt" {
                    self.eval_rfloat(&args[0], ctx, out)?;
                    out.push_str("    sqrtsd xmm0, xmm0\n");
                } else {
                    self.eval_rfloat(&args[0], ctx, out)?;
                    let lt = self.temp(ctx);
                    let _ = writeln!(out, "    movsd qword ptr [rbp{lt}], xmm0");
                    self.eval_rfloat(&args[1], ctx, out)?;
                    out.push_str("    movapd xmm1, xmm0\n");
                    let _ = writeln!(out, "    movsd xmm0, qword ptr [rbp{lt}]");
                    let ins = if name == "min" { "minsd" } else { "maxsd" };
                    let _ = writeln!(out, "    {ins} xmm0, xmm1");
                }
            }

            _ => {
                self.gen_expr(e, ctx, out)?;
                out.push_str("    movq xmm0, rax\n");
            }
        }
        Ok(())
    }

    fn op_name(op: BinOp) -> &'static str {
        match op {
            BinOp::Add => "lumen_add",
            BinOp::Sub => "lumen_sub",
            BinOp::Mul => "lumen_mul",
            BinOp::MatMul => "lumen_matmul",
            BinOp::Pow => "lumen_pow",
            BinOp::Div => "lumen_div",
            BinOp::FloorDiv => "lumen_floordiv",
            BinOp::Mod => "lumen_mod",
            BinOp::BitAnd => "lumen_bitand",
            BinOp::BitOr => "lumen_bitor",
            BinOp::BitXor => "lumen_bitxor",
            BinOp::Shl => "lumen_shl",
            BinOp::Shr => "lumen_shr",
            BinOp::Eq => "lumen_eq",
            BinOp::Ne => "lumen_ne",
            BinOp::Lt => "lumen_lt",
            BinOp::Le => "lumen_le",
            BinOp::Gt => "lumen_gt",
            BinOp::Ge => "lumen_ge",
            BinOp::In => "lumen_in",
            BinOp::NotIn => "lumen_not_in",
            BinOp::And | BinOp::Or | BinOp::Coalesce => unreachable!(),
        }
    }

    fn gen_fstring(
        &mut self,
        parts: &[FStrPart],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        if parts.is_empty() {
            out.push_str(
                "    lea rcx, [rip + .empty_str]\n    mov rdx, 0\n    call lumen_str_new_len\n",
            );
            self.want_empty();
            return Ok(());
        }
        // Reserve one contiguous stack array for all pieces. Slots are GC-
        // visible and live until the single concat call; this replaces the
        // O(n^2) chain of binary concatenations (LB-15).
        let n = parts.len();
        ctx.stack_size += 8 * n as i32;
        let base = -ctx.stack_size;
        for (i, p) in parts.iter().enumerate() {
            match p {
                FStrPart::Lit(l) => self.emit_str_lit(l, out),
                FStrPart::Expr(e) => {
                    self.gen_expr(e, ctx, out)?;
                    out.push_str("    mov rcx, rax\n    call lumen_to_str\n");
                }
            }
            let slot = base + 8 * i as i32;
            let _ = writeln!(out, "    mov [rbp{slot}], rax");
        }
        let _ = writeln!(out, "    lea rcx, [rbp{base}]");
        let _ = writeln!(out, "    mov rdx, {n}");
        out.push_str("    call lumen_str_concat_n\n");
        Ok(())
    }

    fn want_empty(&mut self) {
        if !self.field_tables.contains(".empty_str:") {
            self.field_tables.push_str(".empty_str: .asciz \"\"\n");
        }
    }

    fn dyn_plans(&self, name: &str, nargs: usize, candidates: &[String]) -> Vec<DynPlan> {
        candidates
            .iter()
            .map(|s| {
                self.methods
                    .get(&(s.clone(), name.to_string()))
                    .and_then(|m| crate::dispatch::plan_method_call(m, nargs))
                    .unwrap_or(DynPlan::ArityError)
            })
            .collect()
    }

    fn dyn_eligible(&self, name: &str, nargs: usize, candidates: &[String]) -> bool {
        crate::dispatch::dyn_candidates_eligible(
            &self.methods,
            name,
            nargs,
            candidates,
        )
    }

    /// Emit a constant LumenDynTable in `.rdata`. Layout must match the C struct
    /// in lumen_rt.c: int n; const char *method; names; arities; argcs; fns.
    fn dyn_table(&mut self, name: &str, candidates: &[String], nargs: usize) -> String {
        let idx = self.dyn_count;
        self.dyn_count += 1;
        let mstr = self.add_string(name);
        let mut names = Vec::new();
        let mut arities = Vec::new();
        let mut argcs = Vec::new();
        let mut fns = Vec::new();
        for s in candidates {
            names.push(self.add_string(s));
            let method = self.methods.get(&(s.clone(), name.to_string()));
            let arity = method
                .map(|m| m.params.len().saturating_sub(1))
                .unwrap_or(0);
            arities.push(arity);
            let argc = match method.and_then(|m| crate::dispatch::plan_method_call(m, nargs)) {
                Some(DynPlan::Defaults(pad)) => (nargs + pad.len()) as i32,
                Some(DynPlan::Exact) => nargs as i32,
                _ => -1,
            };
            argcs.push(argc);
            fns.push(Self::methodsym(s, name));
        }
        let n = candidates.len();
        let _ = writeln!(self.dyn_tables, "\n    .section .rdata\n    .align 8");
        let _ = writeln!(self.dyn_tables, ".dyn.names{idx}:");
        for s in &names {
            let _ = writeln!(self.dyn_tables, "    .quad {s}");
        }
        let _ = writeln!(self.dyn_tables, "    .align 4\n.dyn.arities{idx}:");
        for a in &arities {
            let _ = writeln!(self.dyn_tables, "    .long {a}");
        }
        let _ = writeln!(self.dyn_tables, "    .align 4\n.dyn.argcs{idx}:");
        for a in &argcs {
            let _ = writeln!(self.dyn_tables, "    .long {a}");
        }
        let _ = writeln!(self.dyn_tables, "    .align 8\n.dyn.fns{idx}:");
        for f in &fns {
            let _ = writeln!(self.dyn_tables, "    .quad {f}");
        }
        let _ = writeln!(self.dyn_tables, "    .align 8\n.dyn.tbl{idx}:");
        let _ = writeln!(self.dyn_tables, "    .long {n}\n    .long 0");
        let _ = writeln!(self.dyn_tables, "    .quad {mstr}");
        let _ = writeln!(self.dyn_tables, "    .quad .dyn.names{idx}");
        let _ = writeln!(self.dyn_tables, "    .quad .dyn.arities{idx}");
        let _ = writeln!(self.dyn_tables, "    .quad .dyn.argcs{idx}");
        let _ = writeln!(self.dyn_tables, "    .quad .dyn.fns{idx}");
        format!(".dyn.tbl{idx}")
    }

    fn gen_dyn_method(
        &mut self,
        obj: &Expr,
        name: &str,
        args: &[Expr],
        candidates: &[String],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        // Receiver first, then arguments (interpreter evaluation order).
        self.gen_expr(obj, ctx, out)?;
        let recv = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{recv}], rax");
        let mut argslots = Vec::new();
        for a in args {
            self.gen_expr(a, ctx, out)?;
            let t = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{t}], rax");
            argslots.push(t);
        }
        let n = args.len();
        let plans = self.dyn_plans(name, n, candidates);
        let table = self.dyn_table(name, candidates, n);
        let tslot = self.temp(ctx);
        let _ = writeln!(out, "    lea rax, [rip + {table}]");
        let _ = writeln!(out, "    mov [rbp{tslot}], rax");
        let fslot = self.temp(ctx);
        match crate::dispatch::dyn_builtin(name, n) {
            Some(sym) => {
                let _ = writeln!(out, "    lea rax, [rip + {sym}]");
            }
            None => out.push_str("    xor eax, eax\n"),
        }
        let _ = writeln!(out, "    mov [rbp{fslot}], rax");

        // Fixed-arity helpers are cheaper for the common 0-3 argument call.
        if n <= 3 && plans.iter().all(|p| matches!(p, DynPlan::Exact)) {
            let mut slots = vec![recv, tslot, fslot];
            slots.extend(argslots);
            let sym = format!("lumen_dyn{n}");
            self.win64_call(&sym, &slots, out);
            return Ok(());
        }

        // Vector ABI: also used when a candidate needs literal default padding.
        let bi_base = if n == 0 {
            None
        } else {
            let base = self.temp_array(ctx, n);
            for (i, sl) in argslots.iter().enumerate() {
                let off = base + 8 * i as i32;
                let _ = writeln!(out, "    mov rax, [rbp{sl}]");
                let _ = writeln!(out, "    mov [rbp{off}], rax");
            }
            Some(base)
        };

        let mut user_bases = Vec::new();
        for plan in &plans {
            match plan {
                DynPlan::Exact => user_bases.push(bi_base),
                DynPlan::ArityError => user_bases.push(None),
                DynPlan::Defaults(pad) => {
                    let need = n + pad.len();
                    let base = self.temp_array(ctx, need);
                    for (i, sl) in argslots.iter().enumerate() {
                        let off = base + 8 * i as i32;
                        let _ = writeln!(out, "    mov rax, [rbp{sl}]");
                        let _ = writeln!(out, "    mov [rbp{off}], rax");
                    }
                    for (k, d) in pad.iter().enumerate() {
                        self.gen_expr(d, ctx, out)?;
                        let off = base + 8 * (n + k) as i32;
                        let _ = writeln!(out, "    mov [rbp{off}], rax");
                    }
                    user_bases.push(Some(base));
                }
            }
        }

        let ups = self.temp_array(ctx, candidates.len());
        for (i, base) in user_bases.iter().enumerate() {
            match base {
                Some(off) => {
                    let _ = writeln!(out, "    lea rax, [rbp{off}]");
                }
                None => out.push_str("    xor eax, eax\n"),
            }
            let _ = writeln!(out, "    mov [rbp{}], rax", ups + 8 * i as i32);
        }

        let bislot = self.temp(ctx);
        match bi_base {
            Some(off) => {
                let _ = writeln!(out, "    lea rax, [rbp{off}]");
            }
            None => out.push_str("    xor eax, eax\n"),
        }
        let _ = writeln!(out, "    mov [rbp{bislot}], rax");
        let upslot = self.temp(ctx);
        let _ = writeln!(out, "    lea rax, [rbp{ups}]");
        let _ = writeln!(out, "    mov [rbp{upslot}], rax");
        let nslot = self.temp(ctx);
        let _ = writeln!(out, "    mov rax, {n}");
        let _ = writeln!(out, "    mov [rbp{nslot}], rax");
        self.win64_call(
            "lumen_dynv",
            &[recv, tslot, fslot, nslot, bislot, upslot],
            out,
        );
        Ok(())
    }

    fn gen_method(
        &mut self,
        obj: &Expr,
        name: &str,
        args: &[Expr],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        if let Expr::Ident(m) = obj {
            if crate::builtins::is_module(m) && !ctx.locals.contains_key(m) {
                let bf = crate::builtins::lookup(m, name)
                    .ok_or_else(|| crate::builtins::unknown_module_fn(m, name))?;
                if !crate::builtins::accepts_arity(m, name, bf.arity, args.len()) {
                    self.check_arity(&format!("{m}.{name}"), args.len(), bf.arity as usize)?;
                }
                let builtin_symbol = if m == "cffi" && name == "callback" && args.len() == 2 {
                    "lumen_cb_register_typed"
                } else { bf.symbol };

                let mut slots = Vec::with_capacity(args.len());
                for a in args {
                    self.gen_expr(a, ctx, out)?;
                    let t = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{t}], rax");
                    slots.push(t);
                }
                let gp = ["rcx", "rdx", "r8", "r9"];
                let stack_args = slots.len().saturating_sub(4);
                if stack_args > 0 {
                    let bytes = (32 + stack_args * 8 + 15) & !15;
                    let _ = writeln!(out, "    sub rsp, {bytes}");
                    for (i, sl) in slots.iter().enumerate().skip(4) {
                        let off = 32 + (i - 4) * 8;
                        let _ = writeln!(out, "    mov rax, [rbp{sl}]");
                        let _ = writeln!(out, "    mov [rsp+{off}], rax");
                    }
                    for (i, sl) in slots.iter().enumerate().take(4) {
                        let _ = writeln!(out, "    mov {}, [rbp{}]", gp[i], sl);
                    }
                    let _ = writeln!(out, "    call {}", builtin_symbol);
                    let _ = writeln!(out, "    add rsp, {bytes}");
                } else {
                    for (i, sl) in slots.iter().enumerate() {
                        let _ = writeln!(out, "    mov {}, [rbp{}]", gp[i], sl);
                    }
                    let _ = writeln!(out, "    call {}", builtin_symbol);
                }
                return Ok(());
            }
        }
        // Resolve user methods before builtins, using the same receiver-kind
        // rules as the interpreter and LLVM backend. A struct's `len`/`get`/
        // `push` must not be hijacked by a builtin (LB-03). If the receiver is
        // unproven but user candidates exist, dispatch on the runtime tag
        // (P3-02 Stage B) instead of choosing statically.
        let (recv_kind, candidates) = {
            let r = crate::dispatch::Resolver::new(&self.methods, &self.structs, &self.fns);
            (r.infer(obj, &ctx.local_kinds), r.user_candidates(name))
        };
        if recv_kind.is_none()
            && !candidates.is_empty()
            && args.len() <= crate::dispatch::DYN_MAX_ARGS
            && self.dyn_eligible(name, args.len(), &candidates)
        {
            return self.gen_dyn_method(obj, name, args, &candidates, ctx, out);
        }
        let user_sname = crate::dispatch::Resolver::new(&self.methods, &self.structs, &self.fns)
            .resolve(obj, name, args.len(), &ctx.local_kinds)?;
        if let Some(sn) = user_sname {
            let method = self
                .methods
                .get(&(sn.clone(), name.to_string()))
                .ok_or_else(|| self.err(format!("unknown method '{name}'")))?;
            let call_args = crate::dispatch::pad_method_args(method, args)?;
            self.check_arity(name, call_args.len() + 1, method.params.len())?;
            let sym = Self::methodsym(&sn, name);
            self.gen_expr(obj, ctx, out)?;
            let recv = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{recv}], rax");
            let mut slots = vec![recv];
            for a in &call_args {
                self.gen_expr(a, ctx, out)?;
                let t = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{t}], rax");
                slots.push(t);
            }
            self.win64_call(&sym, &slots, out);
            return Ok(());
        }
        // Runtime list methods (P3-03): legal on any list value, not only a
        // syntactically list-like receiver.
        if (name == "map" || name == "filter") && args.len() == 1 {
            self.gen_expr(obj, ctx, out)?;
            let r = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{r}], rax");
            self.gen_expr(&args[0], ctx, out)?;
            out.push_str("    mov rdx, rax\n");
            let rt = if name == "map" {
                "lumen_list_map"
            } else {
                "lumen_list_filter"
            };
            let _ = writeln!(out, "    mov rcx, [rbp{r}]");
            let _ = writeln!(out, "    call {rt}");
            return Ok(());
        }
        if name == "len" && args.is_empty() {
            self.gen_expr(obj, ctx, out)?;
            out.push_str(
                "    mov rcx, rax\n    call lumen_len\n    mov rcx, rax\n    call lumen_from_int\n",
            );
            return Ok(());
        }
        if name == "len" {
            return Err(self.err("method 'len' expects 0 argument(s)"));
        }
        if name == "push" {
            self.gen_expr(obj, ctx, out)?;
            let o = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{o}], rax");
            for a in args {
                self.gen_expr(a, ctx, out)?;
                let _ = writeln!(
                    out,
                    "    mov rdx, rax\n    mov rcx, [rbp{o}]\n    call lumen_list_push"
                );
            }
            out.push_str("    call lumen_nil\n");
            return Ok(());
        }

        if name == "reverse" || name == "sort" {
            self.check_arity(name, args.len(), 0)?;
            let rt = if name == "reverse" {
                "lumen_list_reverse"
            } else {
                "lumen_list_sort"
            };
            self.gen_expr(obj, ctx, out)?;
            out.push_str("    mov rcx, rax\n");
            let _ = writeln!(out, "    call {rt}");
            out.push_str("    call lumen_nil\n");
            return Ok(());
        }
        let arg1_method: Option<&str> = match name {
            "upper" => Some("lumen_str_upper"),
            "lower" => Some("lumen_str_lower"),
            "capitalize" => Some("lumen_str_capitalize"),
            "swapcase" => Some("lumen_str_swapcase"),
            "trim" => Some("lumen_str_trim"),
            "title" => Some("lumen_str_title"),
            "lstrip" => Some("lumen_str_lstrip"),
            "rstrip" => Some("lumen_str_rstrip"),
            "pop" => Some("lumen_list_pop"),
            "enumerate" => Some("lumen_list_enumerate"),
            "copy" => Some("lumen_list_copy"),
            "clear" => Some("lumen_list_clear"),
            "keys" => Some("lumen_map_keys"),
            "values" => Some("lumen_map_values"),
            "items" => Some("lumen_map_items"),
            _ => None,
        };
        if let Some(rt) = arg1_method {
            self.check_arity(name, args.len(), 0)?;
            self.gen_expr(obj, ctx, out)?;
            out.push_str("    mov rcx, rax\n");
            let _ = writeln!(out, "    call {rt}");
            return Ok(());
        }

        if name == "get" {
            if !(1..=2).contains(&args.len()) {
                return Err(self.err(format!(
                    "method 'get' expects 1 or 2 argument(s), got {}",
                    args.len()
                )));
            }
            self.gen_expr(obj, ctx, out)?;
            let r = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{r}], rax");
            self.gen_expr(&args[0], ctx, out)?;
            let k = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{k}], rax");
            if args.len() > 1 {
                self.gen_expr(&args[1], ctx, out)?;
                let _ = writeln!(out, "    mov r8, rax");
                let _ = writeln!(out, "    mov rdx, [rbp{k}]");
                let _ = writeln!(out, "    mov rcx, [rbp{r}]");
                out.push_str("    call lumen_map_get_or\n");
            } else {
                let _ = writeln!(out, "    mov rdx, [rbp{k}]");
                let _ = writeln!(out, "    mov rcx, [rbp{r}]");
                out.push_str("    call lumen_map_get\n");
            }
            return Ok(());
        }

        let arg2_method: Option<&str> = match name {
            "split" => Some("lumen_str_split"),
            "contains" => Some("lumen_contains"),
            "starts_with" => Some("lumen_str_starts_with"),
            "ends_with" => Some("lumen_str_ends_with"),
            "find" => Some("lumen_str_find"),
            "rfind" => Some("lumen_str_rfind"),
            "ljust" => Some("lumen_str_ljust"),
            "rjust" => Some("lumen_str_rjust"),
            "center" => Some("lumen_str_center"),
            "zfill" => Some("lumen_str_zfill"),
            "replace" => Some("lumen_str_replace"),
            "repeat" => Some("lumen_str_repeat"),
            "join" => Some("lumen_join"),
            "has" => Some("lumen_map_has"),
            "remove" => Some("lumen_map_remove"),
            "insert" => Some("lumen_list_insert"),
            "index" => Some("lumen_list_index"),
            "count" => Some("lumen_list_count"),
            "reduce" => Some("lumen_list_reduce"),
            "flat_map" => Some("lumen_list_flat_map"),
            "any" => Some("lumen_list_any"),
            "all" => Some("lumen_list_all"),
            "sort_by" => Some("lumen_list_sort_by"),
            "chunk" => Some("lumen_list_chunk"),
            "group_by" => Some("lumen_list_group_by"),
            "zip" => Some("lumen_list_zip"),
            "extend" => Some("lumen_list_extend"),
            _ => None,
        };
        let arg2_method = match arg2_method {
            Some(_) if name == "find" && args.len() == 2 => Some("lumen_str_find_from"),
            Some(rt) if matches!(name, "insert" | "replace" | "reduce") && args.len() == 2 => {
                Some(rt)
            }
            Some(rt) if !matches!(name, "insert" | "replace" | "reduce") && args.len() == 1 => {
                Some(rt)
            }
            _ => None,
        };
        if let Some(rt) = arg2_method {
            self.gen_expr(obj, ctx, out)?;
            let r = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{r}], rax");
            if name == "insert" {
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_to_int\n");
                let idx = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{idx}], rax");
                self.gen_expr(&args[1], ctx, out)?;
                let v = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{v}], rax");
                let _ = writeln!(out, "    mov rcx, [rbp{r}]");
                let _ = writeln!(out, "    mov rdx, [rbp{idx}]");
                let _ = writeln!(out, "    mov r8, [rbp{v}]");
                out.push_str("    call lumen_list_insert\n    call lumen_nil\n");
                return Ok(());
            }
            if name == "replace" || name == "reduce" || name == "find" && args.len() == 2 {
                self.gen_expr(&args[0], ctx, out)?;
                let a0 = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{a0}], rax");
                self.gen_expr(&args[1], ctx, out)?;
                let a1 = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{a1}], rax");
                let _ = writeln!(out, "    mov rcx, [rbp{r}]");
                let _ = writeln!(out, "    mov rdx, [rbp{a0}]");
                let _ = writeln!(out, "    mov r8, [rbp{a1}]");
                let _ = writeln!(out, "    call {rt}");
                return Ok(());
            }
            self.gen_expr(&args[0], ctx, out)?;
            out.push_str("    mov rdx, rax\n");
            let _ = writeln!(out, "    mov rcx, [rbp{r}]");
            let _ = writeln!(out, "    call {rt}");
            return Ok(());
        }

        Err(self.err(format!(
            "cannot resolve method '{name}' - no method or builtin with that name applies here"
        )))
    }

    fn gen_call(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let name = match callee {
            Expr::Ident(n) => n.clone(),

            other => return self.gen_icall(other, args, ctx, out),
        };

        if ctx.locals.contains_key(&name) {
            return self.gen_icall(callee, args, ctx, out);
        }

        match name.as_str() {
            "print" => {
                if args.is_empty() {
                    // print() -> blank line.
                    out.push_str("    call lumen_print_nl\n    call lumen_nil\n");
                    return Ok(());
                }
                if args.len() == 1 {
                    self.gen_expr(&args[0], ctx, out)?;
                    out.push_str("    mov rcx, rax\n    call lumen_print\n    call lumen_nil\n");
                    return Ok(());
                }
                // N args: each value, space-separated, then one newline
                // matches the interpreter's parts.join(" ") + newline.
                // Evaluate every argument before writing any: an argument
                // that raises must not leave the earlier ones printed.
                let mut slots = Vec::with_capacity(args.len());
                for a in args {
                    self.gen_expr(a, ctx, out)?;
                    let r = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{r}], rax");
                    slots.push(r);
                }
                for (i, r) in slots.iter().enumerate() {
                    if i > 0 {
                        out.push_str("    call lumen_print_space\n");
                    }
                    let _ = writeln!(out, "    mov rcx, [rbp{r}]\n    call lumen_print_part");
                }
                out.push_str("    call lumen_print_nl\n    call lumen_nil\n");
                return Ok(());
            }
            "len" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_len\n    mov rcx, rax\n    call lumen_from_int\n");
                return Ok(());
            }
            "str" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_to_str\n");
                return Ok(());
            }
            "int" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_to_int_val\n");
                return Ok(());
            }
            "float" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_to_float_val\n");
                return Ok(());
            }

            "sum" | "min" | "max" | "abs" | "round" | "type" | "ord" | "chr" | "is_digit"
            | "is_alpha" | "is_space" | "likely" | "unlikely" => {
                self.check_arity(&name, args.len(), 1)?;
                let rt = match name.as_str() {
                    "sum" => "lumen_sum",
                    "min" => "lumen_min",
                    "max" => "lumen_max",
                    "abs" => "lumen_abs",
                    "round" => "lumen_round",
                    "type" => "lumen_type",
                    "ord" => "lumen_ord",
                    "chr" => "lumen_chr",
                    "is_digit" => "lumen_is_digit",
                    "is_alpha" => "lumen_is_alpha",
                    "is_space" => "lumen_is_space",
                    "likely" => "lumen_likely",
                    "unlikely" => "lumen_unlikely",
                    _ => unreachable!(),
                };
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n");
                let _ = writeln!(out, "    call {rt}");
                return Ok(());
            }

            "input" => {
                if args.len() > 1 {
                    return Err(self.err("function 'input' expects 0 or 1 argument(s)"));
                }
                if let Some(a) = args.first() {
                    self.gen_expr(a, ctx, out)?;
                    out.push_str("    mov rcx, rax\n");
                } else {
                    out.push_str("    call lumen_nil\n    mov rcx, rax\n");
                }
                out.push_str("    call lumen_input\n");
                return Ok(());
            }
            "assert" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_assert\n    call lumen_nil\n");
                return Ok(());
            }
            "handle_get" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_handle_get\n");
                return Ok(());
            }
            "handle_release" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_handle_release_val\n");
                return Ok(());
            }

            "drop" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_release\n    call lumen_nil\n");
                return Ok(());
            }

            "range" => {
                if args.len() == 1 {
                    return self.gen_rangelist(&Expr::Int(0), &args[0], ctx, out);
                } else if args.len() == 2 {
                    return self.gen_rangelist(&args[0], &args[1], ctx, out);
                } else if args.len() == 3 {
                    self.gen_expr(&args[0], ctx, out)?;
                    let t0 = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{t0}], rax");
                    self.gen_expr(&args[1], ctx, out)?;
                    let t1 = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{t1}], rax");
                    self.gen_expr(&args[2], ctx, out)?;
                    let t2 = self.temp(ctx);
                    let _ = writeln!(out, "    mov [rbp{t2}], rax");
                    self.win64_call("lumen_range_step", &[t0, t1, t2], out);
                    return Ok(());
                }
                return Err("range() takes 1, 2, or 3 args".into());
            }
            "enumerate" => {
                self.check_arity(&name, args.len(), 1)?;
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n    call lumen_list_enumerate\n");
                return Ok(());
            }
            "zip" => {
                self.check_arity(&name, args.len(), 2)?;
                self.gen_expr(&args[0], ctx, out)?;
                let t0 = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{t0}], rax");
                self.gen_expr(&args[1], ctx, out)?;
                let _ = writeln!(
                    out,
                    "    mov rdx, rax\n    mov rcx, [rbp{t0}]\n    call lumen_list_zip"
                );
                return Ok(());
            }
            _ => {}
        }

        if self.structs.contains_key(&name) {
            return self.gen_struct(&name, &pos_named(&name, args, &self.structs)?, ctx, out);
        }

        if let Some(ef) = self.externs.get(&name).cloned() {
            return self.gen_ffi(&name, &ef, args, ctx, out);
        }

        if self.fns.contains_key(&name) {
            let f = self.fns.get(&name).expect("function checked above");
            self.check_arity(&name, args.len(), f.params.len())?;
            if args.len() == 1 {
                self.gen_expr(&args[0], ctx, out)?;
                out.push_str("    mov rcx, rax\n");
                let _ = writeln!(out, "    call {}", Self::fnsym(&name));
                return Ok(());
            }
            let mut slots = Vec::new();
            for a in args {
                self.gen_expr(a, ctx, out)?;
                let t = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{t}], rax");
                slots.push(t);
            }
            self.win64_call(&Self::fnsym(&name), &slots, out);
            return Ok(());
        }
        Err(self.err(format!(
            "undefined function '{name}' - no such function, method, or builtin"
        )))
    }

    fn gen_icall(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        if args.len() > 12 {
            return Err("native: indirect call supports up to 12 explicit args".into());
        }

        self.gen_expr(callee, ctx, out)?;
        let fslot = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{fslot}], rax");
        let mut slots = Vec::new();
        for a in args {
            self.gen_expr(a, ctx, out)?;
            let t = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{t}], rax");
            slots.push(t);
        }

        if slots.len() <= 4 {
            let _ = writeln!(out, "    mov rcx, [rbp{fslot}]");
            if slots.len() < 4 {
                let regs = ["rdx", "r8", "r9"];
                for (i, s) in slots.iter().enumerate() {
                    let _ = writeln!(out, "    mov {}, [rbp{}]", regs[i], s);
                }
            } else {
                // lumen_call4 receives the closure in rcx, three values in rdx/r8/r9,
                // and its fourth value in the first stack argument slot.
                out.push_str("    sub rsp, 48\n");
                let _ = writeln!(out, "    mov rdx, [rbp{}]", slots[0]);
                let _ = writeln!(out, "    mov r8, [rbp{}]", slots[1]);
                let _ = writeln!(out, "    mov r9, [rbp{}]", slots[2]);
                let _ = writeln!(out, "    mov rax, [rbp{}]", slots[3]);
                out.push_str("    mov [rsp+32], rax\n");
            }
            let _ = writeln!(out, "    call lumen_call{}", slots.len());
            if slots.len() == 4 {
                out.push_str("    add rsp, 48\n");
            }
        } else {
            let n = slots.len();
            let total = (32 + n * 8).div_ceil(16) * 16;
            let _ = writeln!(out, "    sub rsp, {total}");
            for (i, s) in slots.iter().enumerate() {
                let _ = writeln!(out, "    mov rax, [rbp{s}]");
                let _ = writeln!(out, "    mov [rsp+{}], rax", 32 + i * 8);
            }
            let _ = writeln!(out, "    mov rcx, [rbp{fslot}]");
            out.push_str("    lea rdx, [rsp+32]\n");
            let _ = writeln!(out, "    mov r8, {n}");
            out.push_str("    call lumen_call_argv\n");
            let _ = writeln!(out, "    add rsp, {total}");
        }
        Ok(())
    }

    fn win64_call(&self, sym: &str, slots: &[i32], out: &mut String) {
        let regs = ["rcx", "rdx", "r8", "r9"];
        let n = slots.len();
        if n <= 4 {
            for (i, sl) in slots.iter().enumerate() {
                let _ = writeln!(out, "    mov {}, [rbp{}]", regs[i], sl);
            }
            let _ = writeln!(out, "    call {sym}");
            return;
        }

        let stack_args = n - 4;
        // Beyond 4 args, Win64 passes them on the stack above the 32-byte shadow
        // space. Pad the reservation to keep rsp 16-aligned at the call.
        let mut bytes = 32 + stack_args * 8;
        if bytes % 16 != 0 {
            bytes += 8;
        }
        let _ = writeln!(out, "    sub rsp, {bytes}");

        #[allow(clippy::needless_range_loop)]
        for i in 4..n {
            let dst = 32 + (i - 4) * 8;
            let _ = writeln!(out, "    mov rax, [rbp{}]", slots[i]);
            let _ = writeln!(out, "    mov [rsp+{dst}], rax");
        }

        for i in 0..4 {
            let _ = writeln!(out, "    mov {}, [rbp{}]", regs[i], slots[i]);
        }
        let _ = writeln!(out, "    call {sym}");
        let _ = writeln!(out, "    add rsp, {bytes}");
    }

    fn raw_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let regs = ["rcx", "rdx", "r8", "r9"];

        if args.len() == 1 {
            self.eval_raw(&args[0], ctx, out)?;
            out.push_str("    mov rcx, rax\n");
            let _ = writeln!(out, "    call {}", Self::fnsym_raw(name));
            return Ok(());
        }
        let mut slots = Vec::with_capacity(args.len());
        for a in args {
            self.eval_raw(a, ctx, out)?;
            let t = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{t}], rax");
            slots.push(t);
        }
        let sym = Self::fnsym_raw(name);
        let n = slots.len();
        if n <= 4 {
            for (i, sl) in slots.iter().enumerate() {
                let _ = writeln!(out, "    mov {}, [rbp{}]", regs[i], sl);
            }
            let _ = writeln!(out, "    call {sym}");
            return Ok(());
        }
        let stack_args = n - 4;
        let mut bytes = 32 + stack_args * 8;
        if bytes % 16 != 0 {
            bytes += 8;
        }
        let _ = writeln!(out, "    sub rsp, {bytes}");
        #[allow(clippy::needless_range_loop)]
        for i in 4..n {
            let dst = 32 + (i - 4) * 8;
            let _ = writeln!(out, "    mov rax, [rbp{}]", slots[i]);
            let _ = writeln!(out, "    mov [rsp+{dst}], rax");
        }
        for i in 0..4 {
            let _ = writeln!(out, "    mov {}, [rbp{}]", regs[i], slots[i]);
        }
        let _ = writeln!(out, "    call {sym}");
        let _ = writeln!(out, "    add rsp, {bytes}");
        Ok(())
    }

    fn mir_allint(mir: &crate::mir::MirFn) -> bool {
        use crate::mir::Inst;
        if mir.ret_float || mir.param_float.iter().any(|&f| f) {
            return false;
        }
        for b in &mir.blocks {
            for i in &b.insts {
                match i {
                    Inst::Bin { op, .. } if op.is_float() => return false,
                    Inst::Un {
                        op: crate::mir::UnKind::FNeg,
                        ..
                    } => return false,
                    Inst::Call { is_float, .. } if *is_float => return false,
                    crate::mir::Inst::Move { src, .. } => {
                        if matches!(src, crate::mir::Val::FloatConst(_)) {
                            return false;
                        }
                    }
                    crate::mir::Inst::Phi { srcs, .. }
                        if srcs
                            .iter()
                            .any(|(_, v)| matches!(v, crate::mir::Val::FloatConst(_))) =>
                    {
                        return false;
                    }
                    _ => {}
                }
            }
        }
        true
    }

    fn gen_mirbody(
        &mut self,
        mir: &crate::mir::MirFn,
        ra: &crate::mir::RegAlloc,
        f: &FnDef,
        ctx: &mut FnCtx,
    ) -> Result<String, String> {
        use crate::mir::{Inst, UnKind};
        use std::collections::HashMap;

        let mut vslot: HashMap<u32, i32> = HashMap::new();

        let mut pslot: HashMap<u32, i32> = HashMap::new();
        for (i, p) in f.params.iter().enumerate() {
            let off = *ctx
                .locals
                .get(&p.name)
                .ok_or_else(|| format!("mir: param {} has no slot", p.name))?;
            pslot.insert(i as u32, off);
        }

        let mut blabel: HashMap<u32, String> = HashMap::new();
        for b in &mir.blocks {
            blabel.insert(b.id, self.new_label("mb"));
        }

        fn store_dst(
            ra: &crate::mir::RegAlloc,
            vslot: &mut HashMap<u32, i32>,
            ctx: &mut FnCtx,
            out: &mut String,
            v: u32,
        ) {
            if let Some(reg) = ra.reg_of(v) {
                let _ = writeln!(out, "    mov {reg}, rax");
            } else {
                let s = if let Some(&s) = vslot.get(&v) {
                    s
                } else {
                    ctx.stack_size += 8;
                    let s = -ctx.stack_size;
                    vslot.insert(v, s);
                    s
                };
                let _ = writeln!(out, "    mov [rbp{s}], rax");
            }
        }

        let mut out = String::new();

        for b in &mir.blocks {
            let _ = writeln!(out, "{}:", blabel[&b.id]);
            for inst in &b.insts {
                match inst {
                    Inst::Phi { .. } => {}
                    Inst::Move { dst, src } => {
                        self.load_val(src, "rax", ra, &mut vslot, &pslot, ctx, &mut out);
                        store_dst(ra, &mut vslot, ctx, &mut out, *dst);
                    }
                    Inst::Un { dst, op, a, wrap } => {
                        let _ = wrap;
                        self.load_val(a, "rax", ra, &mut vslot, &pslot, ctx, &mut out);
                        match op {
                            UnKind::INeg => out.push_str("    neg rax\n"),
                            UnKind::FNeg => unreachable!("int-only MIR has no FNeg"),
                        }
                        store_dst(ra, &mut vslot, ctx, &mut out, *dst);
                    }
                    Inst::Bin {
                        dst,
                        op,
                        a,
                        b: bb,
                        wrap,
                    } => {
                        self.mir_bin(
                            *op, a, bb, *wrap, *dst, mir, ra, &mut vslot, &pslot, ctx, &mut out,
                        );
                    }
                    Inst::Call {
                        dst, callee, args, ..
                    } => {
                        let callee_fn = self.fns.get(callee).ok_or_else(|| {
                            format!("mir: callee '{callee}' has no raw-callable definition")
                        })?;
                        if !self.raw_fns.contains(callee) || callee_fn.params.len() != args.len() {
                            return Err(format!(
                                "mir: callee '{callee}' is not raw-callable for {} argument(s)",
                                args.len()
                            ));
                        }
                        let regs = ["rcx", "rdx", "r8", "r9"];
                        let mut argslots = Vec::with_capacity(args.len());
                        for a in args {
                            self.load_val(a, "rax", ra, &mut vslot, &pslot, ctx, &mut out);
                            let t = self.temp(ctx);
                            let _ = writeln!(out, "    mov [rbp{t}], rax");
                            argslots.push(t);
                        }
                        let sym = Self::fnsym_raw(callee);
                        let n = argslots.len();
                        if n <= 4 {
                            for (i, sl) in argslots.iter().enumerate() {
                                let _ = writeln!(out, "    mov {}, [rbp{}]", regs[i], sl);
                            }
                            let _ = writeln!(out, "    call {sym}");
                        } else {
                            let stack_args = n - 4;
                            let mut bytes = 32 + stack_args * 8;
                            if bytes % 16 != 0 {
                                bytes += 8;
                            }
                            let _ = writeln!(out, "    sub rsp, {bytes}");
                            #[allow(clippy::needless_range_loop)]
                            for i in 4..n {
                                let dstoff = 32 + (i - 4) * 8;
                                let _ = writeln!(out, "    mov rax, [rbp{}]", argslots[i]);
                                let _ = writeln!(out, "    mov [rsp+{dstoff}], rax");
                            }
                            for i in 0..4 {
                                let _ = writeln!(out, "    mov {}, [rbp{}]", regs[i], argslots[i]);
                            }
                            let _ = writeln!(out, "    call {sym}");
                            let _ = writeln!(out, "    add rsp, {bytes}");
                        }

                        store_dst(ra, &mut vslot, ctx, &mut out, *dst);
                    }
                    Inst::Ret(opt) => {
                        if let Some(v) = opt {
                            self.load_val(v, "rax", ra, &mut vslot, &pslot, ctx, &mut out);
                        } else {
                            out.push_str("    xor eax, eax\n");
                        }

                        out.push_str("    mov rsp, rbp\n    pop rbp\n    ret\n");
                    }
                    Inst::Jmp(t) => {
                        self.edge_phis(b.id, *t, mir, ra, &mut vslot, &pslot, ctx, &mut out);
                        let _ = writeln!(out, "    jmp {}", blabel[t]);
                    }
                    Inst::Br { cond, t, f: fb } => {
                        self.load_val(cond, "rax", ra, &mut vslot, &pslot, ctx, &mut out);
                        out.push_str("    test rax, rax\n");
                        let tramp_t = self.new_label("mbt");
                        let tramp_f = self.new_label("mbf");
                        let _ = writeln!(out, "    jne {tramp_t}");
                        let _ = writeln!(out, "    jmp {tramp_f}");
                        let _ = writeln!(out, "{tramp_t}:");
                        self.edge_phis(b.id, *t, mir, ra, &mut vslot, &pslot, ctx, &mut out);
                        let _ = writeln!(out, "    jmp {}", blabel[t]);
                        let _ = writeln!(out, "{tramp_f}:");
                        self.edge_phis(b.id, *fb, mir, ra, &mut vslot, &pslot, ctx, &mut out);
                        let _ = writeln!(out, "    jmp {}", blabel[fb]);
                    }
                }
            }
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn edge_phis(
        &mut self,
        from: u32,
        to: u32,
        mir: &crate::mir::MirFn,
        ra: &crate::mir::RegAlloc,
        vslot: &mut std::collections::HashMap<u32, i32>,
        pslot: &std::collections::HashMap<u32, i32>,
        ctx: &mut FnCtx,
        out: &mut String,
    ) {
        use crate::mir::Inst;
        let dst_block = mir.block(to);

        let mut moves: Vec<(u32, crate::mir::Val)> = Vec::new();
        for inst in &dst_block.insts {
            if let Inst::Phi { dst, srcs } = inst {
                if let Some((_, v)) = srcs.iter().find(|(pb, _)| *pb == from) {
                    moves.push((*dst, *v));
                }
            }
        }
        if moves.is_empty() {
            return;
        }

        let mut temps = Vec::with_capacity(moves.len());
        for (_, v) in &moves {
            self.load_val(v, "rax", ra, vslot, pslot, ctx, out);
            let t = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{t}], rax");
            temps.push(t);
        }
        for ((dst, _), t) in moves.iter().zip(temps.iter()) {
            let _ = writeln!(out, "    mov rax, [rbp{t}]");
            if let Some(reg) = ra.reg_of(*dst) {
                let _ = writeln!(out, "    mov {reg}, rax");
            } else {
                let d = if let Some(&s) = vslot.get(dst) {
                    s
                } else {
                    ctx.stack_size += 8;
                    let s = -ctx.stack_size;
                    vslot.insert(*dst, s);
                    s
                };
                let _ = writeln!(out, "    mov [rbp{d}], rax");
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn load_val(
        &mut self,
        v: &crate::mir::Val,
        reg: &str,
        ra: &crate::mir::RegAlloc,
        vslot: &mut std::collections::HashMap<u32, i32>,
        pslot: &std::collections::HashMap<u32, i32>,
        ctx: &mut FnCtx,
        out: &mut String,
    ) {
        use crate::mir::Val;
        match v {
            Val::IntConst(n) => {
                let _ = writeln!(out, "    movabs {reg}, {n}");
            }
            Val::FloatConst(_) => unreachable!("int-only MIR has no float consts"),
            Val::Param(i) => {
                let off = pslot[i];
                let _ = writeln!(out, "    mov {reg}, [rbp{off}]");
            }
            Val::Vreg(r) => {
                if let Some(phys) = ra.reg_of(*r) {
                    if phys != reg {
                        let _ = writeln!(out, "    mov {reg}, {phys}");
                    }
                    return;
                }
                let off = if let Some(&s) = vslot.get(r) {
                    s
                } else {
                    ctx.stack_size += 8;
                    let s = -ctx.stack_size;
                    vslot.insert(*r, s);
                    s
                };
                let _ = writeln!(out, "    mov {reg}, [rbp{off}]");
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mir_bin(
        &mut self,
        op: crate::mir::BinKind,
        a: &crate::mir::Val,
        b: &crate::mir::Val,
        wrap: bool,
        dst: u32,
        mir: &crate::mir::MirFn,
        ra: &crate::mir::RegAlloc,
        vslot: &mut std::collections::HashMap<u32, i32>,
        pslot: &std::collections::HashMap<u32, i32>,
        ctx: &mut FnCtx,
        out: &mut String,
    ) {
        use crate::mir::BinKind::*;

        let store =
            |out: &mut String, vslot: &mut std::collections::HashMap<u32, i32>, ctx: &mut FnCtx| {
                if let Some(reg) = ra.reg_of(dst) {
                    let _ = writeln!(out, "    mov {reg}, rax");
                } else {
                    let d = if let Some(&s) = vslot.get(&dst) {
                        s
                    } else {
                        ctx.stack_size += 8;
                        let s = -ctx.stack_size;
                        vslot.insert(dst, s);
                        s
                    };
                    let _ = writeln!(out, "    mov [rbp{d}], rax");
                }
            };

        match op {
            IAdd | ISub | IMul => {
                self.load_val(a, "rax", ra, vslot, pslot, ctx, out);
                let at = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{at}], rax");
                self.load_val(b, "rcx", ra, vslot, pslot, ctx, out);
                let _ = writeln!(out, "    mov rax, [rbp{at}]");
                match op {
                    IAdd => out.push_str("    add rax, rcx\n"),
                    ISub => out.push_str("    sub rax, rcx\n"),
                    IMul => out.push_str("    imul rax, rcx\n"),
                    _ => unreachable!(),
                }
                let _ = wrap;
                store(out, vslot, ctx);
            }
            DivConst(d) => {
                self.load_val(a, "rax", ra, vslot, pslot, ctx, out);
                self.const_div(d, out);
                store(out, vslot, ctx);
            }
            ModConst(d) => {
                self.load_val(a, "rax", ra, vslot, pslot, ctx, out);
                let nt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{nt}], rax");
                self.const_div(d, out);
                let _ = writeln!(out, "    movabs rcx, {d}");
                out.push_str("    imul rax, rcx\n");
                out.push_str("    mov rcx, rax\n");
                let _ = writeln!(out, "    mov rax, [rbp{nt}]");
                out.push_str("    sub rax, rcx\n");
                store(out, vslot, ctx);
            }
            IDiv | IMod => {
                self.load_val(a, "rax", ra, vslot, pslot, ctx, out);
                let nt = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{nt}], rax");
                self.load_val(b, "rax", ra, vslot, pslot, ctx, out);
                if let Some(line) = mir.div_lines.get(&dst) {
                    let _ = writeln!(out, "    mov dword ptr [rip + lumen_current_line], {line}");
                }
                let nz = self.new_label("mdivnz");
                let slow = self.new_label("mdivslow");
                let done = self.new_label("mdivdone");
                out.push_str("    test rax, rax\n");
                let _ = writeln!(out, "    jz {slow}");
                out.push_str("    cmp rax, -1\n");
                let _ = writeln!(out, "    jne {nz}");
                let _ = writeln!(out, "{slow}:");

                self.emit_box_val(out);
                out.push_str("    mov rdx, rax\n");
                let _ = writeln!(out, "    mov rax, [rbp{nt}]");
                self.emit_box_val(out);
                out.push_str("    mov rcx, rax\n");
                let runtime = if matches!(op, IDiv) {
                    "lumen_div"
                } else {
                    "lumen_mod"
                };
                let _ = writeln!(out, "    call {runtime}");
                self.emit_unbox_val(out);
                let _ = writeln!(out, "    jmp {done}");

                let _ = writeln!(out, "{nz}:");
                out.push_str("    mov rcx, rax\n");
                let _ = writeln!(out, "    mov rax, [rbp{nt}]");
                out.push_str("    cqo\n    idiv rcx\n");
                if matches!(op, IMod) {
                    out.push_str("    mov rax, rdx\n");
                }
                let _ = writeln!(out, "{done}:");
                store(out, vslot, ctx);
            }
            IEq | INe | ILt | ILe | IGt | IGe => {
                self.load_val(a, "rax", ra, vslot, pslot, ctx, out);
                let at = self.temp(ctx);
                let _ = writeln!(out, "    mov [rbp{at}], rax");
                self.load_val(b, "rcx", ra, vslot, pslot, ctx, out);
                let _ = writeln!(out, "    mov rax, [rbp{at}]");
                out.push_str("    cmp rax, rcx\n");
                let cc = match op {
                    IEq => "sete",
                    INe => "setne",
                    ILt => "setl",
                    ILe => "setle",
                    IGt => "setg",
                    IGe => "setge",
                    _ => unreachable!(),
                };
                let _ = writeln!(out, "    {cc} al");
                out.push_str("    movzx rax, al\n");
                store(out, vslot, ctx);
            }

            FAdd | FSub | FMul | FDiv | FEq | FNe | FLt | FLe | FGt | FGe => {
                unreachable!("int-only MIR emitter reached a float op")
            }
        }
    }

    fn gen_ncall(
        &mut self,
        callee: &Expr,
        args: &[(String, Expr)],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let name = match callee {
            Expr::Ident(n) => n.clone(),
            _ => return Err(self.err("a constructor call must name a struct type")),
        };
        if !self.structs.contains_key(&name) {
            return Err(self.err(format!("no struct type named '{name}'")));
        }
        let sd = self.structs.get(&name).cloned().unwrap();
        if args.len() > sd.fields.len() {
            return Err(self.err(format!(
                "too many arguments for struct '{name}': it has {} field(s) but {} were given",
                sd.fields.len(),
                args.len()
            )));
        }
        for (field, _) in args {
            if !sd.fields.iter().any(|declared| declared.name == *field) {
                return Err(self.err(format!("no field '{field}' on struct '{name}'")));
            }
            if args.iter().filter(|(f, _)| f == field).count() > 1 {
                return Err(self.err(format!("duplicate field '{field}' on struct '{name}'")));
            }
        }
        self.gen_struct(&name, args, ctx, out)
    }

    fn gen_struct(
        &mut self,
        name: &str,
        args: &[(String, Expr)],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let sd = self.structs.get(name).cloned().unwrap();

        let name_lbl = self.add_string(name);
        let table_lbl = format!(".fields_{name}");
        if !self.field_tables.contains(&format!("{table_lbl}:")) {
            let mut entries = Vec::new();
            for f in &sd.fields {
                let fl = self.add_string(&f.name);
                entries.push(fl);
            }
            if entries.is_empty() {
                let _ = writeln!(self.field_tables, "{}: .quad 0", table_lbl);
            } else {
                let _ = writeln!(
                    self.field_tables,
                    "{}: .quad {}",
                    table_lbl,
                    entries
                        .iter()
                        .map(|e| e.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
        let _ = writeln!(out, "    lea rcx, [rip + {name_lbl}]");
        let _ = writeln!(out, "    mov rdx, {}", sd.fields.len());
        let _ = writeln!(out, "    lea r8, [rip + {table_lbl}]");
        out.push_str("    call lumen_struct_new\n");
        let soff = self.temp(ctx);
        let _ = writeln!(out, "    mov [rbp{soff}], rax");
        for (fname, fexpr) in args {
            self.gen_expr(fexpr, ctx, out)?;
            let v = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{v}], rax");
            let fl = self.add_string(fname);
            let _ = writeln!(out, "    mov rcx, [rbp{soff}]");
            let _ = writeln!(out, "    lea rdx, [rip + {fl}]");
            let _ = writeln!(out, "    mov r8, [rbp{v}]");
            out.push_str("    call lumen_struct_set\n");
        }
        let _ = writeln!(out, "    mov rax, [rbp{soff}]");
        Ok(())
    }

    fn gen_ffi(
        &mut self,
        _name: &str,
        ef: &ExternFn,
        args: &[Expr],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<(), String> {
        if ef.is_variadic {
            if args.len() < ef.params.len() {
                return Err(self.err(format!(
                    "{} expects at least {} argument(s), got {}",
                    ef.name,
                    ef.params.len(),
                    args.len()
                )));
            }
        } else {
            self.check_arity(&ef.name, args.len(), ef.params.len())?;
        }
        let ret_struct_sz = match &ef.ret {
            Type::Named(n) => self.cabi.get(n).map(|cs| cs.size),
            _ => None,
        };
        let ret_sret = ret_struct_sz.is_some_and(struct_uses_sret);
        let total_abi_args = args.len() + usize::from(ret_sret);
        if total_abi_args > 16 {
            return Err(self.err("FFI: at most 16 arguments are supported"));
        }

        let mut arg_kind: Vec<u8> = Vec::with_capacity(total_abi_args); // 0=gp, 32=f32, 64=f64, 255=variadic both
        let mut slots = Vec::with_capacity(total_abi_args);
        let mut _pin_slots = Vec::new();
        let sret_cbuf_slot = if let Some(sz) = ret_struct_sz.filter(|_| ret_sret) {
            let _ = writeln!(out, "    mov rcx, {}", sz.max(1));
            out.push_str("    call lumen_from_int\n    mov rcx, rax\n    call lumen_cbuf\n");
            let cs = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{cs}], rax");
            out.push_str("    mov rcx, rax\n    call lumen_ffi_argint\n");
            let st = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{st}], rax");
            arg_kind.push(0);
            slots.push(st);
            Some((cs, sz))
        } else {
            None
        };

        for (i, a) in args.iter().enumerate() {
            self.gen_expr(a, ctx, out)?;
            if let Some(p) = ef.params.get(i) {
                match &p.ty {
                    Type::Named(n) if n == "f16" => {
                        out.push_str(
                            "    mov rcx, rax\n    call lumen_ffi_argf32\n    movd xmm0, eax\n    call lumen_raw_f32_to_f16\n    movzx eax, ax\n",
                        );
                        arg_kind.push(0);
                    }
                    Type::Named(n) if n == "bf16" => {
                        out.push_str(
                            "    mov rcx, rax\n    call lumen_ffi_argf32\n    movd xmm0, eax\n    call lumen_raw_f32_to_bf16\n    movzx eax, ax\n",
                        );
                        arg_kind.push(0);
                    }
                    Type::Named(n) if n == "f32" => {
                        out.push_str("    mov rcx, rax\n    call lumen_ffi_argf32\n");
                        arg_kind.push(32);
                    }
                    Type::Named(n) if n == "f64" => {
                        out.push_str("    mov rcx, rax\n    call lumen_ffi_argdouble\n");
                        arg_kind.push(64);
                    }
                    Type::Named(n) if self.cabi.get(n).is_some() => {
                        let sz = self.cabi.get(n).unwrap().size;
                        let pin = self.temp(ctx);
                        let src_slot = self.temp(ctx);
                        let _ = writeln!(out, "    mov [rbp{src_slot}], rax");
                        let _ = writeln!(
                            out,
                            "    mov rcx, {}\n    call lumen_from_int\n    mov rcx, rax\n    call lumen_cbuf\n    mov [rbp{pin}], rax",
                            sz.max(8)
                        );
                        out.push_str("    mov rcx, rax\n    call lumen_ffi_argint\n    mov rdx, rax\n");
                        // A Lumen struct value is packed field by field; a cbuf
                        // or pointer is copied.
                        let desc = match self.struct_desc(n) {
                            Some(l) => format!("lea r9, [rip + {l}]"),
                            None => "xor r9d, r9d".to_string(),
                        };
                        let _ = writeln!(
                            out,
                            "    mov rcx, [rbp{src_slot}]\n    mov r8, {sz}\n    {desc}\n    call lumen_ffi_struct_arg"
                        );
                        let _ = writeln!(out, "    mov rcx, [rbp{pin}]\n    call lumen_ffi_argint");
                        _pin_slots.push(pin);
                        if !struct_uses_sret(sz) {
                            match sz {
                                1 => out.push_str("    movzx eax, byte ptr [rax]\n"),
                                2 => out.push_str("    movzx eax, word ptr [rax]\n"),
                                4 => out.push_str("    mov eax, dword ptr [rax]\n"),
                                _ => out.push_str("    mov rax, [rax]\n"),
                            }
                        }
                        arg_kind.push(0);
                    }
                    _ => {
                        out.push_str("    mov rcx, rax\n    call lumen_ffi_argint\n");
                        arg_kind.push(0);
                    }
                }
            } else {
                out.push_str("    mov rcx, rax\n    call lumen_ffi_argvar\n");
                arg_kind.push(255);
            }
            let t = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{t}], rax");
            slots.push(t);
        }
        let gp = ["rcx", "rdx", "r8", "r9"];
        let xmm = ["xmm0", "xmm1", "xmm2", "xmm3"];

        let stack_args = slots.len().saturating_sub(4);
        if stack_args > 0 {
            let bytes = 32 + stack_args * 8;
            let bytes = (bytes + 15) & !15;
            let _ = writeln!(out, "    sub rsp, {bytes}");
            for (i, sl) in slots.iter().enumerate().skip(4) {
                let off = 32 + (i - 4) * 8;
                let _ = writeln!(out, "    mov rax, [rbp{sl}]");
                let _ = writeln!(out, "    mov [rsp+{off}], rax");
            }
            for (i, sl) in slots.iter().enumerate().take(4) {
                if arg_kind[i] == 255 {
                    let _ = writeln!(out, "    movq {}, [rbp{}]", xmm[i], sl);
                    let _ = writeln!(out, "    mov {}, [rbp{}]", gp[i], sl);
                } else if arg_kind[i] != 0 {
                    let _ = writeln!(out, "    movq {}, [rbp{}]", xmm[i], sl);
                } else {
                    let _ = writeln!(out, "    mov {}, [rbp{}]", gp[i], sl);
                }
            }
            let _ = writeln!(out, "    call {}", ef.name);
            let _ = writeln!(out, "    add rsp, {bytes}");
        } else {
            for (i, sl) in slots.iter().enumerate() {
                if arg_kind[i] == 255 {
                    let _ = writeln!(out, "    movq {}, [rbp{}]", xmm[i], sl);
                    let _ = writeln!(out, "    mov {}, [rbp{}]", gp[i], sl);
                } else if arg_kind[i] != 0 {
                    let _ = writeln!(out, "    movq {}, [rbp{}]", xmm[i], sl);
                } else {
                    let _ = writeln!(out, "    mov {}, [rbp{}]", gp[i], sl);
                }
            }

            let _ = writeln!(out, "    call {}", ef.name);
        }

        if let Some((cs, _)) = sret_cbuf_slot {
            let _ = writeln!(out, "    mov rax, [rbp{cs}]");
            return Ok(());
        }
        if let Some(sz) = ret_struct_sz {
            let rtmp = self.temp(ctx);
            let _ = writeln!(out, "    mov [rbp{rtmp}], rax");
            let _ = writeln!(out, "    lea rcx, [rbp{rtmp}]");
            let _ = writeln!(out, "    mov rdx, {sz}");
            out.push_str("    call lumen_cbuf_new_copy\n");
            return Ok(());
        }
        if let Some(nullable) = crate::cabi::extern_str_return(&ef.ret) {
            let lib = self.extern_libs.get(&ef.name).map_or("", String::as_str);
            let who = self.add_string(&format!("{lib}!{}", ef.name));
            let _ = writeln!(
                out,
                "    mov rcx, rax\n    lea rdx, [rip + {who}]\n    mov r8d, {}\n    call lumen_ffi_retstr",
                u8::from(nullable)
            );
            return Ok(());
        }
        match &ef.ret {
            Type::Nil => out.push_str("    call lumen_nil\n"),
            Type::Named(n) if n == "f16" => {
                out.push_str(
                    "    movzx ecx, ax\n    call lumen_raw_f16_to_f32\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                );
            }
            Type::Named(n) if n == "bf16" => {
                out.push_str(
                    "    movzx ecx, ax\n    call lumen_raw_bf16_to_f32\n    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n",
                );
            }
            Type::Named(n) if n == "f32" => {
                out.push_str("    cvtss2sd xmm0, xmm0\n    call lumen_from_double\n");
            }
            Type::Named(n) if n == "f64" => {
                out.push_str("    call lumen_from_double\n");
            }
            // Win64 leaves the bits above a narrow result undefined: extend
            // from the declared width, as the LLVM backend does.
            Type::Named(n) if n == "bool" => {
                out.push_str("    test al, al\n    setne cl\n    movzx ecx, cl\n    call lumen_bool\n");
            }
            Type::Named(n) if matches!(n.as_str(), "i8" | "u8" | "i16" | "u16" | "i32" | "u32") => {
                out.push_str(match n.as_str() {
                    "i8" => "    movsx rcx, al\n",
                    "u8" => "    movzx ecx, al\n",
                    "i16" => "    movsx rcx, ax\n",
                    "u16" => "    movzx ecx, ax\n",
                    "i32" => "    movsxd rcx, eax\n",
                    _ => "    mov ecx, eax\n",
                });
                out.push_str("    call lumen_from_int\n");
            }
            _ => out.push_str("    mov rcx, rax\n    call lumen_from_int\n"),
        }
        Ok(())
    }
}

fn pos_named(
    name: &str,
    args: &[Expr],
    structs: &HashMap<String, StructDef>,
) -> Result<Vec<(String, Expr)>, String> {
    let sd = structs.get(name).unwrap();
    if args.len() > sd.fields.len() {
        return Err(format!(
            "too many arguments for struct '{name}': it has {} field(s) but {} were given",
            sd.fields.len(),
            args.len()
        ));
    }
    Ok(sd
        .fields
        .iter()
        .zip(args.iter())
        .map(|(f, a)| (f.name.clone(), a.clone()))
        .collect())
}

fn escape(s: &str) -> String {
    let mut esc = String::new();
    for c in s.bytes() {
        match c {
            b'"' => esc.push_str("\\\""),
            b'\\' => esc.push_str("\\\\"),
            b'\n' => esc.push_str("\\n"),
            b'\t' => esc.push_str("\\t"),
            b'\r' => esc.push_str("\\r"),
            0x20..=0x7e => esc.push(c as char),
            other => {
                let _ = write!(esc, "\\{other:03o}");
            }
        }
    }
    esc
}

// Magic multiplier and shift for signed division by a constant (the classic
// Granlund-Montgomery / "Hacker's Delight" algorithm). Returns (m, s) such that
// n / d == high64(n * m) adjusted by shift s. const_div turns these into
// instructions; both must agree with the interpreter exactly.
fn magic_signed(d_abs: u64) -> (i64, u32) {
    const W: u32 = 64;
    let two31: u64 = 1u64 << (W - 1);
    let ad = d_abs;

    let t = two31;
    let anc = t - 1 - t.rem_euclid(ad);
    let mut p: u32 = W - 1;
    let mut q1 = two31 / anc;
    let mut r1 = two31 - q1 * anc;
    let mut q2 = two31 / ad;
    let mut r2 = two31 - q2 * ad;
    loop {
        p += 1;
        q1 = q1.wrapping_mul(2);
        r1 = r1.wrapping_mul(2);
        if r1 >= anc {
            q1 = q1.wrapping_add(1);
            r1 = r1.wrapping_sub(anc);
        }
        q2 = q2.wrapping_mul(2);
        r2 = r2.wrapping_mul(2);
        if r2 >= ad {
            q2 = q2.wrapping_add(1);
            r2 = r2.wrapping_sub(ad);
        }
        let delta = ad - r2;
        if !(q1 < delta || (q1 == delta && r1 == 0)) {
            break;
        }
    }
    let m = q2.wrapping_add(1);
    let s = p - W;
    (m as i64, s)
}

// Peephole pass: collapse "store rax to slot; reload that same slot" into a single
// store (plus a reg move if the reload targeted a different register). We emit many
// such pairs naively, so this is a cheap cleanup.
/// `[rbp-24]` or `[rbp+16]`.
fn rbp_mem(off: i32) -> String {
    if off < 0 {
        format!("[rbp{off}]")
    } else {
        format!("[rbp+{off}]")
    }
}

/// The start of a function with an rbp frame, through `.seh_endprologue`.
///
/// The `.seh_*` directives make the assembler write Win64 unwind data
/// (`.pdata`/`.xdata`), without which stack walkers (the runtime's error
/// trace, debuggers, profilers, crash reporters, and `longjmp` in C code
/// called from Lumen) cannot get past this function. `entry` runs before the
/// frame exists and must leave rsp alone. `gpr` and `xmm` are callee-saved
/// registers stored at rbp offsets; the unwind data measures those offsets
/// upward from a frame base at most 240 bytes below rbp, so each must lie
/// within 240 bytes below rbp or in the home space (rbp+16..rbp+48), and an
/// xmm offset must be a multiple of 16. rbp ends up at the return address
/// minus 8 and rsp at rbp - `frame`, as with a plain `push rbp; mov rbp, rsp;
/// sub rsp, frame`.
fn seh_prologue(
    sym: &str,
    entry: &str,
    frame: i32,
    gpr: &[(&'static str, i32)],
    xmm: &[(&'static str, i32)],
) -> String {
    let lowest = gpr.iter().chain(xmm).map(|&(_, o)| o).min().unwrap_or(0).min(0);
    let base = (-lowest + 15) / 16 * 16;
    assert!(
        base <= 240 && frame >= base && frame % 16 == 0,
        "seh_prologue: {sym}: save slots {lowest} / frame {frame} not describable"
    );
    let mut s = String::new();
    let _ = writeln!(s, "    .seh_proc {sym}\n{sym}:");
    s.push_str(entry);
    s.push_str("    push rbp\n    .seh_pushreg rbp\n");
    if base == 0 {
        s.push_str("    mov rbp, rsp\n    .seh_setframe rbp, 0\n");
        if frame > 0 {
            let _ = writeln!(s, "    sub rsp, {frame}\n    .seh_stackalloc {frame}");
        }
    } else {
        let _ = writeln!(s, "    sub rsp, {base}\n    .seh_stackalloc {base}");
        let _ = writeln!(s, "    lea rbp, [rsp+{base}]\n    .seh_setframe rbp, {base}");
        if frame > base {
            let rest = frame - base;
            let _ = writeln!(s, "    sub rsp, {rest}\n    .seh_stackalloc {rest}");
        }
    }
    for &(reg, off) in gpr {
        assert!(off < 0 || (16..48).contains(&off), "seh_prologue: {reg} at rbp{off:+}");
        let _ = writeln!(s, "    mov {}, {reg}\n    .seh_savereg {reg}, {}", rbp_mem(off), off + base);
    }
    for &(reg, off) in xmm {
        assert!(off < 0 && off % 16 == 0, "seh_prologue: {reg} at rbp{off:+}");
        let _ = writeln!(s, "    movdqu {}, {reg}\n    .seh_savexmm {reg}, {}", rbp_mem(off), off + base);
    }
    s.push_str("    .seh_endprologue\n");
    s
}

/// Marks the record of a function's source name that precedes its entry
/// point: `[zero padding][name bytes][u16 length][u64 FN_NAME_MAGIC]`, sized
/// to a multiple of 16 so the entry stays 16-byte aligned. On Windows the
/// runtime finds the entry of each frame's function in the unwind table and
/// reads the name from the bytes before it (`lumen_frame_name` in
/// lumen_rt.c), so native error traces name functions without a symbol
/// table. The bytes are "LUMENFN1" in memory.
pub(crate) const FN_NAME_MAGIC: u64 = 0x314E_464E_454D_554C;

/// The name a trace shows for a function, or None for compiler-generated
/// entry code. Long names are cut at a character boundary.
pub(crate) fn trace_name(name: &str) -> Option<String> {
    if name.is_empty() || name.starts_with("__lumen") {
        return None;
    }
    let mut name = crate::srcmap::display_fn_name(name);
    let mut end = name.len().min(200);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.truncate(end);
    Some(name)
}

/// Bytes of zero padding before a name of `len` bytes in its record.
pub(crate) fn fn_name_padding(len: usize) -> usize {
    (16 - (len + 10) % 16) % 16
}

/// Write the name record for `name` (see FN_NAME_MAGIC) into `.text`.
fn fn_name_record(out: &mut String, name: &str) {
    let Some(name) = trace_name(name) else {
        return;
    };
    let bytes: Vec<String> = name.bytes().map(|b| b.to_string()).collect();
    out.push_str("    .p2align 4\n");
    let pad = fn_name_padding(name.len());
    if pad > 0 {
        let _ = writeln!(out, "    .zero {pad}");
    }
    let _ = writeln!(out, "    .byte {}", bytes.join(","));
    let _ = writeln!(out, "    .short {}", name.len());
    let _ = writeln!(out, "    .quad {FN_NAME_MAGIC:#x}");
}

fn peephole(asm: &str) -> String {
    let lines: Vec<&str> = asm.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let cur = lines[i];

        if i + 1 < lines.len() {
            if let Some((mem, _)) = parse_store(cur) {
                let next = lines[i + 1];
                if let Some((dst, src_mem)) = parse_mov(next) {
                    if src_mem == mem {
                        out.push(cur.to_string());
                        if dst == "rax" {
                        } else {
                            out.push(format!("    mov {dst}, rax"));
                        }
                        i += 2;
                        continue;
                    }
                }
            }
        }
        out.push(cur.to_string());
        i += 1;
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

fn parse_store(line: &str) -> Option<(String, String)> {
    let t = line.trim();
    let rest = t.strip_prefix("mov ")?;
    let (lhs, rhs) = rest.split_once(", ")?;
    if rhs == "rax" && lhs.starts_with('[') && lhs.ends_with(']') {
        Some((lhs.to_string(), "rax".to_string()))
    } else {
        None
    }
}

fn parse_mov(line: &str) -> Option<(String, String)> {
    let t = line.trim();
    let rest = t.strip_prefix("mov ")?;
    let (lhs, rhs) = rest.split_once(", ")?;

    if !lhs.starts_with('[') && rhs.starts_with('[') && rhs.ends_with(']') && is_gpr(lhs) {
        Some((lhs.to_string(), rhs.to_string()))
    } else {
        None
    }
}

fn is_gpr(s: &str) -> bool {
    matches!(
        s,
        "rax"
            | "rbx"
            | "rcx"
            | "rdx"
            | "rsi"
            | "rdi"
            | "rbp"
            | "rsp"
            | "r8"
            | "r9"
            | "r10"
            | "r11"
            | "r12"
            | "r13"
            | "r14"
            | "r15"
    )
}

#[cfg(test)]
mod peephole_tests {
    use super::peephole;

    #[test]
    fn drop_reload() {
        let asm = "    mov [rbp-8], rax\n    mov rax, [rbp-8]\n";
        let got = peephole(asm);
        assert!(got.contains("mov [rbp-8], rax"));

        assert!(!got.contains("mov rax, [rbp-8]"));
    }

    #[test]
    fn reload_move() {
        let asm = "    mov [rbp-8], rax\n    mov rcx, [rbp-8]\n";
        let got = peephole(asm);
        assert!(got.contains("mov rcx, rax"));
        assert!(!got.contains("mov rcx, [rbp-8]"));
    }

    #[test]
    fn leave_others() {
        let asm = "    mov [rbp-8], rax\n    mov rcx, [rbp-16]\n";
        let got = peephole(asm);
        assert!(got.contains("mov rcx, [rbp-16]"));
    }
}

#[cfg(test)]
mod magic_div_tests {
    use super::magic_signed;

    fn modeled_quotient(n: i64, d: i64) -> i64 {
        if d == 1 {
            return n;
        }
        if d == -1 {
            return n.wrapping_neg();
        }
        let ad = (d as i128).unsigned_abs() as u64;
        if ad.is_power_of_two() {
            let k = ad.trailing_zeros();

            let sign = (n >> 63) as u64;
            let corr = (sign >> (64 - k)) as i64;
            let mut q = n.wrapping_add(corr);
            q >>= k;
            if d < 0 {
                q = q.wrapping_neg();
            }
            return q;
        }
        let (m, s) = magic_signed(ad);

        let hi = (((n as i128) * (m as i128)) >> 64) as i64;
        let mut q = hi;
        if m < 0 {
            q = q.wrapping_add(n);
        }
        if s > 0 {
            q >>= s;
        }
        let signbit = ((q as u64) >> 63) as i64;
        q = q.wrapping_add(signbit);
        if d < 0 {
            q = q.wrapping_neg();
        }
        q
    }

    fn modeled_rem(n: i64, d: i64) -> i64 {
        let q = modeled_quotient(n, d);
        n.wrapping_sub(q.wrapping_mul(d))
    }

    #[test]
    fn magic_idiv() {
        let divisors: [i64; 30] = [
            1, -1, 2, -2, 3, -3, 4, -4, 5, 6, 7, -7, 8, -8, 9, 10, 11, 13, -13, 16, 17, 100, -100,
            128, 1000, -1000, 1024, 65536, 1_000_000, 7_777_777,
        ];

        let mut dividends: Vec<i64> = vec![
            0,
            1,
            -1,
            2,
            -2,
            6,
            7,
            8,
            -6,
            -7,
            -8,
            13,
            -13,
            41,
            -41,
            100,
            -100,
            99999,
            -99999,
            140737488355327,
            -140737488355328,
            i64::MAX,
            i64::MIN,
            i64::MAX - 1,
            i64::MIN + 1,
            123456789,
            -123456789,
        ];

        let mut x: u64 = 0x9E3779B97F4A7C15;
        for _ in 0..2000 {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            dividends.push(x as i64);
        }
        for &d in &divisors {
            for &n in &dividends {
                if n == i64::MIN && d == -1 {
                    continue;
                }
                let want_q = n.wrapping_div(d);
                let got_q = modeled_quotient(n, d);
                assert_eq!(got_q, want_q, "QUOTIENT mismatch n={} d={}", n, d);
                let want_r = n.wrapping_rem(d);
                let got_r = modeled_rem(n, d);
                assert_eq!(got_r, want_r, "REMAINDER mismatch n={} d={}", n, d);
            }
        }
    }

    // Models the exact instruction sequence emitted for `n % 2^k` (positive
    // power-of-two divisor): bias by sign, mask, subtract bias. Must equal
    // wrapping_rem so the masked path stays byte-identical to interp.
    fn mask_rem(n: i64, d: i64) -> i64 {
        let k = (d as u64).trailing_zeros();
        let rcx = ((n >> 63) as u64 >> (64 - k)) as i64; // sar 63; shr 64-k
        let r = n.wrapping_add(rcx) & (d - 1); // add; and mask
        r.wrapping_sub(rcx) // sub bias
    }

    #[test]
    fn maskrem_eq() {
        let pow2: [i64; 12] = [2, 4, 8, 16, 32, 64, 128, 256, 1024, 65536, 1 << 20, 1 << 30];
        let mut ns: Vec<i64> = vec![
            0,
            1,
            -1,
            2,
            -2,
            3,
            -3,
            7,
            -7,
            8,
            -8,
            15,
            -15,
            100,
            -100,
            i64::MAX,
            i64::MIN,
            140737488355327,
            -140737488355328,
        ];
        let mut x: u64 = 0x1234_5678_9ABC_DEF1;
        for _ in 0..3000 {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ns.push(x as i64);
        }
        for &d in &pow2 {
            for &n in &ns {
                assert_eq!(
                    mask_rem(n, d),
                    n.wrapping_rem(d),
                    "mask % mismatch n={} d={}",
                    n,
                    d
                );
            }
        }
    }
}

#[cfg(test)]
mod backend_regression_tests {
    use super::Codegen;
    use crate::{lexer, parser};

    fn generate(src: &str) -> Result<String, String> {
        let toks = lexer::Lexer::new(src).tokenize().expect("lex");
        let prog = parser::Parser::new(toks).parse_program().expect("parse");
        Codegen::new().generate(&prog)
    }

    #[test]
    fn logical_ops_return_boxed_bool() {
        let asm =
            generate("fn logic(a: bool, b: bool) -> bool:\n    return a and b\n").expect("codegen");
        assert!(asm.contains("call lumen_bool"));
    }

    #[test]
    fn raw_integer_arithmetic_uses_full_64_bits() {
        let asm = generate("fn add1(x: i64) -> i64:\n    return x + 1\n").expect("codegen");
        let raw = asm
            .split_once("lm_add1.raw:")
            .map(|(_, body)| body)
            .expect("raw entry point");
        assert!(!raw.contains("sar rax, 16"));
    }

    #[test]
    fn missing_function_argument_is_backend_error() {
        let err = generate("fn f(a: i64) -> i64:\n    return a\nfn main():\n    f()\n")
            .expect_err("missing argument must fail codegen");
        assert!(err.contains("argument"));
    }

    #[test]
    fn extra_function_argument_is_backend_error() {
        let err = generate("fn f(a: i64) -> i64:\n    return a\nfn main():\n    f(1, 2)\n")
            .expect_err("extra argument must fail codegen");
        assert!(err.contains("argument"));
    }

    #[test]
    fn ffi_preserves_f32_argument_and_return_width() {
        let asm = generate(concat!(
            "extern \"system\" from \"msvcrt\":\n",
            "    fn f32_fn(x: f32) -> f32\n",
            "    fn f64_fn(x: f64) -> f64\n",
            "fn main():\n",
            "    f32_fn(1.5)\n",
            "    f64_fn(1.5)\n",
        ))
        .expect("FFI codegen");
        assert!(asm.contains("call lumen_ffi_argf32"));
        assert!(asm.contains("cvtss2sd xmm0, xmm0"));
    }

    #[test]
    fn indirect_calls_use_runtime_supported_four_argument_abi() {
        let asm = generate(concat!(
            "fn f(a, b, c, d):\n",
            "    return a\n",
            "fn main():\n",
            "    let g = f\n",
            "    g(1, 2, 3, 4)\n",
        ))
        .expect("four-argument indirect call");
        assert!(asm.contains("call lumen_call4"));
        // 32 shadow + 8 arg + 8 pad keeps rsp 16-aligned at the call
        assert!(asm.contains("sub rsp, 48"));
        assert!(asm.contains("add rsp, 48"));
    }

    #[test]
    fn named_struct_constructors_validate_fields_before_codegen() {
        let bad_field = generate(concat!(
            "struct P:\n",
            "    x: i64\n",
            "    y: i64\n",
            "fn main():\n",
            "    P(x: 1, z: 2)\n",
        ))
        .expect_err("unknown field must fail codegen");
        assert!(bad_field.contains("no field 'z'"));
        let duplicate = generate(concat!(
            "struct P:\n",
            "    x: i64\n",
            "    y: i64\n",
            "fn main():\n",
            "    P(x: 1, x: 2)\n",
        ))
        .expect_err("duplicate field must fail codegen");
        assert!(duplicate.contains("duplicate field 'x'"));
        let too_many = generate(concat!(
            "struct P:\n",
            "    x: i64\n",
            "    y: i64\n",
            "fn main():\n",
            "    P(x: 1, y: 2, z: 3)\n",
        ))
        .expect_err("too many fields must fail codegen");
        assert!(too_many.contains("too many arguments"));
    }

    #[test]
    fn try_catch_unwinds_arena_on_catch_entry() {
        let asm = generate(concat!(
            "fn main():\n",
            "    try:\n",
            "        raise \"boom\"\n",
            "    catch err:\n",
            "        print(err)\n",
        ))
        .expect("try/catch codegen");
        assert!(asm.contains("call lumen_try_unwind_arena"));
    }
}
