//! LLVM backend: lowers the merged AST to textual LLVM IR (.ll) that calls the
//! same lumen_* runtime ABI the asm backend (codegen.rs) uses. The shared
//! runtime keeps output byte-identical to the interpreter and the asm backend.
//!
//! Values are NaN-boxed i64 and most ops route through the runtime, but proven
//! int/float locals are unboxed (raw i64/double, branch-on-compare), proven-int
//! slots stay raw across a loop, and non-escaping collections are arena-placed.

use crate::ast::*;
use crate::debug_info::{self, DebugInfo, DebugType, DebugVar};
use crate::dispatch::DynPlan;
use crate::exports::{
    AbiParamKind, AbiRet, AbiScalar, ExportFn, ExportPlan,
};
use std::collections::HashMap;
use std::fmt::Write;

mod contracts;
mod exports;
mod memory;
mod recursion;
mod statements;
mod allocation;
mod expressions;
mod numbers;
mod calls;
mod foreign;

pub fn llvm_triple(t: &str) -> &str {
    match t {
        "x86_64-pc-windows-gnu" => "x86_64-w64-windows-gnu",
        other => other,
    }
}

pub fn target_datalayout(triple: &str) -> &'static str {
    if triple.starts_with("wasm32") {
        "e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-n32:64-S128-ni:1:10:20"
    } else if triple.starts_with("aarch64") && triple.contains("darwin") {
        "e-m:o-i64:64-i128:128-n32:64-S128"
    } else if triple.starts_with("aarch64") {
        "e-m:e-i8:8:32-i16:16:32-i64:64-i128:128-n32:64-S128"
    } else if triple.contains("darwin") {
        "e-m:o-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128"
    } else if triple.contains("linux") {
        "e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128"
    } else {
        "e-m:w-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128"
    }
}

pub fn first_src_line(stmts: &[Stmt]) -> usize {
    for st in stmts {
        match st {
            Stmt::SrcLine(n) => return (*n).max(1) as usize,
            Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => {
                let l = first_src_line(b);
                if l > 1 {
                    return l;
                }
            }
            _ => {}
        }
    }
    1
}

pub struct LlvmGen {
    /// Do not inline Lumen functions, so traces list every frame.
    keep_frames: bool,
    /// LLVM will not optimize this code (`-O0`).
    pub(crate) unoptimized: bool,
    pub(crate) decls: String,   // declare lines (deduped via `declared`)
    pub(crate) globals: String, // private string/const globals
    pub(crate) body: String,    // all function definitions

    pub(crate) declared: std::collections::BTreeSet<String>,
    pub(crate) str_count: usize,
    /// The texts for runtime messages, by their content.
    pub(crate) dyn_strs: std::collections::HashMap<String, String>,
    str_cache: HashMap<Vec<u8>, String>,
    /// Field descriptors for `lumen_ffi_struct_arg`, by struct name (None:
    /// the struct has fields a Lumen value cannot fill).
    struct_descs: HashMap<String, Option<String>>,
    // Literal text -> global i64 slot caching the runtime string (PERF-04).
    lit_slots: HashMap<Vec<u8>, String>,
    pub(crate) tmp: usize, // SSA value counter, per fn (reset in gen_fn)
    pub(crate) lbl: usize, // label counter, per fn

    pub(crate) fns: HashMap<String, FnDef>,
    pub(crate) structs: HashMap<String, StructDef>,
    field_hints: std::cell::OnceCell<crate::dispatch::FieldHints>,
    pub(crate) methods: crate::dispatch::Methods,
    pub(crate) externs: HashMap<String, ExternFn>,
    /// The externs and the `@nogc` functions: what can return a C struct.
    struct_sources: HashMap<String, ExternFn>,
    info: crate::types::IntInfo, // proven int/float verdicts for unboxing
    arena: crate::escape::ArenaSet, // (fn, local) pairs safe to arena-allocate
    // Functions with an emitted `lmraw_<name>` raw-int specialization (O1):
    // every param proven int, function proven int-returning, no try body.
    raw_syms: std::collections::HashSet<String>,
    // Per-call-site dynamic dispatch tables (P3-02 Stage B).
    dyn_count: usize,
    // repr(C) layouts for typed pointer field access.
    pub(crate) cabi: crate::cabi::CLayout,
    // Static globals emitted at native precision (`name -> (llvm sym, ast ty, NativeTy)`).
    pub(crate) statics: HashMap<String, (String, Type, crate::llvm_nogc::NativeTy)>,
    /// `static` items whose type is not a machine type: a NaN-boxed slot
    /// (name -> symbol), registered as a GC root and set at startup.
    pub(crate) value_statics: Vec<(String, String)>,
    /// Statics of a machine type whose first value the program computes.
    pub(crate) late_statics: Vec<String>,
    pub(crate) extern_abis: HashMap<String, String>,
    /// Library named by each extern's block, for error messages.
    extern_libs: HashMap<String, String>,
    pub(crate) gpu_arch: String,
    pub(crate) target_triple: String,
    pub(crate) dbg: Option<DebugInfo>,
}

// Statically known receiver kind used to disambiguate method dispatch. This is
// deliberately conservative: only literals, constructors, self, annotated
// fields/params, and locals copied from those are treated as known. Anything
// else is Unknown and must resolve without guessing.
use crate::dispatch::RecvKind;

// A local variable lives in an alloca; we load/store its i64 by name.
struct Ctx {
    local_kinds: HashMap<String, RecvKind>,
    var_types: HashMap<String, Type>,
    locals: HashMap<String, String>, // lumen name -> llvm slot reg (%v.N)
    func: String,
    loops: Vec<(String, String, usize)>, // (continue label, break label, try depth)
    try_depth: usize,
    self_slot: Option<String>,
    has_try: bool, // fn contains a try -> disable unboxing (setjmp hazard)
    // When generating a `let x = <list/map literal>` whose x is arena-eligible,
    // this holds Some(true) so the literal emits the _arena constructor. Reset
    // after the initializer so nested/other allocations stay on the heap.
    arena_now: bool,
    has_arena: bool, // this fn emitted lumen_arena_mark (so rets must reset)
    // Proven-int locals whose alloca holds a RAW unboxed i64 (not NaN-boxed).
    // Reads in int context skip the unbox; boxed-context reads box on demand;
    // stores take the raw value. Mirrors the asm backend's raw_int set. Empty
    // for try-functions (setjmp hazard) and when LUMEN_NO_RAWSLOT is set.
    raw_slots: std::collections::HashSet<String>,
    // Proven-float locals whose alloca holds a RAW unboxed double.
    raw_fslots: std::collections::HashSet<String>,
    // This fn is the raw-int variant (`lmraw_<name>`): params arrive raw i64,
    // returns hand back a raw i64. Only for fns that passed raw_pair_eligible.
    raw_var: bool,
    // True inside raw_var when the body cannot raise runtime errors, allowing
    // SrcLine stores to @lumen_current_line to be elided.
    infallible: bool,
    // The end of the current statement, see lines.rs.
    last_expr: *const Expr,
    /// The register with the caller's line, in a function without lines.
    caller_line: Option<String>,
    dbg_sp: Option<usize>,
    dbg_line: usize,
    dbg_vars: Vec<DebugVar>,
}

impl Ctx {
    /// The line of the statement for an error, 0 for the line of the caller.
    fn error_line(&self) -> usize {
        if self.caller_line.is_some() { 0 } else { self.dbg_line }
    }

