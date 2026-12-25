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

mod analysis;
mod contracts;
mod memory;
mod exports;
mod statements;
mod statics;
mod expressions;
mod numbers;
mod calls;
mod mir_body;
mod foreign;

pub struct Codegen {
    rodata: String,
    /// The labels of the "integer overflow" errors of this function, by operation and line.
    overflows: std::collections::BTreeMap<(i32, u32), String>,
    str_count: usize,
    label_count: usize,
    externs: HashMap<String, ExternFn>,
    /// Library named by each extern's block, for error messages.
    extern_libs: HashMap<String, String>,
    fns: HashMap<String, FnDef>,
    structs: HashMap<String, StructDef>,
    field_hints: std::cell::OnceCell<crate::dispatch::FieldHints>,
    methods: crate::dispatch::Methods,
    field_tables: String,
    /// Label of each string constant, so equal strings share one address
    /// (struct field names are matched by pointer before by text).
    str_labels: HashMap<Vec<u8>, String>,
    /// Field descriptors for `lumen_ffi_struct_arg`, by struct name (None:
    /// the struct has fields a Lumen value cannot fill).
    struct_descs: HashMap<String, Option<String>>,
    // Literal text -> writable 8-byte slot caching the runtime string
    // (PERF-04), and the .data lines that define those slots.
    lit_slots: std::collections::HashMap<Vec<u8>, String>,
    lit_data: String,
    // Per-call-site dynamic dispatch tables (P3-02 Stage B).
    dyn_tables: String,
    dyn_count: usize,
    int_info: IntInfo,

    raw_fns: std::collections::HashSet<String>,

    mir_sigs: crate::mir::SigMap,

    cur_line: u32,

    cabi: crate::cabi::CLayout,
    /// Names of the statics, see `statics.rs`.
    statics: Vec<String>,
}

struct FnCtx {
    locals: HashMap<String, i32>,
    local_kinds: HashMap<String, RecvKind>,
    var_types: HashMap<String, Type>,
    stack_size: i32,
    loop_stack: Vec<(String, String, usize)>,
    /// The end of the current statement, see lines.rs.
    last_expr: *const Expr,
    /// Where a function without lines keeps the line of its caller.
    caller_line: Option<i32>,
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
            overflows: Default::default(),
            str_count: 0,
            label_count: 0,
            externs: HashMap::new(),
            extern_libs: HashMap::new(),
            fns: HashMap::new(),
            structs: HashMap::new(),
            field_hints: Default::default(),
            methods: Default::default(),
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
            statics: Vec::new(),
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

    fn add_string(&mut self, s: impl AsRef<[u8]>) -> String {
        let s = s.as_ref();
        if let Some(l) = self.str_labels.get(s) {
            return l.clone();
        }
        let label = format!(".str{}", self.str_count);
        self.str_count += 1;
        let _ = writeln!(self.rodata, "{}: .asciz \"{}\"", label, escape(s));
        self.str_labels.insert(s.to_vec(), label.clone());
        label
    }

    fn add_utf16(&mut self, units: &[u16]) -> String {
        let label = format!(".str{}", self.str_count);
        self.str_count += 1;
        let words: Vec<String> = units.iter().chain([&0]).map(u16::to_string).collect();
        let _ = writeln!(self.rodata, "    .p2align 1\n{label}: .short {}", words.join(", "));
        label
    }

    /// See `dispatch::FieldHints`. The table is built at the first field
    /// access, when all structs are known.
    fn field_hint(&self, name: &str) -> i64 {
        self.field_hints.get_or_init(|| crate::dispatch::FieldHints::new(self.structs.values())).get(name)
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

    fn emit_str_lit(&mut self, s: impl AsRef<[u8]>, out: &mut String) {
        let s = s.as_ref();
        let lbl = self.add_string(s);
        let slot = if let Some(slot) = self.lit_slots.get(s) {
            slot.clone()
        } else {
            let slot = format!(".strlit{}", self.lit_slots.len());
            let _ = writeln!(self.lit_data, "    .p2align 3\n{slot}: .quad 0");
            self.lit_slots.insert(s.to_vec(), slot.clone());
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
        self.cabi = crate::cabi::CLayout::from_program(prog)?;
        let with_machine_types = crate::struct_copies::for_assembly(prog, &self.cabi);
        let prog = with_machine_types.as_ref().unwrap_or(prog);
        let lowered = statics::lower(prog, &mut self.statics)?;
        let prog = lowered.as_ref().unwrap_or(prog);
        let is_lib = exports.is_some();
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
                        self.externs.insert(ef.local.clone(), canon);
                        self.extern_libs.insert(ef.local.clone(), b.lib.clone());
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
            line: 0,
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
        if !self.lit_data.is_empty() || !self.statics.is_empty() {
            out.push_str("\n    .data\n");
            out.push_str(&self.lit_data);
            out.push_str(&self.static_words());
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

    fn gen_raw(&mut self, sym: &str, f: &FnDef) -> Result<String, String> {
        self.gen_impl(sym, f, None, true)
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

fn escape(s: &[u8]) -> String {
    let mut esc = String::new();
    for &c in s {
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
            touch_stack_pages(&mut s, sym, frame);
            let _ = writeln!(s, "    sub rsp, {frame}\n    .seh_stackalloc {frame}");
        }
    } else {
        let _ = writeln!(s, "    sub rsp, {base}\n    .seh_stackalloc {base}");
        let _ = writeln!(s, "    lea rbp, [rsp+{base}]\n    .seh_setframe rbp, {base}");
        if frame > base {
            let rest = frame - base;
            touch_stack_pages(&mut s, sym, rest);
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

/// Touches each page of a frame of `size` bytes, from the top down, before
/// rsp moves. Windows adds a stack page when the guard page below the last one
/// is touched; an access below the guard pages ends the program. Uses rax only:
/// the other volatile registers hold arguments.
fn touch_stack_pages(s: &mut String, sym: &str, size: i32) {
    const PAGE: i32 = 4096;
    let pages = size / PAGE;
    if pages == 0 {
        return;
    }
    let _ = write!(
        s,
        "    xor eax, eax\n.Lpages_{sym}:\n    sub rax, {PAGE}\n    test byte ptr [rsp+rax], al\n\
         \x20   cmp rax, -{}\n    jne .Lpages_{sym}\n",
        pages * PAGE
    );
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