    /// Gives the variable `name` the alloca `slot`.
    fn bind_local(&mut self, name: &str, slot: &str) {
        self.locals.insert(name.into(), slot.into());
        let ty = if self.raw_slots.contains(name) {
            DebugType::Signed(64)
        } else if self.raw_fslots.contains(name) {
            DebugType::Float(64)
        } else {
            DebugType::Boxed
        };
        let line = self.dbg_line;
        self.dbg_vars.push(DebugVar { name: name.into(), slot: slot.into(), line, ty });
    }
}

impl Default for LlvmGen {
    fn default() -> Self {
        Self::new()
    }
}

impl LlvmGen {
    pub fn new() -> Self {
        LlvmGen {
            keep_frames: std::env::var("LUMEN_NO_OPT").as_deref() == Ok("1"),
            unoptimized: false,
            decls: String::new(),
            globals: String::new(),
            body: String::new(),
            declared: std::collections::BTreeSet::new(),
            str_count: 0,
            dyn_strs: std::collections::HashMap::new(),
            str_cache: HashMap::new(),
            struct_descs: HashMap::new(),
            lit_slots: HashMap::new(),
            tmp: 0,
            lbl: 0,
            fns: HashMap::new(),
            structs: HashMap::new(),
            field_hints: Default::default(),
            methods: Default::default(),
            externs: HashMap::new(),
            struct_sources: HashMap::new(),
            info: crate::types::IntInfo::default(),
            arena: crate::escape::ArenaSet::new(),
            raw_syms: std::collections::HashSet::new(),
            dyn_count: 0,
            cabi: crate::cabi::CLayout::default(),
            statics: HashMap::new(),
            value_statics: Vec::new(),
            late_statics: Vec::new(),
            extern_abis: HashMap::new(),
            extern_libs: HashMap::new(),
            gpu_arch: "sm_75".into(),
            target_triple: "x86_64-w64-windows-gnu".into(),
            dbg: None,
        }
    }

    pub fn with_target(mut self, triple: &str) -> Self {
        if !triple.is_empty() {
            self.target_triple = llvm_triple(triple).to_string();
            if let Some(d) = &mut self.dbg {
                d.is_windows = self.target_triple.contains("windows");
            }
        }
        self
    }

    /// `level` is the optimization level that LLVM gets, such as `-O0`.
    pub fn with_opt_level(mut self, level: &str) -> Self {
        self.unoptimized = level == "-O0";
        self
    }

    pub fn with_debug_info(mut self, file_path: &str) -> Self {
        let is_win = self.target_triple.contains("windows");
        self.dbg = Some(DebugInfo::new(file_path, is_win, 64));
        self
    }

    pub fn generate_for_target(&mut self, prog: &Program, triple: &str) -> Result<String, String> {
        self.target_triple = llvm_triple(triple).to_string();
        if let Some(d) = &mut self.dbg {
            d.is_windows = self.target_triple.contains("windows");
        }
        self.generate_impl(prog, None)
    }

    pub fn generate_cdylib_for_target(
        &mut self,
        prog: &Program,
        exports: &ExportPlan,
        triple: &str,
    ) -> Result<String, String> {
        if exports.is_empty() {
            return Err("cdylib requires at least one `export fn`".to_string());
        }
        self.target_triple = llvm_triple(triple).to_string();
        if let Some(d) = &mut self.dbg {
            d.is_windows = self.target_triple.contains("windows");
        }
        self.generate_impl(prog, Some(exports))
    }

    pub fn is_windows_target(&self) -> bool {
        self.target_triple.is_empty() || self.target_triple.contains("windows")
    }

    /// How an export returns struct `name`. An export that returns it through a
    /// hidden pointer or an out-parameter never asks.
    /// The C declaration of a function defined here, under the name `symbol`.
    pub(crate) fn as_extern(symbol: &str, f: &FnDef) -> ExternFn {
        ExternFn {
            name: symbol.to_string(),
            local: symbol.to_string(),
            params: f.params.clone(),
            ret: f.ret.clone(),
            is_variadic: false,
        }
    }

    fn struct_return_type(&self, name: &str, size: usize) -> String {
        self.cabi
            .get(name)
            .and_then(|st| crate::struct_abi::return_type(&self.target_triple, st, &self.cabi))
            .unwrap_or_else(|| format!("[{size} x i8]"))
    }

    pub(crate) fn sym(name: &str) -> String {
        format!("lm_{name}")
    }
    fn msym(s: &str, m: &str) -> String {
        format!("lm_{s}__{m}")
    }

    pub(crate) fn vreg(&mut self) -> String {
        self.tmp += 1;
        format!("%v{}", self.tmp)
    }
    pub(crate) fn label(&mut self, base: &str) -> String {
        self.lbl += 1;
        format!("{base}{}", self.lbl)
    }

    fn check_arity(&self, name: &str, got: usize, want: usize) -> Result<(), String> {
        if got == want {
            Ok(())
        } else {
            Err(format!(
                "function '{name}' expects {want} argument(s), got {got}"
            ))
        }
    }

    // Record a `declare` once. sig is the full text after `declare `.
    // Pure value-conversion helpers (NaN-box ↔ raw int/double) are tagged
    // `readnone willreturn nounwind`: they read/write no memory and always
    // return, so LLVM may DCE dead boxes (e.g. a loop counter the body ignores),
    // hoist loop-invariant boxes, and fold box/unbox pairs. Sound: these are pure
    // bit-twiddling in lumen_rt.c. Only conversions are listed - never anything
    // that allocates (lumen_list_new), can raise (lumen_to_int_val), or prints.
    pub(crate) fn need(&mut self, sym: &str, sig: &str) {
        if self.declared.insert(sym.to_string()) {
            let pure = matches!(
                sym,
                "lumen_from_int"
                    | "lumen_to_int"
                    | "lumen_from_double"
                    | "lumen_to_double"
                    | "lumen_bool"
                    | "lumen_nil"
            );
            if pure {
                let _ = writeln!(self.decls, "declare {sig} readnone willreturn nounwind");
            } else {
                let _ = writeln!(self.decls, "declare {sig}");
            }
        }
    }

    // Common runtime decls. Called lazily by helpers below.
    fn need_call(&mut self, sym: &str, nargs: usize) {
        let args = vec!["i64"; nargs].join(", ");
        self.need(sym, &format!("i64 @{sym}({args})"));
    }

    // Add a NUL-terminated string constant, return its ptr getelementptr expr (deduped).
    /// The global (`@.strN`) behind `add_str(s)`, for constant initializers.
    fn str_global(&mut self, s: &str) -> String {
        let gep = self.add_str(s);
        gep.find('@')
            .map(|i| gep[i..].split(',').next().unwrap_or("null").to_string())
            .unwrap_or_else(|| "null".to_string())
    }

    /// See `dispatch::FieldHints`. The table is built at the first field
    /// access, when all structs are known.
    fn field_hint(&self, name: &str) -> i64 {
        self.field_hints.get_or_init(|| crate::dispatch::FieldHints::new(self.structs.values())).get(name)
    }

    /// The `lumen_ffi_struct_arg` descriptor global for repr(C) struct
    /// `name`, emitted once; None when a field cannot be filled from a Lumen
    /// value.
    pub(crate) fn struct_desc(&mut self, name: &str) -> Option<String> {
        if let Some(g) = self.struct_descs.get(name) {
            return g.clone();
        }
        let fields: Option<Vec<(String, usize, u8)>> = self.cabi.get(name).and_then(|cs| {
            cs.pack_fields()
                .map(|fs| fs.into_iter().map(|(n, o, k)| (n.to_string(), o, k)).collect())
        });
        let g = fields.map(|fields| {
            let g = format!("@.sdesc{}", self.struct_descs.len());
            let name_g = self.str_global(name);
            let mut rows = vec![format!("{{ ptr, i64, i64 }} {{ ptr {name_g}, i64 {}, i64 0 }}", fields.len())];
            for (f, off, kind) in &fields {
                let fg = self.str_global(f);
                rows.push(format!("{{ ptr, i64, i64 }} {{ ptr {fg}, i64 {off}, i64 {kind} }}"));
            }
            let _ = writeln!(
                self.globals,
                "{g} = private unnamed_addr constant [{} x {{ ptr, i64, i64 }}] [{}], align 8",
                rows.len(),
                rows.join(", ")
            );
            g
        });
        self.struct_descs.insert(name.to_string(), g.clone());
        g
    }

    fn add_str(&mut self, s: impl AsRef<[u8]>) -> String {
        let s = s.as_ref();
        if let Some(cached) = self.str_cache.get(s) {
            return cached.clone();
        }
        let (enc, n) = encode_cstr(s);
        let g = format!("@.str{}", self.str_count);
        self.str_count += 1;
        let _ = writeln!(
            self.globals,
            "{g} = private unnamed_addr constant [{n} x i8] c\"{enc}\""
        );
        let gep = format!("getelementptr inbounds [{n} x i8], ptr {g}, i64 0, i64 0");
        self.str_cache.insert(s.to_vec(), gep.clone());
        gep
    }

    // Emit a string literal value. The runtime builds the string on first
    // use and caches it in a per-literal global, so a literal inside a loop
    // costs one load instead of two allocations per evaluation (PERF-04).
    fn emit_str_lit(&mut self, s: impl AsRef<[u8]>, out: &mut String) -> String {
        let s = s.as_ref();
        self.need("lumen_str_lit", "i64 @lumen_str_lit(ptr, i64, ptr)");
        let g = self.add_str(s);
        let slot = if let Some(slot) = self.lit_slots.get(s) {
            slot.clone()
        } else {
            let slot = format!("@.strlit{}", self.lit_slots.len());
            let _ = writeln!(self.globals, "{slot} = internal global i64 0");
            self.lit_slots.insert(s.to_vec(), slot.clone());
            slot
        };
        let p = self.vreg();
        let _ = writeln!(out, "  {p} = {g}");
        let r = self.vreg();
        let _ = writeln!(
            out,
            "  {r} = call i64 @lumen_str_lit(ptr {p}, i64 {}, ptr {slot})",
            s.len()
        );
        r
    }

    // Raw-int pair eligibility (FINAL_PLAN 7.1 O1 step 2). Sound because the
    // types fixpoint already guarantees each ingredient:
    //  - `int_ret.contains(f)`: every return value is a proven int AND the
    //    body ends in a Return (all_iret in types.rs), so the variant may
    //    return a raw i64 and never fall through to an implicit nil.
    //  - `is_ivar(f, p)` for every param: arguments at every reachable call
    //    site are proven ints, so raw i64 params keep interprocedural
    //    agreement; the same facts already gate the raw-slot prologue.
    //  - no try body: unboxing/const-ABI paths are disabled there (setjmp
    //    hazard) and raw slots are off in those frames.
    // Methods (`self` param) and escaped fns are excluded by the same facts.
    fn raw_pair_eligible(&self, f: &FnDef) -> bool {
        if std::env::var("LUMEN_NO_RAWSLOT").is_ok() {
            return false; // debugging override owns the raw-slot paths
        }
        if std::env::var("LUMEN_NO_RAWCALL").is_ok() {
            return false; // A/B switch: disable the specialized pair calls only
        }
        if has_trybody(&f.body) || f.params.is_empty() {
            return false;
        }
        if f.is_method || f.params.iter().any(|p| p.name == "self") {
            return false;
        }
        if !self.info.int_ret.contains(&f.name) {
            return false;
        }
        f.params
            .iter()
            .all(|p| self.info.is_ivar(&f.name, &p.name))
    }

    fn emit_raw_call_i64(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        let sym_r = format!("lmraw_{name}");
        let mut argvals = Vec::with_capacity(args.len());
        for a in args {
            argvals.push(self.eval_int(a, ctx, out)?);
        }
        let sig = argvals
            .iter()
            .map(|v| format!("i64 {v}"))
            .collect::<Vec<_>>()
            .join(", ");
        let r64 = self.vreg();
        let _ = writeln!(out, "  {r64} = call fastcc i64 @{sym_r}({sig})");
        Ok(r64)
    }

    // Call the raw variant of `name` with every argument evaluated as a RAW
    // i64 (eval_int). Callers must have checked raw_pair existence first.
    fn gen_raw_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<String, String> {
        self.emit_raw_call_i64(name, args, ctx, out)
    }

    // Inline boolean boxing using `select i1` (zero call to @lumen_bool).
    // TAG_BOOL = 2 -> false = 0x7FFA_0000_0000_0000, true = 0x7FFA_0000_0000_0001.
    fn box_bool(&mut self, cond_i1: &str, out: &mut String) -> String {
        let r = self.vreg();
        let _ = writeln!(
            out,
            "  {r} = select i1 {cond_i1}, i64 9221683186994511873, i64 9221683186994511872"
        );
        r
    }

    // Box a raw i64 for the boxed ABI (NaN-boxed int word).
    // (canonical helper lives next to int_binop below)

    pub fn generate(&mut self, prog: &Program) -> Result<String, String> {
        self.generate_impl(prog, None)
    }

    pub fn generate_with_gpu_arch(
        &mut self,
        prog: &Program,
        gpu_arch: &str,
    ) -> Result<String, String> {
        if !gpu_arch.is_empty() {
            self.gpu_arch = gpu_arch.to_string();
        }
        self.generate_impl(prog, None)
    }

    /// Emit a DLL image: no C `main`, a one-time library initializer from
    /// top-level statements, and a C-ABI wrapper for every validated export.
    pub fn generate_cdylib(
        &mut self,
        prog: &Program,
        exports: &ExportPlan,
    ) -> Result<String, String> {
        if exports.is_empty() {
            return Err("cdylib requires at least one `export fn`".to_string());
        }
        self.generate_impl(prog, Some(exports))
    }

    /// The error of a low-level function that this back end cannot compile. The
    /// other engines refuse it too, so that one program is right on all of them.
    pub(crate) fn check_low_level(prog: &Program) -> Result<(), String> {
        let is_low_level = |item: &Item| match item {
            Item::Fn(f) => Self::fn_is_nogc(f),
            Item::Struct(s) => s.methods.iter().any(|m| m.has_attr("nogc")),
            _ => false,
        };
        if !prog.iter().any(is_low_level) {
            return Ok(());
        }
        let mut this = LlvmGen::new();
        this.declare_program(prog)?;
        for item in prog {
            match item {
                Item::Fn(f) if Self::fn_is_nogc(f) && !f.has_attr("gpu") && !f.has_attr("gpu_device") => {
                    let made = this.gen_nogc_fn(&Self::nogc_sym(&f.name), f, None);
                    made.map_err(|e| match f.has_attr("nogc") {
                        true => e,
                        // What the program has in place of the attribute.
                        false => e.replace("a `@nogc` function", "an `extern \"C\"` function"),
                    })?;
                }
                Item::Struct(s) => {
                    for m in s.methods.iter().filter(|m| m.has_attr("nogc")) {
                        this.gen_nogc_fn(&Self::nogc_msym(&s.name, &m.name), m, Some(&s.name))?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The layouts, functions, structs and `extern` functions of `prog`.
    fn declare_program(&mut self, prog: &Program) -> Result<(), String> {
        let ptr_size = if self.target_triple.starts_with("wasm32") { 4 } else { 8 };
        let data_model = self.data_model();
        self.cabi = crate::cabi::CLayout::from_program_full(
            prog,
            &HashMap::new(),
            ptr_size,
            data_model,
        )?;
        self.emit_statics(prog)?;
        // collect decls (source order kept for determinism)
        for item in prog {
            match item {
                Item::Fn(f) => {
                    if f.has_attr("gpu") || f.has_attr("gpu_device") {
                        continue;
                    }
                    self.fns.insert(f.name.clone(), f.clone());
                }
                Item::Struct(s) => {
                    let e = self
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
                        e.fields = s.fields.clone();
                    }
                    for m in &s.methods {
                        self.methods
                            .insert((s.name.clone(), m.name.clone()), m.clone());
                    }
                }
                Item::ExternBlock(b) => {
                    for ef in &b.fns {
                        self.externs
                            .insert(ef.local.clone(), crate::cabi::canonical_extern(ef, data_model));
                        self.extern_libs.insert(ef.local.clone(), b.lib.clone());
                        self.extern_abis.insert(ef.local.clone(), b.abi.clone());
                    }
                }
                _ => {}
            }
        }

        self.struct_sources = self.externs.clone();
        for item in prog {
            if let Item::Fn(f) = item {
                if Self::fn_is_nogc(f) {
                    self.struct_sources.insert(f.name.clone(), Self::as_extern(&f.name, f));
                }
            }
        }
        Ok(())
    }

    fn generate_impl(
        &mut self,
        prog: &Program,
        exports: Option<&ExportPlan>,
    ) -> Result<String, String> {
        let is_lib = exports.is_some();
        self.declare_program(prog)?;
        self.info = crate::types::analyze(prog);
        self.arena = crate::escape::analyze(prog);

        // top-level stmts become the entry fn body
        let mut top: Vec<Stmt> = Vec::new();
        for item in prog {
            match item {
                // Value statics are set, in source order, before the other
                // top-level statements.
                Item::Static { name, value, .. }
                    if self.value_static_sym(name).is_some() || self.late_statics.contains(name) =>
                {
                    top.push(Stmt::Assign { target: Expr::Ident(name.clone()), value: value.clone() });
                }
                _ => {}
            }
        }
        for item in prog {
            if let Item::Stmt(s) = item {
                top.push(s.clone());
            }
        }

        // Pre-seed `declared` with every symbol we DEFINE in this module so a
        // later need() never emits a colliding `declare` for them (a function
        // cannot be both declared and defined in one module).
        for f in prog.iter().filter_map(|it| match it {
            Item::Fn(f) if !f.has_attr("gpu") && !f.has_attr("gpu_device") => Some(f),
            _ => None,
        }) {
            self.declared.insert(Self::sym(&f.name));
            if Self::fn_is_nogc(f) {
                self.declared.insert(Self::nogc_sym(&f.name));
            }
        }
        for ((sname, _), f) in self
            .methods
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<Vec<_>>()
        {
            self.declared.insert(Self::msym(&sname, &f.name));
            if f.has_attr("nogc") {
                self.declared.insert(Self::nogc_msym(&sname, &f.name));
            }
        }
        let entry_sym = if is_lib {
            "lumen_library_init"
        } else {
            "lumen_user_main"
        };
        self.declared.insert(entry_sym.into());
        if let Some(plan) = exports {
            for f in &plan.fns {
                self.declared.insert(f.symbol.clone());
            }
        }
        let main_called = crate::refs::program_references_main(prog);
        // A DLL initializes top-level statements once, on first export call. It
        // does not auto-invoke `main` and has no executable entry point.
        if !is_lib && !main_called && self.fns.contains_key("main") {
            top.push(Stmt::ExprStmt(Expr::Call {
                callee: Box::new(Expr::Ident("main".into())),
                args: Vec::new(),
            }));
        }

        // emit user fns in source order
        let fns: Vec<FnDef> = prog
            .iter()
            .filter_map(|it| match it {
                Item::Fn(f) if !f.has_attr("gpu") && !f.has_attr("gpu_device") => Some(f.clone()),
                _ => None,
            })
            .collect();
        // Without the optimizer a second version of a function only costs time,
        // and a debugger would find two functions with one name.
        self.raw_syms = fns
            .iter()
            .filter(|f| !self.unoptimized && !Self::fn_is_nogc(f) && self.raw_pair_eligible(f))
            .map(|f| f.name.clone())
            .collect();
        for name in &self.raw_syms {
            // a raw variant is a definition we emit, never a declare target
            self.declared.insert(format!("lmraw_{name}"));
        }
        for f in &fns {
            if Self::fn_is_nogc(f) {
                let nsym = Self::nogc_sym(&f.name);
                let ndef = self.gen_nogc_fn(&nsym, f, None)?;
                self.body.push_str(&ndef);
                let wdef = self.gen_nogc_boxed_wrapper(&Self::sym(&f.name), &nsym, f, None)?;
                self.body.push_str(&wdef);
            } else {
                let def = self.gen_fn(&Self::sym(&f.name), f, None, false)?;
                self.body.push_str(&def);
                if self.raw_syms.contains(&f.name) {
                    let sym = format!("lmraw_{}", f.name);
                    let def = self.gen_fn(&sym, f, None, true)?;
                    // Debug information describes one function, not two.
                    let pair = recursion::with_twin(&sym, &def).filter(|_| self.dbg.is_none());
                    self.body.push_str(&pair.unwrap_or(def));
                }
            }
        }
        let methods: Vec<((String, String), FnDef)> = self
            .methods
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for ((sname, _), f) in &methods {
            if f.has_attr("nogc") {
                let nsym = Self::nogc_msym(sname, &f.name);
                let ndef = self.gen_nogc_fn(&nsym, f, Some(sname))?;
                self.body.push_str(&ndef);
                let sym = Self::msym(sname, &f.name);
                let by_address = format!("{sym}.at");
                let wdef = self.gen_nogc_boxed_wrapper(&by_address, &nsym, f, Some(sname))?;
                self.body.push_str(&wdef);
                let wdef = self.nogc_receiver_wrapper(&sym, &by_address, f, sname);
                self.body.push_str(&wdef);
            } else {
                let def = self.gen_fn(&Self::msym(sname, &f.name), f, Some(sname.clone()), false)?;
                self.body.push_str(&def);
            }
        }

        // entry fn (top-level)
        let entry = FnDef {
            name: "__lumen_entry__".into(),
            type_params: Vec::new(),
            params: Vec::new(),
            ret: Type::Unknown,
            body: top,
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
        let mut edef = self.gen_fn(entry_sym, &entry, None, false)?;
        if let Some(ptx) = crate::gpugen::compile_program_to_ptx(prog, &self.gpu_arch.clone())? {
            let mut ptx_bytes = ptx.into_bytes();
            if !ptx_bytes.ends_with(&[0]) {
                ptx_bytes.push(0);
            }
            let ptx_len = (ptx_bytes.len().saturating_sub(1)) as i64;
            let ptx_glob = self.add_bytes_global(&ptx_bytes);
            self.need(
                "lumen_gpu_register_ptx",
                "void @lumen_gpu_register_ptx(ptr, i64)",
            );
            let reg_call = format!(
                "  call void @lumen_gpu_register_ptx(ptr {ptx_glob}, i64 {ptx_len})\n"
            );
            if let Some(pos) = edef.find("entry:\n") {
                edef.insert_str(pos + "entry:\n".len(), &reg_call);
            }
        }
        // Register struct operator overloading dunder methods for runtime dispatch.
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
                    Self::msym(sname, mname),
                    op_id,
                    f.params.len(),
                ));
            }
        }
        op_regs.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.cmp(&b.2)));
        if !op_regs.is_empty() {
            self.need(
                "lumen_register_op",
                "void @lumen_register_op(ptr, i32, ptr, i32)",
            );
            let mut reg_ops = String::new();
            for (sname, msym, op_id, arity) in op_regs {
                let sptr = self.add_str(&sname);
                let sp = self.vreg();
                let _ = writeln!(reg_ops, "  {sp} = {sptr}");
                let _ = writeln!(
                    reg_ops,
                    "  call void @lumen_register_op(ptr {sp}, i32 {op_id}, ptr @{msym}, i32 {arity})"
                );
            }
            if let Some(pos) = edef.find("entry:\n") {
                edef.insert_str(pos + "entry:\n".len(), &reg_ops);
            }
        }
        if !self.value_statics.is_empty() {
            self.need("lumen_gc_add_global_root", "void @lumen_gc_add_global_root(ptr)");
            let mut roots = String::new();
            for (_, sym) in self.value_statics.clone() {
                let _ = writeln!(roots, "  call void @lumen_gc_add_global_root(ptr @{sym})");
            }
            if let Some(pos) = edef.find("entry:\n") {
                edef.insert_str(pos + "entry:\n".len(), &roots);
            }
        }
        self.body.push_str(&edef);

        if let Some(plan) = exports {
            for f in &plan.fns {
                let wrapper = self.gen_export_wrapper(f);
                self.body.push_str(&wrapper);
            }
        } else {
            // real C main: set args, init gc with stack base, run, exit 0
            self.need("lumen_set_args", "void @lumen_set_args(i32, ptr)");
            self.need("lumen_gc_init", "void @lumen_gc_init(ptr)");
            self.need("lumen_user_main", "i64 @lumen_user_main()");
            self.need("llvm.frameaddress.p0", "ptr @llvm.frameaddress.p0(i32)");
            let mut m = String::new();
            let unwind = if ["windows", "linux"].iter().any(|os| self.target_triple.contains(os)) { " uwtable" } else { "" };
            let _ = write!(m, "define i32 @main(i32 %argc, ptr %argv){unwind} {{\nentry:\n");
            m.push_str("  call void @lumen_set_args(i32 %argc, ptr %argv)\n");
            m.push_str("  %fb = call ptr @llvm.frameaddress.p0(i32 0)\n");
            m.push_str("  call void @lumen_gc_init(ptr %fb)\n");
            // Source paths and statement columns, for runtime errors. Each
            // entry is the runtime's LumenSrcFile.
            self.need("lumen_set_src_files", "void @lumen_set_src_files(ptr, i32)");
            let files = crate::srcmap::native_table();
            let mut entries = Vec::new();
            for (i, f) in files.iter().enumerate() {
                let path = self.str_global(&f.path);
                let n = f.columns.len();
                let mut bytes = String::with_capacity(n * 3);
                for c in &f.columns {
                    let _ = write!(bytes, "\\{c:02X}");
                }
                let _ = writeln!(self.globals, "@lumen_srccols{i} = private constant [{n} x i8] c\"{bytes}\"");
                entries.push(format!("{{ ptr, ptr, i32, i32 }} {{ ptr {path}, ptr @lumen_srccols{i}, i32 {n}, i32 {} }}", f.hash));
            }
            let _ = writeln!(
                self.globals,
                "@lumen_srcfiles = private constant [{} x {{ ptr, ptr, i32, i32 }}] [{}]",
                files.len(),
                entries.join(", ")
            );
            let _ = writeln!(m, "  call void @lumen_set_src_files(ptr @lumen_srcfiles, i32 {})", files.len());
            m.push_str("  %_r = call i64 @lumen_user_main()\n");
            m.push_str("  ret i32 0\n}\n");
            self.body.push_str(&m);
        }

        // assemble module
        let mut out = String::new();
        out.push_str("; Lumen LLVM backend output\n");
        let _ = writeln!(out, "target datalayout = \"{}\"", target_datalayout(&self.target_triple));
        let _ = writeln!(out, "target triple = \"{}\"", self.target_triple);
        out.push_str("%LumenDynTable = type { i32, ptr, ptr, ptr, ptr, ptr }\n\n");
        out.push_str(&self.decls);
        out.push('\n');
        out.push_str(&self.globals);
        out.push('\n');
        out.push_str(&self.body);
        if let Some(dbg) = &self.dbg {
            dbg.footer(&mut out);
        }
        Ok(out)
    }

    /// Emit a C-ABI wrapper over the boxed `lm_<name>` function. LLVM owns the
    /// Win64 ABI details; we only translate values and perform the same lazy
    /// initialization as the assembly backend. Fallible exports get a per-call
    /// `setjmp` guard, so a Lumen error becomes a status code rather than an
    /// unwind into C.
    fn value_static_sym(&self, name: &str) -> Option<String> {
        self.value_statics.iter().find(|(n, _)| n == name).map(|(_, s)| s.clone())
    }

}

// short helpers (module-level)

// Does this statement list contain a try anywhere (including nested)?
pub(crate) fn has_trybody(body: &[Stmt]) -> bool {
    body.iter().any(stmt_try)
}

fn stmt_try(s: &Stmt) -> bool {
    match s {
        Stmt::Try { .. } => true,
        Stmt::If {
            then, elifs, els, ..
        } => {
            has_trybody(then)
                || elifs.iter().any(|(_, b)| has_trybody(b))
                || els.as_ref().is_some_and(|b| has_trybody(b))
        }
        Stmt::While { body, .. }
        | Stmt::For { body, .. }
        | Stmt::Unsafe(body)
        | Stmt::Defer(body)
        | Stmt::ErrDefer(body) => has_trybody(body),
        _ => false,
    }
}

fn runtime_op(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "lumen_add",
        BinOp::AddAssign => "lumen_add_assign",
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
        BinOp::And | BinOp::Or | BinOp::Coalesce => "unreachable",
    }
}

// Shared method-table predicate: used by the dispatcher without exposing the
// runtime symbol mapping (which only the LLVM backend needs).
pub(crate) fn builtin_method_is_public(name: &str, nargs: usize) -> bool {
    builtin_method(name, nargs).is_some()
}

/// Runtime symbol for a value-returning builtin method, if the shared table has
/// one. Used by the dynamic-dispatch fallback (dispatch.rs).
pub(crate) fn builtin_method_symbol(name: &str, nargs: usize) -> Option<&'static str> {
    builtin_method(name, nargs).map(|(sym, _)| sym)
}

// list/str/map instance methods -> (runtime symbol, total arg count incl recv)
pub(crate) fn builtin_method(name: &str, nargs: usize) -> Option<(&'static str, usize)> {
    if let Some(symbol) = crate::dispatch::added_method(name, nargs) {
        return Some((symbol, nargs + 1));
    }
    let (sym, want) = match name {
        "pop" => ("lumen_list_pop", 0),
        "map" => ("lumen_list_map", 1),
        "filter" => ("lumen_list_filter", 1),
        "reduce" => ("lumen_list_reduce", 2),
        "flat_map" => ("lumen_list_flat_map", 1),
        "any" => ("lumen_list_any", 1),
        "all" => ("lumen_list_all", 1),
        "sort_by" => ("lumen_list_sort_by", 1),
        "chunk" => ("lumen_list_chunk", 1),
        "group_by" => ("lumen_list_group_by", 1),
        "zip" => ("lumen_list_zip_with", 1),
        "enumerate" => ("lumen_list_enumerate", 0),
        "copy" => ("lumen_list_copy", 0),
        "extend" => ("lumen_list_extend", 1),
        "clear" => ("lumen_list_clear", 0),
        "index" | "count" | "contains" | "has" | "remove" => {
            let sym = match name {
                "index" => "lumen_list_index",
                "count" => "lumen_list_count",
                "contains" => "lumen_contains",
                "has" => "lumen_map_has",
                _ => "lumen_map_remove",
            };
            (sym, 1)
        }
        "keys" => ("lumen_map_keys", 0),
        "values" => ("lumen_map_values", 0),
        "items" => ("lumen_map_items", 0),
        "get" => ("lumen_map_get", 1),
        "upper" => ("lumen_str_upper", 0),
        "lower" => ("lumen_str_lower", 0),
        "capitalize" => ("lumen_str_capitalize", 0),
        "swapcase" => ("lumen_str_swapcase", 0),
        "trim" if nargs == 1 => ("lumen_str_trim_of", 1),
        "strip" if nargs == 1 => ("lumen_str_strip_of", 1),
        "lstrip" if nargs == 1 => ("lumen_str_lstrip_of", 1),
        "rstrip" if nargs == 1 => ("lumen_str_rstrip_of", 1),
        "strip" | "trim" => ("lumen_str_trim", 0),
        "words" => ("lumen_str_words", 0),
        "lstrip" => ("lumen_str_lstrip", 0),
        "rstrip" => ("lumen_str_rstrip", 0),
        "title" => ("lumen_str_title", 0),
        "rfind" => ("lumen_str_rfind", 1),
        "ljust" => ("lumen_str_ljust", 1),
        "rjust" => ("lumen_str_rjust", 1),
        "center" => ("lumen_str_center", 1),
        "zfill" => ("lumen_str_zfill", 1),
        "split" => ("lumen_str_split", 1),
        "find" if nargs == 2 => ("lumen_str_find_from", 2),
        "find" => ("lumen_str_find", 1),
        "replace" => ("lumen_str_replace", 2),
        "starts_with" => ("lumen_str_starts_with", 1),
        "startswith" => ("lumen_str_startswith", 1),
        "endswith" => ("lumen_str_endswith", 1),
        "ends_with" => ("lumen_str_ends_with", 1),
        "repeat" => ("lumen_str_repeat", 1),
        "join" => ("lumen_join", 1),
        _ => return None,
    };
    (nargs == want).then_some((sym, nargs + 1))
}

// Encode a Rust string into an LLVM c"..." byte literal (with trailing NUL).
// Returns (encoded, total_byte_count_including_nul).
fn encode_cstr(s: &[u8]) -> (String, usize) {
    let mut out = String::new();
    let mut n = 0usize;
    for &b in s {
        match b {
            b'\\' => {
                out.push_str("\\5C");
                n += 1;
            }
            b'"' => {
                out.push_str("\\22");
                n += 1;
            }
            0x20..=0x7E => {
                out.push(b as char);
                n += 1;
            }
            _ => {
                let _ = write!(out, "\\{b:02X}");
                n += 1;
            }
        }
    }
    out.push_str("\\00");
    n += 1;
    (out, n)
}

// Encode every source byte so distinct Lumen identifiers cannot collapse to the
// same LLVM local or global name. Replacing punctuation with a plain underscore
// is not injective (`#cse_0` and `_cse_0` would collide).
fn sanitize(name: &str) -> String {
    let mut s = String::from("n");
    for byte in name.bytes() {
        let _ = write!(s, "{byte:02X}");
    }
    s
}

// True if e is an int literal that isn't zero. Used to allow the unboxed
// div/mod fast path only when the divisor can't trap (matches the runtime).
fn nonzero_lit(e: &Expr) -> bool {
    matches!(e, Expr::Int(n) if *n != 0 && *n != -1)
}

fn stmts_infallible(
    stmts: &[Stmt],
    fname: &str,
    raw_slots: &std::collections::HashSet<String>,
    raw_fslots: &std::collections::HashSet<String>,
) -> bool {
    stmts
        .iter()
        .all(|s| stmt_infallible(s, fname, raw_slots, raw_fslots))
}

fn stmt_infallible(
    stmt: &Stmt,
    fname: &str,
    raw_slots: &std::collections::HashSet<String>,
    raw_fslots: &std::collections::HashSet<String>,
) -> bool {
    match stmt {
        Stmt::SrcLine(_) | Stmt::Break | Stmt::Continue | Stmt::Yield(_) => true,
        Stmt::Let { value, .. } => expr_infallible(value, fname, raw_slots, raw_fslots),
        Stmt::Assign { target, value } => {
            matches!(target, Expr::Ident(_))
                && expr_infallible(value, fname, raw_slots, raw_fslots)
        }
        Stmt::ExprStmt(e) => expr_infallible(e, fname, raw_slots, raw_fslots),
        Stmt::Return(opt) => match opt {
            None => true,
            Some(e) => expr_infallible(e, fname, raw_slots, raw_fslots),
        },
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            expr_infallible(cond, fname, raw_slots, raw_fslots)
                && stmts_infallible(then, fname, raw_slots, raw_fslots)
                && elifs.iter().all(|(c, b)| {
                    expr_infallible(c, fname, raw_slots, raw_fslots)
                        && stmts_infallible(b, fname, raw_slots, raw_fslots)
                })
                && match els {
                    None => true,
                    Some(b) => stmts_infallible(b, fname, raw_slots, raw_fslots),
                }
        }
        Stmt::While { cond, body } => {
            expr_infallible(cond, fname, raw_slots, raw_fslots)
                && stmts_infallible(body, fname, raw_slots, raw_fslots)
        }
        Stmt::For { iter, body, .. } => {
            matches!(
                iter,
                Expr::Range { lo, hi }
                    if expr_infallible(lo, fname, raw_slots, raw_fslots)
                        && expr_infallible(hi, fname, raw_slots, raw_fslots)
            ) && stmts_infallible(body, fname, raw_slots, raw_fslots)
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            stmts_infallible(body, fname, raw_slots, raw_fslots)
        }
        Stmt::DerefAssign { .. } | Stmt::Try { .. } | Stmt::Raise(_) => false,
    }
}

fn expr_infallible(
    expr: &Expr,
    fname: &str,
    raw_slots: &std::collections::HashSet<String>,
    raw_fslots: &std::collections::HashSet<String>,
) -> bool {
    match expr {
        Expr::Int(_) | Expr::Float(_) => true,
        Expr::Ident(n) => raw_slots.contains(n) || raw_fslots.contains(n),
        Expr::Unary { expr: inner, .. } => expr_infallible(inner, fname, raw_slots, raw_fslots),
        Expr::Binary { op, lhs, rhs } => {
            let safe_op = match op {
                BinOp::Div | BinOp::Mod => {
                    nonzero_lit(rhs) || matches!(rhs.as_ref(), Expr::Float(f) if *f != 0.0)
                }
                BinOp::FloorDiv | BinOp::Pow | BinOp::In | BinOp::NotIn => false,
                _ => true,
            };
            safe_op
                && expr_infallible(lhs, fname, raw_slots, raw_fslots)
                && expr_infallible(rhs, fname, raw_slots, raw_fslots)
        }
        Expr::IfElse { cond, then, els } => {
            expr_infallible(cond, fname, raw_slots, raw_fslots)
                && expr_infallible(then, fname, raw_slots, raw_fslots)
                && expr_infallible(els, fname, raw_slots, raw_fslots)
        }
        Expr::Call { callee, args } => {
            matches!(callee.as_ref(), Expr::Ident(n) if n == fname)
                && args
                    .iter()
                    .all(|a| expr_infallible(a, fname, raw_slots, raw_fslots))
        }
        _ => false,
    }
}

// Debug escape hatch: LUMEN_NO_UNBOX=1 disables the unboxed int/float fast
// paths (forces the boxed runtime calls). Used to bisect optimization bugs.
fn unbox_off() -> bool {
    std::env::var("LUMEN_NO_UNBOX").is_ok()
}

fn is_cmp(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
    )
}

// LLVM signed-int compare condition code for a Lumen compare op.
fn icmp_cc(op: BinOp) -> &'static str {
    match op {
        BinOp::Eq => "eq",
        BinOp::Ne => "ne",
        BinOp::Lt => "slt",
        BinOp::Le => "sle",
        BinOp::Gt => "sgt",
        BinOp::Ge => "sge",
        _ => unreachable!(),
    }
}

// LLVM ordered-float compare condition code for a Lumen compare op.
fn fcmp_cc(op: BinOp) -> &'static str {
    match op {
        BinOp::Eq => "oeq",
        BinOp::Ne => "une",
        BinOp::Lt => "olt",
        BinOp::Le => "ole",
        BinOp::Gt => "ogt",
        BinOp::Ge => "oge",
        _ => unreachable!(),
    }
}

// Print a double in LLVM hex form when it isn't exactly representable as a
// short decimal, so the bit pattern is preserved exactly (matches the asm
// backend's .quad bits approach -> byte-identical float behavior).
/// The LLVM intrinsic computing `math.<name>` exactly as the runtime's libm
/// call does, for float arguments.
/// LLVM `prefix` data holding the name record for `name`, laid out as
/// codegen::fn_name_record writes it; empty for compiler-generated entry code.
fn fn_name_prefix(name: &str) -> String {
    let Some(name) = crate::codegen::trace_name(name) else {
        return String::new();
    };
    let pad = crate::codegen::fn_name_padding(name.len());
    let n = name.len();
    let mut lit = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b == b'_' || b == b'.' {
            lit.push(b as char);
        } else {
            let _ = write!(lit, "\\{b:02X}");
        }
    }
    format!(
        " prefix <{{ [{pad} x i8], [{n} x i8], i16, i64 }}> <{{ [{pad} x i8] zeroinitializer, [{n} x i8] c\"{lit}\", i16 {n}, i64 {} }}>",
        crate::codegen::FN_NAME_MAGIC as i64
    )
}

/// The code `ir` of the function `own_sym` with its tail calls to itself marked
/// `musttail`. The optimizer makes them jumps; without it, a deep recursion
/// that works on every engine would overflow the stack. A frame whose address
/// is in use has to stay.
pub(crate) fn reuse_own_frame(ir: &str, own_sym: &str) -> String {
    let own = format!(" @{own_sym}(");
    if !ir.contains(&own) || ir.contains(" = ptrtoint ptr %") {
        return ir.to_string();
    }
    let mut lines = ir.lines().peekable();
    let mut out = String::with_capacity(ir.len() + 64);
    while let Some(line) = lines.next() {
        let returned = line.split_once(" = call ").is_some_and(|(value, call)| {
            let returns = |next: &&str| {
                next.trim_start().starts_with("ret ") && next.ends_with(&format!(" {}", value.trim()))
            };
            call.contains(&own) && !call.contains("ptr ") && lines.peek().is_some_and(returns)
        });
        if returned {
            out.push_str(&line.replacen(" = call ", " = musttail call ", 1));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// `line` with its call marked `notail`, so a function that ends in the call
/// stays in error traces. A function's tail call to itself is left alone: every
/// engine reuses the frame there, and deep recursion depends on it.
fn keep_frame_across_call(line: &str, own_sym: &str) -> String {
    let own_call = line.contains(&format!(" @{own_sym}("));
    if own_call || line.contains(" @llvm.") {
        return line.to_string();
    }
    line.replacen(" = call ", " = notail call ", 1)
}

fn float_intrinsic(name: &str, arity: usize) -> Option<&'static str> {
    Some(match (name, arity) {
        ("sqrt", 1) => "llvm.sqrt.f64",
        ("abs", 1) => "llvm.fabs.f64",
        ("floor", 1) => "llvm.floor.f64",
        ("ceil", 1) => "llvm.ceil.f64",
        ("trunc", 1) => "llvm.trunc.f64",
        ("round", 1) => "llvm.round.f64",
        ("copysign", 2) => "llvm.copysign.f64",
        _ => return None,
    })
}

fn fmt_double(f: f64) -> String {
    format!("0x{:016X}", f.to_bits())
}

#[cfg(test)]
mod backend_regression_tests {
    use super::LlvmGen;
    use crate::{lexer, parser};

    fn generate(src: &str) -> Result<String, String> {
        let toks = lexer::Lexer::new(src).tokenize().expect("lex");
        let prog = parser::Parser::new(toks).parse_program().expect("parse");
        LlvmGen::new().generate(&prog)
    }

    #[test]
    fn logical_ops_return_boxed_bool() {
        let ir =
            generate("fn logic(a: bool, b: bool) -> bool:\n    return a and b\n").expect("codegen");
        assert!(ir.contains("9221683186994511873") && ir.contains("select i1"));
    }

    #[test]
    fn list_mutators_use_void_runtime_abi() {
        let ir = generate(
            "fn main():\n    let xs = [1]\n    xs.push(2)\n    xs.insert(0, 3)\n    xs.reverse()\n    xs.sort()\n",
        )
        .expect("codegen");
        for sym in [
            "lumen_list_push",
            "lumen_list_insert",
            "lumen_list_reverse",
            "lumen_list_sort",
        ] {
            assert!(
                ir.contains(&format!("declare void @{sym}")),
                "{sym} declaration"
            );
            assert!(ir.contains(&format!("call void @{sym}")), "{sym} call");
            assert!(
                !ir.contains(&format!("call i64 @{sym}")),
                "{sym} must not return i64"
            );
        }
    }

    #[test]
    fn missing_function_argument_is_backend_error() {
        let err = generate("fn f(a: i64) -> i64:\n    return a\nfn main():\n    f()\n")
            .expect_err("missing argument must fail codegen");
        assert!(err.contains("argument"));
    }

    #[test]
    fn source_names_cannot_collide_with_optimizer_bindings() {
        let prog = crate::compile(
            "fn f(x):\n    let _cse_0 = 99\n    return (x + 1) + (x + 1) + _cse_0\n",
            std::path::Path::new("."),
            true,
        )
        .expect("optimized program");
        let ir = LlvmGen::new().generate(&prog).expect("LLVM codegen");
        let body = ir
            .split_once("define i64 @lm_f")
            .and_then(|(_, rest)| rest.split_once("\n}\n"))
            .map(|(body, _)| body)
            .expect("f body");
        let slots: Vec<&str> = body
            .lines()
            .filter_map(|line| line.trim().split_once(" = alloca "))
            .map(|(name, _)| name)
            .collect();
        let unique: std::collections::HashSet<&str> = slots.iter().copied().collect();
        assert!(!slots.is_empty());
        assert_eq!(
            slots.len(),
            unique.len(),
            "LLVM alloca names must be unique"
        );
    }

    #[test]
    fn indirect_calls_support_up_to_twelve_and_reject_thirteen() {
        let ir = generate(concat!(
            "fn apply(g, a, b, c, d, e):\n",
            "    return g(1, 2, 3, 4, 5)\n",
        ))
        .expect("five-argument indirect call must succeed");
        assert!(ir.contains("call i64 @lumen_call_argv"));
        let err = generate(concat!(
            "fn apply(g):\n",
            "    return g(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13)\n",
        ))
        .expect_err("thirteen-argument indirect call must fail");
        assert!(err.contains("up to 12"));
    }

    #[test]
    fn try_catch_unwinds_arena_on_catch_entry() {
        let ir = generate(concat!(
            "fn main():\n",
            "    try:\n",
            "        raise \"boom\"\n",
            "    catch err:\n",
            "        print(err)\n",
        ))
        .expect("try/catch codegen");
        assert!(ir.contains("call void @lumen_try_unwind_arena()"));
    }

    #[test]
    fn ints_from_int_conversion_get_the_raw_i64_worker() {
        // int(text) returns an int or raises, so a recursive int function
        // fed by it still gets the unboxed fastcc worker (PERF-23).
        let src = concat!(
            "import os\n",
            "fn fib(n: int) -> int:\n",
            "    if n < 2:\n",
            "        return n\n",
            "    return fib(n - 1) + fib(n - 2)\n",
            "fn main():\n",
            "    print(fib(int(os.getenv(\"N\"))))\n",
        );
        let ir = generate(src).expect("fib codegen");
        assert!(ir.contains("define internal fastcc i64 @lmraw_fib("), "{ir}");
        assert!(ir.contains("define internal fastcc i64 @lmraw_fib.twin(i64 %a0) alwaysinline"), "{ir}");
        // A program that binds its own `int` gets no such proof.
        let shadowed = generate(&src.replace("fn main():\n", "fn int(x):\n    return x\nfn main():\n"))
            .expect("shadowed int codegen");
        assert!(!shadowed.contains("@lmraw_fib"), "{shadowed}");
    }

    #[test]
    fn repr_c_float_loop_has_no_runtime_calls() {
        let ir = generate(concat!(
            "repr(C) struct Particle:\n",
            "    x: f32\n",
            "    vx: f32\n",
            "fn step(p: *Particle, n: i64, dt: f64):\n",
            "    unsafe:\n",
            "        for i in 0..n:\n",
            "            p[i].x = p[i].x + p[i].vx * dt\n",
            "fn main():\n",
            "    unsafe:\n",
            "        step(mem.null(), 10, 0.016)\n",
        ))
        .expect("repr(C) particle loop codegen");
        let step_ir = ir
            .split_once("define i64 @lm_step")
            .and_then(|(_, rest)| rest.split_once("\n}\n"))
            .map(|(body, _)| body)
            .expect("@lm_step definition");
        assert!(step_ir.contains("load float"), "{step_ir}");
        assert!(step_ir.contains("fptrunc double"), "{step_ir}");
        assert!(step_ir.contains("store float"), "{step_ir}");
        // The base pointer is unboxed inline; only a cbuf base takes the call.
        assert!(step_ir.contains("ua_fast"), "{step_ir}");
        assert!(!step_ir.contains("call i64 @lumen_from_"), "{step_ir}");
        assert!(!step_ir.contains("call double @lumen_"), "{step_ir}");
    }

    #[test]
    fn linux_targets_emit_lp64_sysv_and_aapcs64_abi_ir() {
        let src = concat!(
            "repr(C) struct Small:\n    x: c_long\n    y: i32\n",
            "repr(C) struct Big:\n    a: i64\n    b: i64\n    c: i64\n",
            "extern \"C\" from \"libm.so.6\":\n",
            "    fn take_big(b: Big) -> Big\n",
            "    fn make_small() -> Small\n",
            "fn helper(b: Big):\n",
            "    unsafe:\n",
            "        let s: Small = make_small()\n",
            "        let b2: Big = take_big(b)\n",
            "        let p: *Small = &s\n",
            "        print(p.x)\n",
            "        print(b2.a)\n",
            "fn main():\n",
            "    print(1)\n",
        );
        let prog = crate::compile(src, std::path::Path::new("."), false).expect("compile");
        for triple in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
            let ir = LlvmGen::new()
                .generate_for_target(&prog, triple)
                .expect("linux llvm ir");
            assert!(ir.contains(&format!("target triple = \"{triple}\"")), "{ir}");
            let arm = triple.starts_with("aarch64");
            let small = if arm { "[2 x i64]" } else { "{ i64, i64 }" };
            assert!(ir.contains(&format!("call {small} @make_small()")), "{ir}");
            assert!(ir.contains("call void @take_big(ptr sret([24 x i8])"), "{ir}");
            // AAPCS64 passes a pointer to the copy, not the copy itself.
            assert_eq!(ir.contains("ptr byval([24 x i8])"), !arm, "{ir}");
        }
    }

    #[test]
    fn linux_struct_halves_with_floats_travel_in_sse_registers() {
        let src = concat!(
            "repr(C) struct D16:\n    x: f64\n    y: f64\n",
            "repr(C) struct F8:\n    x: f32\n    y: f32\n",
            "repr(C) struct M16:\n    t: i8\n    f: f32\n    n: i64\n",
            "repr(C) struct Mix:\n    d: f64\n    n: i64\n",
            "extern \"C\" from \"libdemo.so\":\n",
            "    fn mk_d16(x: f64) -> D16\n",
            "    fn sum_f8(v: F8, k: f32) -> f64\n",
            "    fn sum_m16(m: M16) -> i64\n",
            "    fn swap(m: Mix) -> Mix\n",
            "export fn id_mix(m: Mix) -> Mix:\n    return m\n",
            "fn main():\n",
            "    let d = mk_d16(1.0)\n",
            "    print(d.x)\n",
            "    print(sum_f8(F8(x: 1.0, y: 2.0), 3.0))\n",
            "    print(sum_m16(M16(t: 1, f: 2.0, n: 3)))\n",
            "    let m = swap(Mix(d: 1.0, n: 2))\n",
            "    print(m.n)\n",
        );
        let prog = crate::compile(src, std::path::Path::new("."), false).expect("compile");
        let ir = LlvmGen::new()
            .generate_for_target(&prog, "x86_64-unknown-linux-gnu")
            .expect("linux llvm ir");
        for want in [
            "{ double, double } @mk_d16(double)",
            "double @sum_f8(double, float)",
            "i64 @sum_m16({ i64, i64 })",
            "{ double, i64 } @swap({ double, i64 })",
        ] {
            assert!(ir.contains(want), "missing `{want}` in\n{ir}");
        }
    }
}
